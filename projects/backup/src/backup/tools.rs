use std::sync::Arc;

use contract::ToolCtx;
use contract::backup::{BackupRecord, BackupTargetRef, Placement};

use super::host::HostBackupProvider;
use super::local::LocalTarget;
use super::provider::{self, BackupProvider};
use super::service_kind::ServiceKindProvider;
use super::store::BackupStore;
use super::target::{self, TargetLocation};

pub(crate) async fn instances_of(p: &Arc<dyn BackupProvider>) -> anyhow::Result<Vec<String>> {
    let p = Arc::clone(p);
    utils::task::blocking(|| "backup instances".to_owned(), move || p.instances()).await?
}

#[orca::object]
pub struct ProviderInfo {
    #[orca(description = "The `--kind` selector (`host`, `service`, …).")]
    pub kind: String,
    pub title: String,
    pub instances: Vec<String>,
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "Which system advertises this provider. Empty = this one.\n\nThe surface is the FLEET's, not this host's: a provider is only actionable if you know where it lives, and the operator must never have to name a host to find out."
    )]
    pub system: String,
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    description = "Which facet `backup.detail` reports. `providers` = registered backup kinds + instances; `targets` = registered target kinds, placement fit, locations."
)]
pub enum BackupDetailView {
    #[default]
    Providers,
    Targets,
}

#[orca::object(args, copy)]
#[orca(default)]
pub struct BackupDetailArgs {
    #[arg(long, value_enum, default_value = "providers")]
    #[orca(default)]
    #[orca(description = "Which facet to report. Defaults to `providers`.")]
    pub view: BackupDetailView,
    #[arg(skip)]
    #[orca(default, skip_if = "std::ops::Not::not")]
    #[orca(
        description = "INTERNAL. Answer for this system only, skipping the mesh fan-out.\n\nNot a CLI flag and not something an operator selects — `#[arg(skip)]` keeps it off the surface entirely, which is the point: `peer` and \"which host\" are transport concerns that must stay under the hood.\n\nIt exists because the fan-out dispatches `backup.detail` to each system, and without it every recipient would fan out in turn — an exponential storm across the mesh instead of one round of calls."
    )]
    pub local_only: bool,
}

#[orca::object(no_clone)]
pub struct ProvidersOutput {
    pub providers: Vec<ProviderInfo>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Systems that could not be asked. Non-empty means this listing is INCOMPLETE — \"no such provider\" means something different when part of the fleet was never reached."
    )]
    pub system_errors: Vec<String>,
}

#[orca::object]
pub struct TargetInfo {
    #[orca(description = "The target KIND (`local`, or a plugin's `nfs`/`s3`/…).")]
    pub kind: String,
    pub title: String,
    #[orca(
        description = "Whether this kind is eligible for the detected placement (Proxmox → PBS)."
    )]
    pub fits_here: bool,
    #[orca(description = "True for the core-owned built-in `local` target.")]
    pub builtin: bool,
    #[orca(
        description = "The concrete storage locations this kind exposes for selection (mounts, buckets). Empty if the kind advertises none."
    )]
    pub locations: Vec<TargetLocation>,
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The system this target is registered on. Empty = this one.\n\n`fits_here` is computed against THAT system's placement, so a row is meaningless without knowing which host it describes — a PBS target fits on a Proxmox node and not on a Mac."
    )]
    pub system: String,
}

#[orca::object]
pub struct TargetsOutput {
    #[orca(
        description = "Every registered target kind across the fleet, with placement eligibility as computed on its own system."
    )]
    pub registered: Vec<TargetInfo>,
    #[orca(
        description = "The targets `backup.run` currently fans out to (this host's own `backup`/`targets` config, or the built-in `local` fallback)."
    )]
    pub configured: Vec<BackupTargetRef>,
    #[orca(
        description = "THIS system's detected placement. Remote rows carry their own eligibility in `fits_here`; placement itself is per-host and is not merged, because there is no such thing as the fleet's placement."
    )]
    pub placement: Placement,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Systems that could not be asked — this listing is INCOMPLETE when non-empty."
    )]
    pub system_errors: Vec<String>,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct BackupListArgs {
    #[arg(long)]
    #[orca(description = "Restrict to one kind (e.g. `host`). Omit for every kind.")]
    pub kind: Option<String>,
    #[arg(long)]
    #[orca(description = "Restrict to one instance within the kind. Omit for every instance.")]
    pub instance: Option<String>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
    #[arg(skip)]
    #[orca(default, skip_if = "std::ops::Not::not")]
    #[orca(
        description = "INTERNAL. Answer for this system only. Not an operator-facing flag — see `BackupDetailArgs::local_only`; it terminates the fan-out at one hop so one `backup list` does not storm the mesh."
    )]
    pub local_only: bool,
}

#[orca::object(no_clone)]
pub struct BackupListOutput {
    #[orca(description = "Matching backups, newest first.")]
    pub backups: Vec<BackupRecord>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Systems that could not be asked. Non-empty means a restore is choosing from an INCOMPLETE set — the backup you want may exist on a host that was never reached."
    )]
    pub system_errors: Vec<String>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none, description = "Total backups across all pages.")]
    pub total: Option<u64>,
}

#[orca::object(no_clone)]
pub struct BackupError {
    pub kind: String,
    pub instance: String,
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The system the failure happened on. Empty = this one. A fleet-wide run that reported a failure without naming its host would be unactionable."
    )]
    pub system: String,
    #[orca(
        optional,
        description = "The target the failure occurred against (`<kind>/<name>`), if known."
    )]
    pub target: Option<String>,
    pub error: String,
}

#[orca::object(
    description = "A `(kind, instance)` whose backup reported nothing new, so no slot was committed."
)]
pub struct UnchangedBackup {
    pub kind: String,
    pub instance: String,
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The system it ran on. Empty = this one."
    )]
    pub system: String,
    #[orca(
        optional,
        description = "The target it would have been written to (`<kind>/<name>`)."
    )]
    pub target: Option<String>,
}

#[orca::object(default, no_clone)]
pub struct BackupRunOutput {
    #[orca(description = "Records produced this run (across every target fanned out to).")]
    pub produced: Vec<BackupRecord>,
    #[orca(description = "Targets this run wrote to (`<kind>/<name>`).")]
    pub targets: Vec<String>,
    #[orca(description = "Per-(target,kind,instance) failures — the run does not abort on one.")]
    pub errors: Vec<BackupError>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Backups the kind skipped because nothing changed since the latest one."
    )]
    pub unchanged: Vec<UnchangedBackup>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Systems that could not be asked to run. Distinct from `errors`: those are backups that were ATTEMPTED and failed, these were never started at all, and an operator must be able to tell those apart."
    )]
    pub system_errors: Vec<String>,
}

#[orca::object(no_clone)]
pub struct CollisionInfo {
    pub backing_key: String,
    pub party_a: String,
    pub party_b: String,
    pub path_a: String,
    pub path_b: String,
    #[orca(
        description = "True when one path nests under the other (vs an exact same-folder clash)."
    )]
    pub nested: bool,
}

#[orca::object(
    no_clone,
    description = "The outcome of a restore call: either it ran, or it refused pending a selection and returned the choices."
)]
#[orca(tag = "status")]
pub enum BackupRestoreOutput {
    #[orca(
        description = "No `id`/`approve_all` was given: nothing was restored; pick from `available`."
    )]
    AwaitingSelection {
        message: String,
        available: Vec<BackupRecord>,
    },
    #[orca(description = "The restore ran from `record`.")]
    Restored { record: Box<BackupRecord> },
}

#[orca::object(
    default,
    no_clone,
    description = "What `backup.sync` did for one instance."
)]
pub struct SyncInstanceOutcome {
    pub instance: String,
    #[orca(
        optional,
        description = "The backup another host wrote that was restored here, if it was the newest one."
    )]
    pub restored: Option<BackupRecord>,
    #[orca(description = "Backups committed after the restore (one per target that took one).")]
    pub produced: Vec<BackupRecord>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Targets (`<kind>/<name>`) where the kind reported nothing changed."
    )]
    pub unchanged: Vec<String>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Failures for this instance; the run continued past them."
    )]
    pub errors: Vec<String>,
}

pub(crate) fn configured_target_refs() -> Vec<BackupTargetRef> {
    #[orca::object(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
    struct TargetsRow {
        #[orca(default)]
        targets: Vec<BackupTargetRef>,
    }
    let read = db::pool::with_pooled_or_open(|conn| {
        db::config_store::get_local(conn, "backup", "targets")
    });
    let refs = match read {
        Ok(Some(row)) => serde_json::from_str::<TargetsRow>(&row.json).map_or_else(
            |e| {
                tracing::warn!("[backup] bad backup/targets config, using local: {e}");
                Vec::new()
            },
            |r| r.targets,
        ),
        Ok(None) => Vec::new(),
        Err(e) => {
            tracing::warn!("[backup] cannot read backup/targets config, using local: {e}");
            Vec::new()
        }
    };
    if refs.is_empty() {
        vec![BackupTargetRef::local()]
    } else {
        refs
    }
}

pub(crate) async fn open_targets(
    refs: &[BackupTargetRef],
    ctx: &ToolCtx,
    refresh: bool,
) -> Vec<(BackupTargetRef, BackupStore)> {
    let (opened, errors) = open_targets_reporting(refs, ctx, refresh).await;
    for e in errors {
        tracing::warn!("[backup] {e}");
    }
    opened
}

async fn open_targets_reporting(
    refs: &[BackupTargetRef],
    ctx: &ToolCtx,
    refresh: bool,
) -> (Vec<(BackupTargetRef, BackupStore)>, Vec<String>) {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for r in refs {
        let label = format!("{}/{}", r.kind, r.name);
        let Some(tp) = target::target(&r.kind) else {
            errors.push(format!(
                "target {label}: no target provider for kind `{}`, skipping",
                r.kind
            ));
            continue;
        };
        if refresh
            && let Err(e) = utils::invocation_scope::targeting(
                "backup_target",
                &r.kind,
                tp.refresh(&r.name, ctx),
            )
            .await
        {
            errors.push(format!("target {label}: refresh failed: {e:#}"));
        }
        match utils::invocation_scope::targeting("backup_target", &r.kind, tp.open(&r.name, ctx))
            .await
        {
            Ok(store) => out.push((r.clone(), store.shared(r.shared))),
            Err(e) => errors.push(format!("target {label}: open failed: {e:#}")),
        }
    }
    (out, errors)
}

pub fn register_builtin_providers() {
    provider::register_provider(Arc::new(HostBackupProvider::new()));
    provider::register_provider(Arc::new(ServiceKindProvider::new()));
    target::register_target(Arc::new(LocalTarget::new()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::Config;
    use std::path::{Path, PathBuf};

    fn ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(Config::under(Path::new("/tmp"))))
    }

    #[test]
    fn builtin_providers_register_host_service_and_local_target() {
        register_builtin_providers();
        assert!(provider::provider("host").is_some());
        assert!(provider::provider("service").is_some());
        let local = target::target("local").expect("local target registered");
        assert_eq!(local.title(), "Local filesystem");
        assert!(local.fits(&Placement::bare()), "local fits anywhere");
    }

    #[test]
    fn placement_is_bare_without_config() {
        assert!(target::placement().labels.is_empty());
    }

    #[test]
    fn restore_output_tags_are_stable() {
        let awaiting = BackupRestoreOutput::AwaitingSelection {
            message: "m".into(),
            available: vec![],
        };
        let v = serde_json::to_value(&awaiting).unwrap();
        assert_eq!(v["status"], "awaitingSelection");

        let restored = BackupRestoreOutput::Restored {
            record: Box::new(BackupRecord {
                system: String::new(),
                id: "20260101-000000".into(),
                kind: "host".into(),
                instance: "default".into(),
                created_ms: 1,
                path: "/p".into(),
                size_bytes: 0,
                file_count: 0,
                checksum: None,
                payload_digest: None,
                note: None,
                writer: None,
            }),
        };
        let v = serde_json::to_value(&restored).unwrap();
        assert_eq!(v["status"], "restored");
        assert_eq!(v["record"]["kind"], "host");
    }

    #[test]
    fn backup_detail_view_default_is_providers() {
        assert_eq!(BackupDetailView::default(), BackupDetailView::Providers);
        assert_eq!(
            serde_json::to_string(&BackupDetailView::Providers).unwrap(),
            "\"providers\""
        );
        assert_eq!(
            serde_json::to_string(&BackupDetailView::Targets).unwrap(),
            "\"targets\""
        );
        let args = BackupDetailArgs::default();
        assert_eq!(args.view, BackupDetailView::Providers);
    }

    #[test]
    fn the_internal_flag_is_not_part_of_the_operator_surface() {
        let src = include_str!("tools.rs");
        let decl = src
            .split_once("pub local_only: bool")
            .expect("field present")
            .0;
        let attrs = decl.get(decl.len().saturating_sub(400)..).unwrap_or(decl);
        assert!(
            attrs.contains("#[arg(skip)]"),
            "local_only must be #[arg(skip)] — it is under-the-hood routing, not a flag"
        );
    }

    #[test]
    fn provider_info_serializes_camel_case() {
        let info = ProviderInfo {
            kind: "host".into(),
            title: "Host".into(),
            instances: vec!["default".into(), "kolvo".into()],
            system: String::new(),
        };
        let s = serde_json::to_string(&info).unwrap();
        assert_eq!(
            s,
            r#"{"kind":"host","title":"Host","instances":["default","kolvo"]}"#
        );
    }

    #[test]
    fn target_info_and_output_serialize_camel_case() {
        let info = TargetInfo {
            system: String::new(),
            kind: "local".into(),
            title: "Local filesystem".into(),
            fits_here: true,
            builtin: true,
            locations: vec![],
        };
        let s = serde_json::to_string(&info).unwrap();
        assert!(s.contains(r#""fitsHere":true"#));
        assert!(s.contains(r#""builtin":true"#));
        assert!(s.contains(r#""locations":[]"#));

        let out = TargetsOutput {
            system_errors: Vec::new(),
            registered: vec![info],
            configured: vec![BackupTargetRef::local()],
            placement: Placement::bare(),
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""registered":["#));
        assert!(s.contains(r#""configured":[{"kind":"local","name":"default"}]"#));
        assert!(s.contains(r#""placement":{"labels":[]}"#));
    }

    #[test]
    fn backup_error_omits_target_when_none() {
        let e = BackupError {
            system: String::new(),
            kind: "host".into(),
            instance: "default".into(),
            target: None,
            error: "boom".into(),
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(!s.contains("target"), "None target is skipped: {s}");

        let e = BackupError {
            system: String::new(),
            target: Some("local/default".into()),
            ..e
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains(r#""target":"local/default""#));
    }

    #[test]
    fn backup_run_output_default_is_empty() {
        let out = BackupRunOutput::default();
        assert!(out.produced.is_empty());
        assert!(out.targets.is_empty());
        assert!(out.errors.is_empty());
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(s, r#"{"produced":[],"targets":[],"errors":[]}"#);
    }

    #[test]
    fn backup_list_output_skips_absent_cursor_and_total() {
        let out = BackupListOutput {
            system_errors: Vec::new(),
            backups: vec![],
            next_cursor: None,
            total: None,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(s, r#"{"backups":[]}"#);

        let out = BackupListOutput {
            system_errors: Vec::new(),
            backups: vec![],
            next_cursor: Some("abc".into()),
            total: Some(3),
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""nextCursor":"abc""#));
        assert!(s.contains(r#""total":3"#));
    }

    #[test]
    fn configured_target_refs_defaults_to_local_without_config() {
        let refs = configured_target_refs();
        assert_eq!(refs.len(), 1);
        assert!(refs[0].is_local());
        assert_eq!(refs[0].name, "default");
    }

    #[test]
    fn list_args_default_all_none() {
        let args = BackupListArgs::default();
        assert!(args.kind.is_none());
        assert!(args.instance.is_none());
        assert!(args.limit.is_none());
        assert!(args.cursor.is_none());
    }

    #[test]
    fn awaiting_selection_serializes_message_and_available() {
        let out = BackupRestoreOutput::AwaitingSelection {
            message: "pick one".into(),
            available: vec![BackupRecord {
                system: String::new(),
                id: "20260101-000000".into(),
                kind: "host".into(),
                instance: "default".into(),
                created_ms: 1,
                path: "/p".into(),
                size_bytes: 0,
                file_count: 0,
                checksum: None,
                payload_digest: None,
                note: None,
                writer: None,
            }],
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""status":"awaitingSelection""#));
        assert!(s.contains(r#""message":"pick one""#));
        assert!(s.contains(r#""available":[{"#));
    }

    #[test]
    fn collision_info_nested_true_serializes() {
        let ci = CollisionInfo {
            backing_key: "nfs://nas/b".into(),
            party_a: "a".into(),
            party_b: "b".into(),
            path_a: "hosts".into(),
            path_b: "hosts/x".into(),
            nested: true,
        };
        let s = serde_json::to_string(&ci).unwrap();
        assert!(s.contains(r#""nested":true"#));
        assert!(s.contains(r#""pathB":"hosts/x""#));
    }

    #[test]
    fn providers_output_empty_serializes_as_empty_list() {
        let out = ProvidersOutput {
            providers: vec![],
            system_errors: Vec::new(),
        };
        assert_eq!(serde_json::to_string(&out).unwrap(), r#"{"providers":[]}"#);
    }

    #[test]
    fn provider_info_empty_instances_serializes() {
        let info = ProviderInfo {
            system: String::new(),
            kind: "k".into(),
            title: "K".into(),
            instances: vec![],
        };
        assert_eq!(
            serde_json::to_string(&info).unwrap(),
            r#"{"kind":"k","title":"K","instances":[]}"#
        );
    }

    fn with_db<F: FnOnce()>(name: &str, f: F) {
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_fragment_db(&dir.path().join(name), f).expect("open temp db");
    }

    #[test]
    fn configured_target_refs_reads_a_set_config_row() {
        with_db("cfg_targets.db", || {
            let json = r#"{"targets":[{"kind":"nfs","name":"nas"}]}"#;
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    json,
                    "h",
                )
            })
            .expect("set config row");

            let refs = configured_target_refs();
            assert_eq!(refs.len(), 1);
            assert_eq!(refs[0].kind, "nfs");
            assert_eq!(refs[0].name, "nas");
            assert!(!refs[0].is_local());
        });
    }

    #[test]
    fn configured_target_refs_falls_back_to_local_on_bad_shape() {
        with_db("cfg_targets_bad.db", || {
            let json = r#"{"targets":"not-an-array"}"#;
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    json,
                    "h",
                )
            })
            .expect("set config row");

            let refs = configured_target_refs();
            assert_eq!(refs.len(), 1);
            assert!(refs[0].is_local());
        });
    }

    struct RootedTarget {
        kind: String,
        root: PathBuf,
        locations: Vec<TargetLocation>,
        fail_available: bool,
    }
    impl target::BackupTargetProvider for RootedTarget {
        fn name(&self) -> &str {
            &self.kind
        }
        fn title(&self) -> &'static str {
            "Rooted test target"
        }
        fn open<'a>(
            &'a self,
            _name: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<BackupStore>> {
            let root = self.root.clone();
            Box::pin(async move { Ok(BackupStore::new(root)) })
        }
        fn available<'a>(
            &'a self,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<Vec<TargetLocation>>> {
            let fail = self.fail_available;
            let locs = self.locations.clone();
            Box::pin(async move {
                if fail {
                    anyhow::bail!("available() boom");
                }
                Ok(locs)
            })
        }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread runtime")
    }

    #[test]
    fn open_configured_targets_opens_known_and_skips_unknown() {
        let kind = "open-known";
        let tmp = tempfile::tempdir().unwrap();
        target::register_target(Arc::new(RootedTarget {
            kind: kind.into(),
            root: tmp.path().to_path_buf(),
            locations: vec![],
            fail_available: false,
        }));
        with_db("open_targets.db", || {
            let json = format!(
                r#"{{"targets":[{{"kind":"{kind}","name":"default"}},{{"kind":"missing-kind","name":"nas"}}]}}"#
            );
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    &json,
                    "h",
                )
            })
            .expect("set config row");
            let opened = rt().block_on(open_targets(&configured_target_refs(), &ctx(), false));
            assert_eq!(opened.len(), 1, "unknown kind is skipped, known is opened");
            assert_eq!(opened[0].0.kind, kind);
        });
        target::deregister_target(kind);
    }

    #[test]
    fn another_hosts_target_row_is_never_used() {
        with_db("replica_targets.db", || {
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::upsert_mesh_row(
                    conn,
                    db::config_store::RowKey {
                        host_owner: "brisk",
                        noun: "backup",
                        name: "targets",
                    },
                    db::testing::mesh_row_update(
                        r#"{"targets":[{"kind":"smb","name":"saves"}]}"#,
                        "2026-01-01T00:00:00Z",
                        "brisk",
                        "brisk",
                    ),
                )
            })
            .expect("seed replica");
            let refs = configured_target_refs();
            assert_eq!(refs, vec![BackupTargetRef::local()], "replica ignored");
        });
    }
}

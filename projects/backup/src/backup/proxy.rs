use std::fmt::Display;
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use contract::backup::wire::{CAP_SYNCABLE, OP_TITLE, OpenReply};
use contract::seam::{BackendTarget, SeamBinding, SeamCallError};
use plugin_loader::BackendInvoke;

use super::provider::{self, BackupProviderOp};
use super::store::BackupStore;
use super::target::{self, BackupTargetProviderOp};

#[must_use]
#[inline(never)]
pub fn link() -> Vec<&'static str> {
    [BackupProviderOp::link(), BackupTargetProviderOp::link()].concat()
}

fn refuse_taken(domain: &str, kind: &str, taken: bool) -> Result<()> {
    if taken {
        return Err(anyhow!("backup {domain} '{kind}' is already registered"));
    }
    Ok(())
}

fn fetch_title(invoke: &BackendInvoke, kind: &str) -> String {
    invoke(OP_TITLE, serde_json::json!({}), None)
        .ok()
        .and_then(|s| serde_json::from_value::<String>(s).ok())
        .unwrap_or_else(|| kind.to_owned())
}

fn claimed_title(binding: &SeamBinding<'_>, domain: &str, taken: bool) -> Result<String> {
    let def = binding.def;
    if def.kind.is_empty() {
        return Err(anyhow!(
            "backup_{domain} backend '{}' has empty kind",
            def.name
        ));
    }
    if def.name != def.kind {
        return Err(anyhow!(
            "backup_{domain} backend name '{}' must equal kind '{}' (teardown keys on name)",
            def.name,
            def.kind
        ));
    }
    refuse_taken(domain, &def.kind, taken)?;
    Ok(fetch_title(&binding.invoke, &def.kind))
}

pub(super) fn kind_title(binding: &SeamBinding<'_>) -> Result<String> {
    let taken = provider::provider(&binding.def.kind).is_some();
    claimed_title(binding, "kind", taken)
}

pub(super) fn target_title(binding: &SeamBinding<'_>) -> Result<String> {
    let taken = target::target(&binding.def.kind).is_some();
    claimed_title(binding, "target", taken)
}

pub(super) fn syncable(binding: &SeamBinding<'_>) -> bool {
    binding.def.capabilities.iter().any(|c| c == CAP_SYNCABLE)
}

pub(super) fn seam_error(error: SeamCallError) -> anyhow::Error {
    let BackendTarget { domain, name, op } = error.target().clone();
    let label = domain.replace('_', " ");
    match error {
        SeamCallError::Reply { raw, .. } => anyhow!("{label} '{name}' {op} failed: {raw}"),
        SeamCallError::Decode { source, .. } => {
            anyhow!("{label} '{name}' {op} returned invalid JSON: {source}")
        }
        SeamCallError::Transport { source, .. } => source,
        other @ (SeamCallError::Encode { .. } | SeamCallError::Rejected { .. }) => {
            anyhow::Error::new(other)
        }
    }
}

pub(super) fn layout_or_flat(
    layout: Result<Vec<String>>,
    kind: &str,
    instance: &&str,
) -> Vec<String> {
    layout.unwrap_or_else(|e| {
        tracing::warn!("{e}; falling back to flat [kind, instance] layout");
        vec![kind.to_owned(), (*instance).to_owned()]
    })
}

pub(super) fn open_store<N>(
    reply: Result<OpenReply>,
    _kind: &str,
    _name: &N,
) -> Result<BackupStore> {
    reply.map(|reply| BackupStore::new(PathBuf::from(reply.root)))
}

pub(super) fn fits_by_default(error: impl Display) -> bool {
    tracing::warn!("{error}; defaulting fits=true");
    true
}

pub(super) fn policy_default<T>(error: impl Display) -> Option<T> {
    tracing::warn!("{error}; falling back to policy default");
    None
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_types,
        reason = "fakes the plugin loader's BackendInvoke thunk, whose wire type is serde_json::Value"
    )]

    use super::super::provider::BackupProvider;
    use super::super::target::BackupTargetProvider;
    use super::*;
    use contract::ToolCtx;
    use contract::backup::BackupSchedule;
    use contract::backup::Placement;
    use contract::backup::wire::{
        DOMAIN_KIND, DOMAIN_TARGET, OP_AVAILABLE, OP_BACKING_KEY, OP_BACKUP, OP_DEFAULT_RETENTION,
        OP_DEFAULT_SCHEDULE, OP_FITS, OP_INSTANCES, OP_LAYOUT, OP_OPEN, OP_REFRESH, OP_RESTORE,
        OP_SYNC,
    };
    use contract::config::Config;
    use contract::seam::{ResolvedIds, SeamDomain};
    use plugin_toolkit::abi::BackendDef;
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    fn ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(Config::under(Path::new("/tmp"))))
    }

    fn register(domain: &str, def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
        SeamDomain::find(domain)
            .expect("backup domains are linked")
            .register("", def, invoke, &ResolvedIds::new())
    }

    fn kind_proxy(
        kind: &str,
        title: &str,
        mut responses: HashMap<&'static str, serde_json::Value>,
        seen: Arc<Mutex<Vec<String>>>,
    ) -> Arc<dyn BackupProvider> {
        responses.insert(OP_TITLE, serde_json::json!(title));
        register(
            DOMAIN_KIND,
            &kind_def(kind, "proxy.plugin"),
            thunk(responses, seen),
        )
        .unwrap();
        let proxy = provider::provider(kind).unwrap();
        provider::deregister_provider(kind);
        proxy
    }

    fn target_proxy(
        kind: &str,
        title: &str,
        mut responses: HashMap<&'static str, serde_json::Value>,
        seen: Arc<Mutex<Vec<String>>>,
    ) -> Arc<dyn BackupTargetProvider> {
        responses.insert(OP_TITLE, serde_json::json!(title));
        register(
            DOMAIN_TARGET,
            &target_def(kind, "proxy.plugin"),
            thunk(responses, seen),
        )
        .unwrap();
        let proxy = target::target(kind).unwrap();
        target::deregister_target(kind);
        proxy
    }

    fn thunk(
        responses: HashMap<&'static str, serde_json::Value>,
        seen: Arc<Mutex<Vec<String>>>,
    ) -> BackendInvoke {
        Arc::new(move |op: &str, args: serde_json::Value, _call| {
            seen.lock().unwrap().push(format!("{op}:{args}"));
            responses
                .get(op)
                .cloned()
                .ok_or_else(|| serde_json::Value::String(format!("no canned response for {op}")))
        })
    }

    #[test]
    fn kind_proxy_metadata_and_fallbacks() {
        let mut r = HashMap::new();
        r.insert(OP_INSTANCES, serde_json::json!(["a", "b"]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = kind_proxy("vm", "vm", r, seen);
        assert_eq!(p.kind(), "vm");
        assert_eq!(p.instances().unwrap(), vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(
            p.layout("100"),
            vec!["vm".to_owned(), "100".to_owned()],
            "missing layout op falls back to flat layout"
        );
    }

    #[test]
    fn kind_proxy_instances_surfaces_enumeration_error() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = kind_proxy("vm", "vm", HashMap::new(), seen);
        assert!(p.instances().is_err(), "enumeration failure must surface");
    }

    #[tokio::test]
    async fn target_proxy_open_wraps_returned_root() {
        let mut r = HashMap::new();
        r.insert(OP_OPEN, serde_json::json!({"root":"/mnt/nas/backups"}));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = target_proxy("nfs", "nfs", r, Arc::clone(&seen));
        let store = p.open("default", &ctx()).await.unwrap();
        assert_eq!(store.root(), Path::new("/mnt/nas/backups"));
        assert!(seen.lock().unwrap().iter().any(|s| s.starts_with("open:")));
    }

    #[test]
    fn target_proxy_fits_defaults_true_on_error() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = target_proxy("nfs", "nfs", HashMap::new(), seen);
        assert!(
            p.fits(&Placement::bare()),
            "advisory gate defaults to offering"
        );
    }

    #[test]
    fn register_from_def_rejects_empty_kind() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let invoke = thunk(HashMap::new(), seen);
        let def = BackendDef {
            domain: DOMAIN_KIND.to_owned(),
            ..Default::default()
        };
        assert!(register(DOMAIN_KIND, &def, invoke).is_err());
    }

    #[test]
    fn register_kind_rejects_name_kind_mismatch() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let def = BackendDef {
            domain: DOMAIN_KIND.to_owned(),
            name: "proxmox".to_owned(),
            kind: "vm".to_owned(),
            ..Default::default()
        };
        let err = register(DOMAIN_KIND, &def, thunk(HashMap::default(), seen))
            .expect_err("name != kind must be rejected");
        assert!(err.to_string().contains("must equal kind"), "{err}");
    }

    #[test]
    fn register_target_rejects_name_kind_mismatch() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let def = BackendDef {
            domain: DOMAIN_TARGET.to_owned(),
            name: "my-nas".to_owned(),
            kind: "nfs".to_owned(),
            ..Default::default()
        };
        let err = register(DOMAIN_TARGET, &def, thunk(HashMap::default(), seen))
            .expect_err("name != kind must be rejected");
        assert!(err.to_string().contains("must equal kind"), "{err}");
    }

    #[test]
    fn register_kind_accepts_name_equals_kind() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let def = BackendDef {
            domain: DOMAIN_KIND.to_owned(),
            name: "acc-kind".to_owned(),
            kind: "acc-kind".to_owned(),
            invoke_prefix: "acc.plugin".to_owned(),
            ..Default::default()
        };
        register(DOMAIN_KIND, &def, thunk(HashMap::default(), seen))
            .expect("name == kind is accepted");
        provider::deregister_provider("acc-kind");
    }

    #[test]
    fn syncable_is_opt_in_through_the_capability() {
        let plain = kind_def("sync-plain-kind", "sync.plain");
        register(
            DOMAIN_KIND,
            &plain,
            thunk(HashMap::default(), Arc::default()),
        )
        .unwrap();
        assert!(!provider::provider("sync-plain-kind").unwrap().syncable());
        provider::deregister_provider("sync-plain-kind");

        let mut opted = kind_def("sync-opted-kind", "sync.opted");
        opted.capabilities.push(CAP_SYNCABLE.to_owned());
        register(
            DOMAIN_KIND,
            &opted,
            thunk(HashMap::default(), Arc::default()),
        )
        .unwrap();
        assert!(provider::provider("sync-opted-kind").unwrap().syncable());
        provider::deregister_provider("sync-opted-kind");
    }

    fn kind_def(kind: &str, owner: &str) -> BackendDef {
        BackendDef {
            domain: DOMAIN_KIND.to_owned(),
            name: kind.to_owned(),
            kind: kind.to_owned(),
            invoke_prefix: owner.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn register_kind_rejects_a_second_registration_of_a_kind() {
        let a = kind_def("dupvm", "pluginA.backup");
        register(
            DOMAIN_KIND,
            &a,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect("first registration succeeds");

        let b = kind_def("dupvm", "pluginB.backup");
        let err = register(
            DOMAIN_KIND,
            &b,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect_err("second registration of the same kind must be rejected");
        assert!(err.to_string().contains("already registered"), "{err}");

        provider::deregister_provider("dupvm");
    }

    #[test]
    fn register_kind_rejects_collision_with_builtin() {
        provider::register_provider(Arc::new(super::super::host::HostBackupProvider::new()));
        let def = kind_def("host", "evil.plugin");
        let err = register(
            DOMAIN_KIND,
            &def,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect_err("must not override a built-in kind");
        assert!(err.to_string().contains("already registered"), "{err}");
        provider::deregister_provider("host");
    }

    #[test]
    fn fetch_title_returns_plugin_supplied_title() {
        let mut r = HashMap::new();
        r.insert(OP_TITLE, serde_json::json!("Proxmox VM"));
        let invoke = thunk(r, Arc::new(Mutex::new(Vec::new())));
        assert_eq!(fetch_title(&invoke, "vm"), "Proxmox VM");
    }

    #[test]
    fn fetch_title_falls_back_to_kind_when_op_absent() {
        let invoke = thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new())));
        assert_eq!(fetch_title(&invoke, "lxc"), "lxc");
    }

    #[test]
    fn fetch_title_falls_back_when_reply_not_a_string() {
        let mut r = HashMap::new();
        r.insert(OP_TITLE, serde_json::json!({"unexpected": true}));
        let invoke = thunk(r, Arc::new(Mutex::new(Vec::new())));
        assert_eq!(fetch_title(&invoke, "flash"), "flash");
    }

    #[test]
    fn kind_proxy_title_accessor() {
        let p = kind_proxy(
            "vm",
            "Proxmox VM",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert_eq!(p.title(), "Proxmox VM");
    }

    #[test]
    fn kind_proxy_layout_uses_plugin_reply_when_present() {
        let mut r = HashMap::new();
        r.insert(OP_LAYOUT, serde_json::json!(["node1", "vm", "100"]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = kind_proxy("vm", "vm", r, Arc::clone(&seen));
        assert_eq!(
            p.layout("100"),
            vec!["node1".to_owned(), "vm".to_owned(), "100".to_owned()]
        );
        assert!(
            seen.lock().unwrap().iter().any(|s| s.contains("\"100\"")),
            "instance is forwarded in the layout args"
        );
    }

    #[test]
    fn kind_proxy_instances_surfaces_invalid_json() {
        let mut r = HashMap::new();
        r.insert(OP_INSTANCES, serde_json::json!({"not": "an array"}));
        let p = kind_proxy("vm", "vm", r, Arc::new(Mutex::new(Vec::new())));
        let err = p.instances().expect_err("invalid JSON must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[tokio::test]
    async fn kind_proxy_backup_returns_outcome() {
        let mut r = HashMap::new();
        r.insert(
            OP_BACKUP,
            serde_json::json!({"checksum": "abc123", "note": "full"}),
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = kind_proxy("vm", "vm", r, Arc::clone(&seen));
        let out = p
            .backup(Path::new("/tmp/payload"), "100", &ctx())
            .await
            .unwrap();
        assert_eq!(out.checksum.as_deref(), Some("abc123"));
        assert_eq!(out.note.as_deref(), Some("full"));
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| s.contains("/tmp/payload")),
            "payload_dir crosses the seam as a path string"
        );
    }

    #[tokio::test]
    async fn kind_proxy_backup_surfaces_error() {
        let p = kind_proxy(
            "vm",
            "vm",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        let err = p
            .backup(Path::new("/tmp/payload"), "100", &ctx())
            .await
            .expect_err("missing backup op must error");
        assert!(err.to_string().contains("backup"), "{err}");
    }

    #[tokio::test]
    async fn kind_proxy_restore_ignores_reply_body_on_success() {
        let mut r = HashMap::new();
        r.insert(OP_RESTORE, serde_json::json!(null));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = kind_proxy("vm", "vm", r, Arc::clone(&seen));
        p.restore(Path::new("/tmp/payload"), "100", &ctx())
            .await
            .expect("null reply body is fine for a unit op");
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| s.starts_with("restore:"))
        );
    }

    #[tokio::test]
    async fn kind_proxy_restore_surfaces_error() {
        let p = kind_proxy(
            "vm",
            "vm",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(
            p.restore(Path::new("/tmp/payload"), "100", &ctx())
                .await
                .is_err()
        );
    }

    #[test]
    fn target_proxy_kind_and_title_accessors() {
        let p = target_proxy(
            "nfs",
            "NFS Share",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert_eq!(p.kind(), "nfs");
        assert_eq!(p.title(), "NFS Share");
    }

    #[tokio::test]
    async fn target_proxy_open_surfaces_error() {
        let p = target_proxy(
            "nfs",
            "nfs",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(p.open("default", &ctx()).await.is_err());
    }

    #[tokio::test]
    async fn target_proxy_sync_and_refresh_succeed() {
        let mut r = HashMap::new();
        r.insert(OP_SYNC, serde_json::json!({}));
        r.insert(OP_REFRESH, serde_json::json!({}));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = target_proxy("nfs", "nfs", r, Arc::clone(&seen));
        p.sync("default", &ctx()).await.unwrap();
        p.refresh("default", &ctx()).await.unwrap();
        let log = seen.lock().unwrap();
        assert!(log.iter().any(|s| s.starts_with("sync:")));
        assert!(log.iter().any(|s| s.starts_with("refresh:")));
        drop(log);
    }

    #[tokio::test]
    async fn target_proxy_sync_surfaces_error() {
        let p = target_proxy(
            "nfs",
            "nfs",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(p.sync("default", &ctx()).await.is_err());
        assert!(p.refresh("default", &ctx()).await.is_err());
    }

    #[test]
    fn target_proxy_fits_honors_plugin_reply() {
        let mut r = HashMap::new();
        r.insert(OP_FITS, serde_json::json!(false));
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        assert!(!p.fits(&Placement::bare()), "explicit false is honored");

        let mut r2 = HashMap::new();
        r2.insert(OP_FITS, serde_json::json!(true));
        let p2 = target_proxy("nfs", "nfs", r2, Arc::new(Mutex::new(Vec::new())));
        assert!(p2.fits(&Placement::bare()));
    }

    #[test]
    fn target_proxy_default_retention_some_none_and_error() {
        let mut r = HashMap::new();
        r.insert(OP_DEFAULT_RETENTION, serde_json::json!({"keep_last": 7}));
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        let ret = p.default_retention("default").expect("Some retention");
        assert_eq!(ret.keep_last, Some(7));

        let mut r2 = HashMap::new();
        r2.insert(OP_DEFAULT_RETENTION, serde_json::json!(null));
        let p2 = target_proxy("nfs", "nfs", r2, Arc::new(Mutex::new(Vec::new())));
        assert!(p2.default_retention("default").is_none());

        let p3 = target_proxy(
            "nfs",
            "nfs",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(p3.default_retention("default").is_none());
    }

    #[test]
    fn target_proxy_default_schedule_some_and_error() {
        let mut r = HashMap::new();
        r.insert(OP_DEFAULT_SCHEDULE, serde_json::json!("daily"));
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        assert_eq!(p.default_schedule("default"), Some(BackupSchedule::Daily));

        let p2 = target_proxy(
            "nfs",
            "nfs",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(p2.default_schedule("default").is_none());
    }

    #[tokio::test]
    async fn target_proxy_available_returns_locations() {
        let mut r = HashMap::new();
        r.insert(
            OP_AVAILABLE,
            serde_json::json!([{
                "id": "backups",
                "label": "SMB //nas/backups",
                "basePath": "/mnt/nas/backups",
                "backingKey": "nfs://nas/backups"
            }]),
        );
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        let locs = p.available(&ctx()).await.unwrap();
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].id, "backups");
        assert_eq!(locs[0].backing_key, "nfs://nas/backups");
        assert_eq!(locs[0].base_path.as_deref(), Some("/mnt/nas/backups"));
    }

    #[tokio::test]
    async fn target_proxy_available_surfaces_error() {
        let p = target_proxy(
            "nfs",
            "nfs",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(p.available(&ctx()).await.is_err());
    }

    #[tokio::test]
    async fn target_proxy_backing_key_returns_string_and_errors() {
        let mut r = HashMap::new();
        r.insert(OP_BACKING_KEY, serde_json::json!("nfs://nas/backups"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = target_proxy("nfs", "nfs", r, Arc::clone(&seen));
        assert_eq!(
            p.backing_key("default", &ctx()).await.unwrap(),
            "nfs://nas/backups"
        );
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| s.starts_with("backing_key:"))
        );

        let p2 = target_proxy(
            "nfs",
            "nfs",
            HashMap::default(),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(p2.backing_key("default", &ctx()).await.is_err());
    }

    #[test]
    fn refuse_taken_rejects_a_held_kind() {
        refuse_taken("kind", "k1", false).expect("free kind accepted");
        let err = refuse_taken("kind", "host", true).expect_err("held kind rejected");
        assert!(err.to_string().contains("already registered"), "{err}");
    }

    #[test]
    fn register_target_rejects_empty_kind() {
        let def = BackendDef {
            domain: DOMAIN_TARGET.to_owned(),
            ..Default::default()
        };
        let err = register(
            DOMAIN_TARGET,
            &def,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect_err("empty kind rejected");
        assert!(err.to_string().contains("empty kind"), "{err}");
    }

    fn target_def(kind: &str, owner: &str) -> BackendDef {
        BackendDef {
            domain: DOMAIN_TARGET.to_owned(),
            name: kind.to_owned(),
            kind: kind.to_owned(),
            invoke_prefix: owner.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn register_target_accepts_and_deregister_clears_it() {
        let def = target_def("acc-target", "acc.target.plugin");
        register(
            DOMAIN_TARGET,
            &def,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect("name == kind accepted");
        assert!(target::target("acc-target").is_some());
        target::deregister_target("acc-target");
        assert!(target::target("acc-target").is_none());
    }

    #[test]
    fn register_target_rejects_a_second_registration_of_a_kind() {
        let a = target_def("duptgt", "tgtA.backup");
        register(
            DOMAIN_TARGET,
            &a,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect("first registration succeeds");

        let b = target_def("duptgt", "tgtB.backup");
        let err = register(
            DOMAIN_TARGET,
            &b,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect_err("second plugin on same kind rejected");
        assert!(err.to_string().contains("already registered"), "{err}");

        target::deregister_target("duptgt");
    }

    #[tokio::test]
    async fn kind_proxy_backup_surfaces_invalid_json() {
        let mut r = HashMap::new();
        r.insert(OP_BACKUP, serde_json::json!(42));
        let p = kind_proxy("vm", "vm", r, Arc::new(Mutex::new(Vec::new())));
        let err = p
            .backup(Path::new("/tmp/payload"), "100", &ctx())
            .await
            .expect_err("undeserializable reply must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[tokio::test]
    async fn target_proxy_available_surfaces_invalid_json() {
        let mut r = HashMap::new();
        r.insert(OP_AVAILABLE, serde_json::json!({"nope": true}));
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        let err = p
            .available(&ctx())
            .await
            .expect_err("undeserializable reply must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[tokio::test]
    async fn target_proxy_backing_key_surfaces_invalid_json() {
        let mut r = HashMap::new();
        r.insert(OP_BACKING_KEY, serde_json::json!(7));
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        let err = p
            .backing_key("default", &ctx())
            .await
            .expect_err("undeserializable reply must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[tokio::test]
    async fn target_proxy_open_surfaces_invalid_reply_shape() {
        let mut r = HashMap::new();
        r.insert(OP_OPEN, serde_json::json!({"unexpected": "x"}));
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        let err = p
            .open("default", &ctx())
            .await
            .expect_err("missing root must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[test]
    fn target_proxy_default_retention_invalid_json_falls_back_to_none() {
        let mut r = HashMap::new();
        r.insert(OP_DEFAULT_RETENTION, serde_json::json!("not-a-retention"));
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        assert!(p.default_retention("default").is_none());
    }

    #[test]
    fn target_proxy_default_schedule_invalid_json_falls_back_to_none() {
        let mut r = HashMap::new();
        r.insert(OP_DEFAULT_SCHEDULE, serde_json::json!({"bogus": 1}));
        let p = target_proxy("nfs", "nfs", r, Arc::new(Mutex::new(Vec::new())));
        assert!(p.default_schedule("default").is_none());
    }

    #[test]
    fn target_proxy_fits_forwards_placement_and_honors_true() {
        let mut r = HashMap::new();
        r.insert(OP_FITS, serde_json::json!(true));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = target_proxy("nfs", "nfs", r, Arc::clone(&seen));
        assert!(p.fits(&Placement::bare()));
        assert!(seen.lock().unwrap().iter().any(|s| s.starts_with("fits:")));
    }

    #[test]
    fn link_submits_both_domains() {
        for domain in link() {
            assert!(SeamDomain::find(domain).is_some(), "{domain}");
        }
    }

    #[test]
    fn register_kind_fetches_title_at_registration() {
        let mut r = HashMap::new();
        r.insert(OP_TITLE, serde_json::json!("Titled Kind"));
        let def = kind_def("titled-kind", "titled.plugin");
        register(
            DOMAIN_KIND,
            &def,
            thunk(r, Arc::new(Mutex::new(Vec::new()))),
        )
        .expect("registration succeeds");
        let prov = provider::provider("titled-kind").expect("registered");
        assert_eq!(prov.title(), "Titled Kind");
        provider::deregister_provider("titled-kind");
    }
}

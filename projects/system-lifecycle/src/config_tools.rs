//! Config store tools — CRUD over the host-owned config row store.
//!
//! Four canonical verbs (six-verb surface — no domain verb names):
//!   - `config.list`   — enumerate rows (optionally filtered by noun/host).
//!   - `config.detail` — fetch one row by noun+name.
//!   - `config.upsert` — create-or-replace a row owned by the local host
//!     (cross-host writes route via mesh once §3.3 lands).
//!   - `config.delete` — remove a row owned by the local host.
//!
//! Each `config_row` is owned by a system id. Only the owning system may
//! mutate it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use derive_tool::orca_tool;

// ── Args / Output ────────────────────────────────────────────────

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ConfigRowOut {
    pub id: String,
    pub host_owner: String,
    pub noun: String,
    pub name: String,
    pub json: String,
    pub is_replica: bool,
    pub updated_at: String,
    pub updated_by: String,
}

#[derive::orca_struct(args)]
#[derive(Debug)]
pub struct ConfigListArgs {
    #[arg(long)]
    #[orca(description = "Filter by noun (service, schedule, backup_job, nfs_watch, …).")]
    pub noun: Option<String>,
    #[arg(long)]
    #[orca(description = "Filter by owning system id.")]
    pub host: Option<String>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ConfigListOutput {
    pub rows: Vec<ConfigRowOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct ConfigGetArgs {
    #[schemars(description = "Row noun (service, schedule, backup_job, …).")]
    #[arg(help = "Row noun (service, schedule, backup_job, …)")]
    pub noun: String,
    #[schemars(description = "Row name (e.g. \"plex\", \"host.backup\").")]
    #[arg(help = "Row name (e.g. \"plex\", \"host.backup\").")]
    pub name: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ConfigGetOutput {
    pub row: Option<ConfigRowOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_csp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csp_restart_pending: Option<bool>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct ConfigSetArgs {
    pub noun: String,
    pub name: String,
    #[schemars(description = "JSON payload for the row. Must be a valid JSON document.")]
    #[arg(help = "JSON payload for the row. Must be a valid JSON document.")]
    pub json: String,
    #[arg(long)]
    #[schemars(
        description = "Owning system id. Defaults to this host. Must equal this host until cross-host routing lands (§3.3)."
    )]
    #[arg(
        help = "Owning system id. Defaults to this host. Must equal this host until cross-host routing lands (§3.3)."
    )]
    pub host: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct ConfigSetOutput {
    pub row: ConfigRowOut,
    pub created: bool,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct ConfigDeleteArgs {
    pub noun: String,
    pub name: String,
    #[arg(long)]
    #[schemars(description = "Owning system id. Defaults to this host.")]
    #[arg(help = "Owning system id. Defaults to this host.")]
    pub host: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy)]
pub struct ConfigDeleteOutput {
    pub removed: bool,
}

// ── Native support ───────────────────────────────────────────────────────────

mod native_support {
    use super::ConfigRowOut;

    impl From<db::config_store::ConfigRow> for ConfigRowOut {
        fn from(r: db::config_store::ConfigRow) -> Self {
            Self {
                id: r.id,
                host_owner: r.host_owner,
                noun: r.noun,
                name: r.name,
                json: redacted_json(&r.json),
                is_replica: r.is_replica,
                updated_at: r.updated_at,
                updated_by: r.updated_by,
            }
        }
    }

    fn redacted_json(json: &str) -> String {
        serde_json::from_str(json).map_or_else(
            |_| utils::scrub::REDACTED.to_owned(),
            |value| utils::scrub::redact_json(value).to_string(),
        )
    }

    /// This host's system id, which is what owns a config row.
    pub(super) fn local_system(_conn: &db::Conn) -> String {
        system::host_identity::machine_id().to_owned()
    }
}

fn is_csp_row(noun: &str, name: &str) -> bool {
    noun == crate::csp::CONFIG_NOUN && name == crate::csp::CONFIG_NAME
}

// ── Tools ────────────────────────────────────────────────────────────────────

#[orca_tool(
    domain = "config",
    verb = "list",
    role = "admin",
    description = "List config rows. Optionally filter by noun and/or host_owner."
)]
async fn config_list(
    args: ConfigListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ConfigListOutput> {
    let conn = db::open_default()?;
    let rows: Vec<ConfigRowOut> =
        db::config_store::list(&conn, args.noun.as_deref(), args.host.as_deref())?
            .into_iter()
            .map(Into::into)
            .collect();
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(rows, &params);
    Ok(ConfigListOutput {
        rows: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[orca_tool(
    domain = "config",
    verb = "detail",
    role = "admin",
    description = "Fetch a single config row by noun+name."
)]
async fn config_get(
    args: ConfigGetArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ConfigGetOutput> {
    let conn = db::open_default()?;
    let row = db::config_store::get(&conn, &args.noun, &args.name)?.map(Into::into);
    let (effective_csp, csp_restart_pending) = if is_csp_row(&args.noun, &args.name) {
        let configured = crate::csp::compose(&[], &crate::csp::Relaxations::load(&conn));
        match crate::csp::enforced() {
            Some(enforced) => {
                let pending = enforced != configured;
                (Some(enforced), Some(pending))
            }
            None => (Some(configured), None),
        }
    } else {
        (None, None)
    };
    Ok(ConfigGetOutput {
        row,
        effective_csp,
        csp_restart_pending,
    })
}

/// Nouns with a dedicated, role-gated write tool are not writable through `config.*`.
fn ensure_generic_writable(noun: &str) -> anyhow::Result<()> {
    let writer = match noun {
        system_storage::storage_quota::CONFIG_NOUN => "storage.quota.config.upsert",
        mesh::power::policy::CONFIG_NOUN => "system.power.config.upsert",
        _ => return Ok(()),
    };
    if system::update::is_dev() {
        anyhow::bail!("config noun '{noun}' is written only by {writer}");
    }
    anyhow::bail!("config row not writable")
}

#[orca_tool(
    domain = "config",
    verb = "upsert",
    description = "[MUTATES STATE] Upsert a config row. Refuses to write rows owned by a different host — cross-host writes route via the mesh once peer-tool dispatch lands (§3.3)."
)]
async fn config_set(
    args: ConfigSetArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ConfigSetOutput> {
    ensure_generic_writable(&args.noun)?;
    if is_csp_row(&args.noun, &args.name) {
        let caller = ctx.relay_caller();
        let admin = caller.is_some_and(|c| dispatch::tool_roles::satisfies(&c.role, "admin"));
        anyhow::ensure!(
            admin,
            "{}",
            utils::refusal::deny("config server/csp", "requires role 'admin'")
        );
        crate::csp::Relaxations::parse(&args.json)
            .map_err(|e| anyhow::anyhow!("invalid server/csp: {e:#}"))?;
    }
    let verified = ctx.verified_caller();
    anyhow::ensure!(
        args.noun != "schedule" || verified.is_some(),
        "config schedule requires a verified caller"
    );
    let updated_by = verified.map_or("cli", |c| c.user_id.as_str());
    let conn = db::open_default()?;
    let local = native_support::local_system(&conn);
    let owner = args.host.unwrap_or_else(|| local.clone());
    anyhow::ensure!(
        !is_csp_row(&args.noun, &args.name) || owner == local,
        "config server/csp can only be set on the local host"
    );
    let created = db::config_store::set(
        &conn,
        &local,
        db::config_store::RowKey {
            host_owner: &owner,
            noun: &args.noun,
            name: &args.name,
        },
        &args.json,
        updated_by,
    )?;
    if args.noun == "schedule"
        && let Some(caller) = verified
    {
        crate::scheduler::record_owner(
            &conn,
            crate::scheduler::SavedSchedule {
                host_owner: &owner,
                name: &args.name,
                json: &args.json,
            },
            caller,
            mesh::custody_cleared(ctx),
        )?;
    }
    let row = db::config_store::get(&conn, &args.noun, &args.name)?
        .ok_or_else(|| anyhow::anyhow!("row vanished after write"))?
        .into();
    Ok(ConfigSetOutput { row, created })
}

#[orca_tool(
    domain = "config",
    verb = "delete",
    description = "[MUTATES STATE] Delete a config row owned by the local host."
)]
async fn config_delete(
    args: ConfigDeleteArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ConfigDeleteOutput> {
    ensure_generic_writable(&args.noun)?;
    let conn = db::open_default()?;
    let local = native_support::local_system(&conn);
    let owner = args.host.unwrap_or_else(|| local.clone());
    let deleted_by = ctx.verified_caller().map_or("cli", |c| c.user_id.as_str());
    let removed = db::config_store::delete(
        &conn,
        &local,
        db::config_store::RowKey {
            host_owner: &owner,
            noun: &args.noun,
            name: &args.name,
        },
        deleted_by,
    )?;
    if removed && args.noun == "schedule" {
        db::schedule_owners::delete(&conn, &args.name)?;
    }
    Ok(ConfigDeleteOutput { removed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx(dir: &std::path::Path) -> contract::ToolCtx {
        use contract::config::{Config, Model};
        contract::ToolCtx::new(std::sync::Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: dir.to_path_buf(),
            memory_root: dir.to_path_buf(),
            db_path: dir.join("ctx.db"),
            ports: contract::config::Ports::default(),
        }))
    }

    fn detail(noun: &str, name: &str, ctx: &contract::ToolCtx) -> ConfigGetOutput {
        run(config_get(
            ConfigGetArgs {
                noun: noun.into(),
                name: name.into(),
            },
            ctx,
        ))
        .unwrap()
    }

    fn run<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn detail_reports_enforced_csp_and_pending_restart() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("cfg.db"), || {
            let ctx = test_ctx(dir.path());
            let strict = crate::csp::strict();
            let out = detail("server", "csp", &ctx);
            assert_eq!(out.effective_csp, Some(strict.clone()));
            assert_eq!(out.csp_restart_pending, None);
            assert_eq!(detail("service", "plex", &ctx).effective_csp, None);

            let conn = db::open_default().unwrap();
            conn.execute(
                "INSERT INTO config_rows (id, host_owner, noun, name, json, is_replica)
                 VALUES ('r1', 'other', 'server', 'csp', ?1, 1)",
                [r#"{"img-src":["https://replica.example"]}"#],
            )
            .unwrap();
            let local = crate::csp::Relaxations::load(&conn);
            assert!(local.img_src.is_empty(), "replica row must not apply");
            drop(conn);

            crate::csp::set_enforced(&strict);
            let conn = db::open_default().unwrap();
            db::config_store::set(
                &conn,
                "h",
                db::config_store::RowKey {
                    host_owner: "h",
                    noun: "server",
                    name: "csp",
                },
                r#"{"img-src":["https://img.example"]}"#,
                "test",
            )
            .unwrap();
            let out = detail("server", "csp", &ctx);
            assert_eq!(out.effective_csp, Some(strict));
            assert_eq!(out.csp_restart_pending, Some(true));
        });
    }

    fn upsert(json: &str, ctx: &contract::ToolCtx) -> anyhow::Result<ConfigSetOutput> {
        run(config_set(
            ConfigSetArgs {
                noun: "server".into(),
                name: "csp".into(),
                json: json.into(),
                host: None,
            },
            ctx,
        ))
    }

    fn caller(role: &str) -> contract::CallerIdentity {
        contract::CallerIdentity {
            user_id: "u".into(),
            username: "u".into(),
            role: role.into(),
            can_mutate: true,
        }
    }

    #[test]
    fn upsert_server_csp_requires_admin_and_valid_relaxations() {
        let dir = tempfile::tempdir().unwrap();
        system::host_identity::init(dir.path()).ok();
        db::with_thread_db_path(&dir.path().join("cfg.db"), || {
            let ok = r#"{"img-src":["https://img.example"]}"#;
            assert!(upsert(ok, &test_ctx(dir.path())).is_err());
            let user = test_ctx(dir.path()).with_auth(caller("user"));
            assert!(upsert(ok, &user).is_err());
            let admin = test_ctx(dir.path()).with_auth(caller("admin"));
            assert!(upsert(r#"{"script-src":["*"]}"#, &admin).is_err());
            assert!(upsert(r#"{"frame-ancestors":["*"]}"#, &admin).is_err());
            assert!(upsert(ok, &admin).is_ok());
            let mut verified_user = test_ctx(dir.path()).with_auth(caller("admin"));
            verified_user.set_verified_caller(Some(caller("user")));
            assert!(upsert(ok, &verified_user).is_err());
            let mut verified_admin = test_ctx(dir.path()).with_auth(caller("user"));
            verified_admin.set_verified_caller(Some(caller("admin")));
            assert!(upsert(ok, &verified_admin).is_ok());
            let remote = run(config_set(
                ConfigSetArgs {
                    noun: "server".into(),
                    name: "csp".into(),
                    json: ok.into(),
                    host: Some("other-host".into()),
                },
                &admin,
            ));
            assert!(remote.is_err());
        });
    }

    #[test]
    fn upsert_schedule_records_only_a_verified_caller_as_owner() {
        let dir = tempfile::tempdir().unwrap();
        system::host_identity::init(dir.path()).ok();
        db::with_thread_db_path(&dir.path().join("cfg.db"), || {
            let write = |ctx: &contract::ToolCtx| {
                run(config_set(
                    ConfigSetArgs {
                        noun: "schedule".into(),
                        name: "nightly".into(),
                        json: r#"{"job":"x.y","cron":"@hourly"}"#.into(),
                        host: None,
                    },
                    ctx,
                ))
            };
            assert!(write(&test_ctx(dir.path())).is_err());
            assert!(write(&test_ctx(dir.path()).with_auth(caller("super-admin"))).is_err());
            let mut ctx = test_ctx(dir.path()).with_auth(caller("super-admin"));
            ctx.set_verified_caller(Some(caller("user")));
            let row = write(&ctx).unwrap().row;
            assert_eq!(row.updated_by, "u");
            let conn = db::open_default().unwrap();
            let owner = db::schedule_owners::get(&conn, "nightly").unwrap().unwrap();
            assert_eq!((owner.user_id.as_str(), owner.role.as_str()), ("u", "user"));
        });
    }

    #[test]
    fn a_custody_schedule_saved_over_the_mesh_without_a_ca_proof_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        system::host_identity::init(dir.path()).ok();
        db::with_thread_db_path(&dir.path().join("cfg.db"), || {
            let conn = db::open_default().unwrap();
            identities::users::insert(
                &conn,
                &identities::users::NewUser {
                    id: "u",
                    username: "u",
                    password_hash: "x",
                    role: "admin",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
            drop(conn);
            let save = |name: &str, ctx: &contract::ToolCtx| {
                run(config_set(
                    ConfigSetArgs {
                        noun: "schedule".into(),
                        name: name.into(),
                        json: r#"{"job":"system.update","cron":"@hourly"}"#.into(),
                        host: None,
                    },
                    ctx,
                ))
                .unwrap();
                let conn = db::open_default().unwrap();
                db::config_store::get(&conn, "schedule", name)
                    .unwrap()
                    .unwrap()
            };
            let mut forged = test_ctx(dir.path());
            forged.set_verified_caller(Some(caller("admin")));
            forged.register_service(mesh::RelayingPeer("peer-a".into()));
            let row = save("forged", &forged);
            assert!(
                crate::scheduler::ownerless_reason(&row)
                    .unwrap_or_default()
                    .contains("CA proof"),
                "a forged admin's custody job must not run"
            );

            let mut local = test_ctx(dir.path());
            local.set_verified_caller(Some(caller("admin")));
            assert!(crate::scheduler::ownerless_reason(&save("local", &local)).is_none());
        });
    }

    #[test]
    fn a_cleared_schedule_edited_over_the_mesh_without_a_ca_proof_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        system::host_identity::init(dir.path()).ok();
        db::with_thread_db_path(&dir.path().join("cfg.db"), || {
            let conn = db::open_default().unwrap();
            identities::users::insert(
                &conn,
                &identities::users::NewUser {
                    id: "u",
                    username: "u",
                    password_hash: "x",
                    role: "admin",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
            drop(conn);
            let save = |json: &str, ctx: &contract::ToolCtx| {
                run(config_set(
                    ConfigSetArgs {
                        noun: "schedule".into(),
                        name: "nightly".into(),
                        json: json.into(),
                        host: None,
                    },
                    ctx,
                ))
                .unwrap();
                let conn = db::open_default().unwrap();
                db::config_store::get(&conn, "schedule", "nightly")
                    .unwrap()
                    .unwrap()
            };
            let mut local = test_ctx(dir.path());
            local.set_verified_caller(Some(caller("admin")));
            let cleared = save(r#"{"job":"system.update","cron":"@daily"}"#, &local);
            assert!(crate::scheduler::ownerless_reason(&cleared).is_none());

            let mut forged = test_ctx(dir.path());
            forged.set_verified_caller(Some(caller("admin")));
            forged.register_service(mesh::RelayingPeer("peer-a".into()));
            let edited = save(r#"{"job":"system.update","cron":"@hourly"}"#, &forged);
            assert!(
                crate::scheduler::ownerless_reason(&edited)
                    .unwrap_or_default()
                    .contains("CA proof")
            );
        });
    }

    #[test]
    fn config_reads_require_admin() {
        assert_eq!(dispatch::required_role("config.list"), Some("admin"));
        assert_eq!(dispatch::required_role("config.detail"), Some("admin"));
    }

    #[test]
    fn config_reads_redact_credential_fields() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("cfg.db"), || {
            let ctx = test_ctx(dir.path());
            let conn = db::open_default().unwrap();
            db::config_store::set(
                &conn,
                "h",
                db::config_store::RowKey {
                    host_owner: "h",
                    noun: "service",
                    name: "plex",
                },
                r#"{"url":"http://plex","apiKey":"hunter2","auth":{"password":"pw"}}"#,
                "test",
            )
            .unwrap();
            drop(conn);
            let row = detail("service", "plex", &ctx).row.unwrap();
            assert!(!row.json.contains("hunter2") && !row.json.contains("\"pw\""));
            assert!(row.json.contains("http://plex"));
            let listed = run(config_list(
                ConfigListArgs {
                    noun: Some("service".into()),
                    host: None,
                    limit: None,
                    cursor: None,
                },
                &ctx,
            ))
            .unwrap();
            assert!(!listed.rows[0].json.contains("hunter2"));
        });
    }

    #[test]
    fn generic_config_tools_refuse_storage_quota_rows() {
        let dir = tempfile::tempdir().unwrap();
        system::host_identity::init(dir.path()).ok();
        db::with_thread_db_path(&dir.path().join("cfg.db"), || {
            for role in ["user", "admin"] {
                let ctx = test_ctx(dir.path()).with_auth(caller(role));
                let set = run(config_set(
                    ConfigSetArgs {
                        noun: system_storage::storage_quota::CONFIG_NOUN.into(),
                        name: "fleet".into(),
                        json: "{}".into(),
                        host: None,
                    },
                    &ctx,
                ));
                assert!(set.is_err(), "{role}");
                let del = run(config_delete(
                    ConfigDeleteArgs {
                        noun: system_storage::storage_quota::CONFIG_NOUN.into(),
                        name: "fleet".into(),
                        host: None,
                    },
                    &ctx,
                ));
                assert!(del.is_err(), "{role}");
            }
            let conn = db::open_default().unwrap();
            assert!(
                db::config_store::list(
                    &conn,
                    Some(system_storage::storage_quota::CONFIG_NOUN),
                    None
                )
                .unwrap()
                .is_empty()
            );
        });
    }
}

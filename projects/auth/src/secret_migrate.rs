use anyhow::{anyhow, bail};
use derive_tool::orca_tool;
use secrets::CredentialRef;
use utils::secret::Secret;

#[derive::orca_struct(args, no_clone, no_default)]
pub struct SecretMigrateArgs {
    #[arg(long)]
    #[orca(description = "Registered backend that receives the secrets.")]
    pub backend: String,
    #[arg(long)]
    #[orca(
        description = "Reference prefix the backend accepts; `<prefix><item>/<field>` names each new item, where item is the secret name up to its last '.' and field is the rest."
    )]
    pub ref_prefix: String,
    #[arg(long = "name")]
    #[orca(
        default,
        description = "Inline secrets to move. Omit to move every inline secret."
    )]
    pub names: Vec<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "Apply the plan. Without it the plan is only shown."
    )]
    pub yes: bool,
}

#[derive::orca_struct(args, no_clone, no_default)]
pub struct SecretMigrateRestoreArgs {
    #[arg(long = "name", required = true)]
    #[orca(description = "Migrated secrets to point back at their kept inline value.")]
    pub names: Vec<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "Apply the restore. Without it the plan is only shown."
    )]
    pub yes: bool,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(tag = "state")]
pub enum MigrationOutcome {
    Planned,
    Migrated,
    Restored,
    Failed { reason: String },
}

#[derive::orca_struct(no_clone)]
pub struct SecretMigrationStep {
    pub name: String,
    pub ref_path: String,
    pub outcome: MigrationOutcome,
}

#[derive::orca_struct(no_clone)]
pub struct SecretMigrationReport {
    pub applied: bool,
    pub steps: Vec<SecretMigrationStep>,
    #[orca(description = "Kept inline values whose restore window closed during this run.")]
    pub expired: Vec<String>,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn target_ref(prefix: &str, name: &str) -> anyhow::Result<CredentialRef> {
    let (item, field) = name
        .rsplit_once('.')
        .ok_or_else(|| anyhow!("secret '{name}' has no item/field split"))?;
    CredentialRef::parse(format!("{prefix}{item}/{field}")).map_err(|e| anyhow!(e))
}

fn planned_names(names: Vec<String>) -> anyhow::Result<Vec<String>> {
    let inline: Vec<String> = db::pool::Db::process()
        .read(secrets::list)?
        .into_iter()
        .filter(|r| r.backend == "inline")
        .map(|r| r.name)
        .collect();
    if names.is_empty() {
        return Ok(inline);
    }
    if let Some(missing) = names.iter().find(|n| !inline.contains(n)) {
        bail!("'{missing}' is not an inline secret");
    }
    Ok(names)
}

async fn migrate_one(backend: &str, name: &str, reference: &CredentialRef) -> anyhow::Result<()> {
    let _guard = crate::secrets::lock_secret(name).await?;
    let (record, value) = db::pool::Db::process().read(|c| {
        let record = secrets::get(c, name)?
            .filter(|r| r.backend == "inline")
            .ok_or_else(|| anyhow!("'{name}' is no longer an inline secret"))?;
        let value = secrets::read_inline_value(c, name)?
            .filter(|v| !v.is_empty())
            .ok_or_else(|| anyhow!("inline secret '{name}' has no stored value"))?;
        Ok((record, Secret::new(value)))
    })?;
    let value_str = value.expose_secret().as_str();
    let scrubbed =
        |e: anyhow::Error| anyhow!(scrub::redact_values(&format!("{e:#}"), &[value_str]));
    contract::secrets_backend::ref_scope(backend, reference.as_str()).await?;
    contract::secrets_backend::create(backend, reference.as_str(), value_str)
        .await
        .map_err(scrubbed)?;
    let read_back = Secret::new(
        contract::secrets_backend::resolve(backend, reference.as_str())
            .await
            .map_err(scrubbed)?,
    );
    if read_back.expose_secret() != value.expose_secret() {
        bail!(
            "'{}' read back a different value than was written; the ref was not bound",
            reference.as_str()
        );
    }
    db::pool::Db::process().tx(|c| {
        secrets::bind(c, name, backend, reference, record.description.as_deref())?;
        secrets::retain_migrated_value(c, name, value_str, now_secs())
    })
}

fn step(
    name: String,
    reference: Result<&CredentialRef, &anyhow::Error>,
    outcome: MigrationOutcome,
) -> SecretMigrationStep {
    SecretMigrationStep {
        name,
        ref_path: reference.map(|r| r.as_str().to_owned()).unwrap_or_default(),
        outcome,
    }
}

#[orca_tool(
    id = "32f45a4e-99c8-7ee7-a124-08aaa30e86e4",
    domain = "secrets.migrate",
    verb = "create",
    role = "super-admin",
    local_only = true,
    data_mutation = false,
    description = "Move inline secrets to references on a backend. Plans the move by default; with `yes` it creates each item, reads it back to verify, binds the ref and keeps the inline value for a 7-day restore window (`secrets migrate delete`)."
)]
async fn secret_migrate_create(
    args: SecretMigrateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretMigrationReport> {
    secrets::ensure_backend_registered(&args.backend)?;
    if args.backend == "inline" {
        bail!("the inline store cannot be a migration target");
    }
    let expired = if args.yes {
        db::pool::Db::process().tx(|c| secrets::expire_migrated_values(c, now_secs()))?
    } else {
        Vec::new()
    };
    let mut steps = Vec::new();
    for name in planned_names(args.names)? {
        let reference = target_ref(&args.ref_prefix, &name);
        let outcome = match (&reference, args.yes) {
            (Err(e), _) => MigrationOutcome::Failed {
                reason: format!("{e:#}"),
            },
            (Ok(_), false) => MigrationOutcome::Planned,
            (Ok(r), true) => match migrate_one(&args.backend, &name, r).await {
                Ok(()) => MigrationOutcome::Migrated,
                Err(e) => MigrationOutcome::Failed {
                    reason: format!("{e:#}"),
                },
            },
        };
        steps.push(step(name, reference.as_ref(), outcome));
    }
    Ok(SecretMigrationReport {
        applied: args.yes,
        steps,
        expired,
    })
}

#[orca_tool(
    id = "6c622ddd-5282-74af-a5c5-445ea7d92261",
    domain = "secrets.migrate",
    verb = "delete",
    role = "super-admin",
    local_only = true,
    data_mutation = false,
    description = "Undo a migration inside its restore window: point each named secret back at the inline value kept when it was migrated. Plans by default; `yes` applies."
)]
async fn secret_migrate_delete(
    args: SecretMigrateRestoreArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretMigrationReport> {
    let mut steps = Vec::new();
    for name in args.names {
        let record = db::pool::Db::process()
            .read(|c| secrets::get(c, &name))?
            .ok_or_else(|| anyhow!("no secret named '{name}'"))?;
        let outcome = if args.yes {
            let _guard = crate::secrets::lock_secret(&name).await?;
            match db::pool::Db::process()
                .tx(|c| secrets::restore_migrated_value(c, &name, now_secs()))
            {
                Ok(()) => MigrationOutcome::Restored,
                Err(e) => MigrationOutcome::Failed {
                    reason: format!("{e:#}"),
                },
            }
        } else {
            MigrationOutcome::Planned
        };
        steps.push(SecretMigrationStep {
            name,
            ref_path: record.ref_path,
            outcome,
        });
    }
    Ok(SecretMigrationReport {
        applied: args.yes,
        steps,
        expired: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    struct Vault {
        name: &'static str,
        items: Mutex<BTreeMap<String, String>>,
        tamper: bool,
    }

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for Vault {
        fn name(&self) -> &str {
            self.name
        }
        async fn resolve(&self, ref_path: &str) -> anyhow::Result<String> {
            let value = self
                .items
                .lock()
                .unwrap()
                .get(ref_path)
                .cloned()
                .ok_or_else(|| anyhow!("no item"))?;
            Ok(if self.tamper {
                format!("{value}!")
            } else {
                value
            })
        }
        async fn ref_scope(&self, ref_path: &str) -> anyhow::Result<Vec<String>> {
            Ok(vec![ref_path.to_owned()])
        }
        async fn create(&self, ref_path: &str, value: &str) -> anyhow::Result<()> {
            self.items
                .lock()
                .unwrap()
                .insert(ref_path.to_owned(), value.to_owned());
            Ok(())
        }
    }

    fn ctx() -> contract::ToolCtx {
        contract::ToolCtx::new(Arc::new(contract::config::Config::isolated()))
    }

    fn args(backend: &str, yes: bool) -> SecretMigrateArgs {
        SecretMigrateArgs {
            backend: backend.to_owned(),
            ref_prefix: "op://orca/".to_owned(),
            names: vec!["lidarr.main.api_key".to_owned()],
            yes,
        }
    }

    fn seed() {
        db::pool::Db::process()
            .tx(|c| {
                secrets::upsert(c, "lidarr.main.api_key", "inline", "", None)?;
                secrets::write_inline_value_as_admin(c, "lidarr.main.api_key", "k-123")
            })
            .unwrap();
    }

    fn record() -> secrets::SecretRecord {
        db::pool::Db::process()
            .read(|c| secrets::get(c, "lidarr.main.api_key"))
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn migrate_asks_first_then_moves_verifies_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        db::with_db_path(dir.path().join("orca.db"), async {
            contract::secrets_backend::register_provider(Arc::new(Vault {
                name: "migrate-test-vault",
                items: Mutex::default(),
                tamper: false,
            }))
            .unwrap();
            seed();
            let plan = secret_migrate_create(args("migrate-test-vault", false), &ctx())
                .await
                .unwrap();
            assert!(!plan.applied);
            assert_eq!(plan.steps[0].outcome, MigrationOutcome::Planned);
            assert_eq!(plan.steps[0].ref_path, "op://orca/lidarr.main/api_key");
            assert_eq!(record().backend, "inline");

            let done = secret_migrate_create(args("migrate-test-vault", true), &ctx())
                .await
                .unwrap();
            assert_eq!(done.steps[0].outcome, MigrationOutcome::Migrated);
            let row = record();
            assert_eq!(row.backend, "migrate-test-vault");
            assert_eq!(row.ref_path, "op://orca/lidarr.main/api_key");
            assert!(!serde_json::to_string(&done).unwrap().contains("k-123"));
            let (_, value) = crate::secrets::get_secret("lidarr.main.api_key")
                .await
                .unwrap();
            assert_eq!(value.expose_secret(), "k-123");

            let undo = SecretMigrateRestoreArgs {
                names: vec!["lidarr.main.api_key".to_owned()],
                yes: true,
            };
            let undone = secret_migrate_delete(undo, &ctx()).await.unwrap();
            assert_eq!(undone.steps[0].outcome, MigrationOutcome::Restored);
            assert_eq!(record().backend, "inline");
            let (_, value) = crate::secrets::get_secret("lidarr.main.api_key")
                .await
                .unwrap();
            assert_eq!(value.expose_secret(), "k-123");
            assert!(contract::secrets_backend::deregister_provider(
                "migrate-test-vault"
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn a_read_back_mismatch_leaves_the_secret_inline() {
        let dir = tempfile::tempdir().unwrap();
        db::with_db_path(dir.path().join("orca.db"), async {
            contract::secrets_backend::register_provider(Arc::new(Vault {
                name: "migrate-tamper-vault",
                items: Mutex::default(),
                tamper: true,
            }))
            .unwrap();
            seed();
            let done = secret_migrate_create(args("migrate-tamper-vault", true), &ctx())
                .await
                .unwrap();
            let MigrationOutcome::Failed { reason } = &done.steps[0].outcome else {
                panic!("a mismatched read-back must fail");
            };
            assert!(reason.contains("different value"), "{reason}");
            assert!(!reason.contains("k-123"), "{reason}");
            assert_eq!(record().backend, "inline");
            assert!(contract::secrets_backend::deregister_provider(
                "migrate-tamper-vault"
            ));
        })
        .await;
    }

    #[test]
    fn the_restore_window_closes_after_seven_days() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            let conn = db::open_default().unwrap();
            secrets::upsert(&conn, "p.main.key", "inline", "", None).unwrap();
            secrets::retain_migrated_value(&conn, "p.main.key", "v", 100).unwrap();
            let later = 100 + secrets::MIGRATION_RESTORE_WINDOW_SECS;
            assert!(
                secrets::expire_migrated_values(&conn, later - 1)
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                secrets::expire_migrated_values(&conn, later).unwrap(),
                vec!["p.main.key".to_owned()]
            );
            assert!(secrets::restore_migrated_value(&conn, "p.main.key", later).is_err());
        });
    }
}

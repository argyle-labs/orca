//! Generic backup/restore subsystem — TWO orthogonal axes:
//!
//! * **KIND (WHAT to back up)** — the [`provider`] registry (host, service, …).
//!   A [`BackupProvider`] owns what a kind captures and how to put it back.
//! * **TARGET (WHERE it's stored)** — the [`target`] registry. Core owns exactly
//!   the built-in [`local`] file-path target; every other target kind (nfs, smb,
//!   s3, pbs, git) is plugin-exposed. A [`BackupTargetProvider`] resolves a
//!   target to a filesystem-rooted [`store::BackupStore`].
//!
//! The [`store`] is location-agnostic and owns dating/listing/selection/retention
//! beneath whatever root a target hands it; the [`tools`] surface is the single
//! `backup.*` domain (parameterized by `--kind`) that drives both axes. See the
//! module docs on each for the full contract.

pub mod collision;
pub mod host;
pub mod local;
pub mod provider;
pub mod proxy;
pub mod service_kind;
pub mod store;
pub mod target;
pub mod tools;

pub use local::LocalTarget;

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

static REPLICA_ONLY_WARNED: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// This host's own `(noun, name)` config row. Per-host backup settings never
/// apply another host's replica. When only a replica exists, warn once per row:
/// a host that used to inherit it now runs on defaults.
pub(crate) fn owned_config_row(
    noun: &str,
    name: &str,
) -> anyhow::Result<Option<db::config_store::ConfigRow>> {
    db::pool::with_pooled_or_open(|conn| {
        let own = db::config_store::get_local(conn, noun, name)?;
        if own.is_none()
            && let Some(replica) = db::config_store::get(conn, noun, name)?
        {
            let key = format!("{noun}/{name}");
            let first = REPLICA_ONLY_WARNED
                .lock()
                .map(|mut seen| seen.insert(key.clone()))
                .unwrap_or(true);
            if first {
                tracing::warn!(
                    "[backup] this host owns no {key} row; ignoring the replica from {} \
                     and using defaults. Set {key} on this host to configure it.",
                    replica.host_owner
                );
            }
        }
        Ok(own)
    })
}
pub use provider::{BackupOutcome, BackupProvider, register_provider};
pub use store::{BackupSlot, BackupStore};
pub use target::{BackupTargetProvider, register_target};
pub use tools::register_builtin_providers;

#[cfg(test)]
pub(crate) mod test_db {
    /// Run `f` against a private, migrated db scoped to this thread.
    pub(crate) fn with_db(f: impl FnOnce()) {
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_thread_db_path(&dir.path().join("backup.db"), || {
            let conn = db::open_default().expect("open temp db");
            db::schema_fragments::apply_fragments(&conn).expect("apply fragments");
            drop(conn);
            f();
        });
    }

    /// Seed `(noun, name)` as another host's replicated row.
    pub(crate) fn seed_replica(noun: &str, name: &str, json: &str) {
        db::pool::with_pooled_or_open(|conn| {
            db::config_store::upsert_mesh_row(
                conn,
                "other-host",
                noun,
                name,
                json,
                "2026-01-01T00:00:00Z",
                "other-host",
                true,
                "",
            )
        })
        .expect("seed replica");
    }

    /// Set `(noun, name)` as a row this host owns.
    pub(crate) fn set_own(noun: &str, name: &str, json: &str) {
        db::pool::with_pooled_or_open(|conn| {
            db::config_store::set(conn, "h", "h", noun, name, json, "h")
        })
        .expect("set own row");
    }
}

#[cfg(test)]
mod tests {
    use super::test_db::{seed_replica, set_own, with_db};

    #[test]
    fn owned_config_row_ignores_a_replica_and_reads_its_own() {
        with_db(|| {
            seed_replica("backup", "owned-row-test", "{}");
            assert!(
                super::owned_config_row("backup", "owned-row-test")
                    .unwrap()
                    .is_none()
            );
            set_own("backup", "owned-row-test", r#"{"x":1}"#);
            let own = super::owned_config_row("backup", "owned-row-test")
                .unwrap()
                .expect("own row");
            assert_eq!(own.json, r#"{"x":1}"#);
        });
    }
}

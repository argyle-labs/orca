//! One-time startup routines: TOML → DB migrations, API key loading, runtime auto-registration.
//!
//! Call `init(config)` once at binary startup (after `load_config()`) to run all migrations
//! and auto-register any detected runtimes. The CLI builds its config through `load_config()`;
//! the daemon loads it once through `shared_config()` so every surface sees the same key.

use std::sync::{Arc, OnceLock};

use contract::config::Config;

use crate::{open, to_json_arr, to_json_obj};

/// Run all one-time startup tasks: TOML migrations.
pub fn init(config: &Config) {
    let toml_path = config.orca_toml_path();
    if toml_path.exists() {
        migrate_toml_servers_to_db(&toml_path, &config.db_path);
        migrate_toml_schema_databases_to_db(&toml_path, &config.db_path);
    }
}

/// `Config::load()` plus the Anthropic API key from the encrypted DB when
/// the environment doesn't set one.
pub fn load_config() -> anyhow::Result<Config> {
    Ok(with_stored_api_key(Config::load()?))
}

/// The daemon's config, loaded by the first call and shared by every later
/// one. A failed load is not cached, so the next caller retries.
pub fn shared_config() -> anyhow::Result<Arc<Config>> {
    static SHARED: OnceLock<Arc<Config>> = OnceLock::new();
    if let Some(config) = SHARED.get() {
        return Ok(config.clone());
    }
    let loaded = Arc::new(load_config()?);
    Ok(SHARED.get_or_init(|| loaded).clone())
}

fn with_stored_api_key(mut config: Config) -> Config {
    if config.anthropic_api_key.is_none() {
        config.anthropic_api_key = stored_api_key();
    }
    config
}

/// Never creates the database: a missing file means nothing is stored. The
/// connection closes before returning, so it cannot block the daemon's later
/// journal-mode conversion.
fn stored_api_key() -> Option<String> {
    let exists = crate::default_db_path().is_ok_and(|path| path.exists());
    if !exists {
        return None;
    }
    match crate::open_default()
        .and_then(|conn| crate::settings::secret_get(&conn, "anthropic_api_key"))
    {
        Ok(key) => key,
        Err(e) => {
            tracing::debug!("stored anthropic api key unreadable: {e:#}");
            None
        }
    }
}

fn migrate_toml_servers_to_db(toml_path: &std::path::Path, db_path: &std::path::Path) {
    #[derive(serde::Deserialize, Default)]
    struct LegacyToml {
        #[serde(default)]
        mcp: LegacyMcp,
    }
    #[derive(serde::Deserialize, Default)]
    struct LegacyMcp {
        #[serde(default)]
        servers: Vec<LegacyServer>,
    }
    #[derive(serde::Deserialize)]
    struct LegacyServer {
        name: String,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: std::collections::HashMap<String, String>,
    }

    let Ok(raw) = std::fs::read_to_string(toml_path) else {
        return;
    };
    let Ok(parsed) = toml::from_str::<LegacyToml>(&raw) else {
        return;
    };
    if parsed.mcp.servers.is_empty() {
        return;
    }

    let Ok(conn) = open(db_path) else { return };
    for s in &parsed.mcp.servers {
        let args_json = to_json_arr(&s.args);
        let env_json = to_json_obj(&s.env);
        conn.execute(
            "INSERT OR IGNORE INTO mcp_servers (name, command, args, env, enabled)
             VALUES (?1, ?2, ?3, ?4, 1)",
            rusqlite::params![s.name, s.command, args_json, env_json],
        )
        .ok();
    }
    tracing::info!(
        "migrated {} mcp server(s) from orca.toml to orca.db",
        parsed.mcp.servers.len()
    );
}

fn migrate_toml_schema_databases_to_db(toml_path: &std::path::Path, db_path: &std::path::Path) {
    #[derive(serde::Deserialize, Default)]
    struct LegacyToml {
        schema: Option<LegacySchema>,
    }
    #[derive(serde::Deserialize, Default)]
    struct LegacySchema {
        #[serde(default)]
        databases: Vec<LegacySchemaDb>,
    }
    #[derive(serde::Deserialize)]
    struct LegacySchemaDb {
        name: String,
        #[serde(default)]
        host: String,
        #[serde(default)]
        port: u16,
        #[serde(default)]
        user: String,
        #[serde(default)]
        password: String,
        #[serde(default)]
        database: String,
        container: Option<String>,
        #[serde(alias = "domainsFile")]
        domains_file: Option<String>,
    }

    let Ok(raw) = std::fs::read_to_string(toml_path) else {
        return;
    };
    let Ok(parsed) = toml::from_str::<LegacyToml>(&raw) else {
        return;
    };
    let dbs = parsed.schema.map(|s| s.databases).unwrap_or_default();
    if dbs.is_empty() {
        return;
    }

    let Ok(conn) = open(db_path) else { return };
    for d in &dbs {
        let host: Option<&str> = if d.host.is_empty() {
            None
        } else {
            Some(&d.host)
        };
        let port: Option<i64> = if d.port == 0 {
            None
        } else {
            Some(d.port as i64)
        };
        conn.execute(
            "INSERT OR IGNORE INTO schema_databases
                (name, host, port, user, password, database, container, domains_file, enabled)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)",
            rusqlite::params![
                d.name,
                host,
                port,
                d.user,
                d.password,
                d.database,
                d.container,
                d.domains_file,
            ],
        )
        .ok();
    }
    tracing::info!(
        "migrated {} schema database(s) from orca.toml to orca.db",
        dbs.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_key(key: Option<&str>) -> Config {
        let mut config = Config::load().expect("config load");
        config.anthropic_api_key = key.map(str::to_string);
        config
    }

    /// The thread override outranks ORCA_DB_PATH, but `Config::load` still
    /// reads env, so these tests serialize with the env-mutating one.
    fn with_db_path_locked<R>(db_path: &std::path::Path, f: impl FnOnce() -> R) -> R {
        let _lock = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::with_thread_db_path(db_path, f)
    }

    fn store_key(db_path: &std::path::Path, key: &str) {
        let conn = crate::open_unencrypted(db_path).expect("open db");
        crate::settings::secret_set(&conn, "anthropic_api_key", key).expect("store key");
    }

    #[test]
    fn stored_key_fills_missing_env_key() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        store_key(&db_path, "sk-stored");
        let config = with_db_path_locked(&db_path, || with_stored_api_key(config_with_key(None)));
        assert_eq!(config.anthropic_api_key.as_deref(), Some("sk-stored"));
    }

    #[test]
    fn env_key_wins_over_stored_key() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        store_key(&db_path, "sk-stored");
        let config = with_db_path_locked(&db_path, || {
            with_stored_api_key(config_with_key(Some("sk-env")))
        });
        assert_eq!(config.anthropic_api_key.as_deref(), Some("sk-env"));
    }

    #[test]
    fn no_stored_key_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        crate::open_unencrypted(&db_path).expect("create db");
        let config = with_db_path_locked(&db_path, || with_stored_api_key(config_with_key(None)));
        assert_eq!(config.anthropic_api_key, None);
    }

    #[test]
    fn missing_db_is_none_and_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        let config = with_db_path_locked(&db_path, || with_stored_api_key(config_with_key(None)));
        assert_eq!(config.anthropic_api_key, None);
        assert!(!db_path.exists());
    }

    #[test]
    fn orca_db_path_env_reads_unencrypted_db() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        store_key(&db_path, "sk-env-path");
        let _lock = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct RestoreDbPath(Option<std::ffi::OsString>);
        impl Drop for RestoreDbPath {
            fn drop(&mut self) {
                // SAFETY: TEST_ENV_LOCK is held for the guard's whole life.
                unsafe {
                    match self.0.take() {
                        Some(v) => std::env::set_var("ORCA_DB_PATH", v),
                        None => std::env::remove_var("ORCA_DB_PATH"),
                    }
                }
            }
        }
        let _restore = RestoreDbPath(std::env::var_os("ORCA_DB_PATH"));
        // SAFETY: TEST_ENV_LOCK serializes every env-mutating test in this crate.
        unsafe { std::env::set_var("ORCA_DB_PATH", &db_path) };
        let config = with_stored_api_key(config_with_key(None));
        assert_eq!(config.anthropic_api_key.as_deref(), Some("sk-env-path"));
    }
}

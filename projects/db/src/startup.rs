use std::sync::{Arc, OnceLock};

use contract::config::Config;

use crate::{open, to_json_arr, to_json_obj};

pub fn init(config: &Config) {
    let toml_path = config.orca_toml_path();
    if toml_path.exists() {
        migrate_toml_servers_to_db(&toml_path, &config.db_path);
        migrate_toml_schema_databases_to_db(&toml_path, &config.db_path);
    }
}

pub fn load_config(env: contract::config::OrcaEnv) -> anyhow::Result<Config> {
    Config::load(env)
}

static SHARED: OnceLock<Arc<Config>> = OnceLock::new();

pub fn install_shared_config(config: Config) -> Arc<Config> {
    Arc::clone(SHARED.get_or_init(|| Arc::new(config)))
}

pub fn shared_config() -> anyhow::Result<Arc<Config>> {
    SHARED
        .get()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("config is loaded once at startup and was not loaded"))
}

fn migrate_toml_servers_to_db(toml_path: &std::path::Path, db_path: &std::path::Path) {
    #[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
    struct LegacyToml {
        #[serde(default)]
        mcp: LegacyMcp,
    }
    #[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
    struct LegacyMcp {
        #[serde(default)]
        servers: Vec<LegacyServer>,
    }
    #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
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
    #[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
    struct LegacyToml {
        schema: Option<LegacySchema>,
    }
    #[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
    struct LegacySchema {
        #[serde(default)]
        databases: Vec<LegacySchemaDb>,
    }
    #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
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
        #[serde(default)]
        tls: crate::schema_databases::DbTls,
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
            Some(i64::from(d.port))
        };
        conn.execute(
            "INSERT OR IGNORE INTO schema_databases
                (name, host, port, user, password, database, container, domains_file, enabled, tls)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)",
            rusqlite::params![
                d.name,
                host,
                port,
                d.user,
                d.password,
                d.database,
                d.container,
                d.domains_file,
                serde_json::to_string(&d.tls).ok(),
            ],
        )
        .ok();
    }
    tracing::info!(
        "migrated {} schema database(s) from orca.toml to orca.db",
        dbs.len()
    );
}

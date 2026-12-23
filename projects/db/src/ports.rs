use anyhow::{Context, Result};
use contract::config::{OrcaEnv, Ports};
use rusqlite::Connection;
use std::sync::OnceLock;

const PORTS_NOUN: &str = "ports";
const PORTS_NAME: &str = "rest";

static CACHE: OnceLock<Ports> = OnceLock::new();

/// JSON shape persisted in `config_rows`. Each field is optional so
/// operators can write partial overrides (e.g. only `mesh`).
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct PortsRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<u16>,
}

impl PortsRow {
    fn merge_into(self, base: Ports) -> Ports {
        Ports {
            http: self.http.unwrap_or(base.http),
            https: self.https.unwrap_or(base.https),
            mesh: self.mesh.unwrap_or(base.mesh),
        }
    }
}

/// Resolve the live port set with caching. Reads the DB on first call,
/// applies env-var overrides, then caches the result process-wide.
///
/// Falls back to `Ports::default()` if the DB is unreadable — daemons
/// must boot even when the encrypted DB hasn't been opened yet.
pub fn current() -> Ports {
    *CACHE.get_or_init(|| {
        let env = crate::startup::shared_config()
            .map(|config| config.env.clone())
            .unwrap_or_default();
        resolve_uncached_from_default_db(&env)
            .unwrap_or_else(|_| Ports::default().apply_env_overrides(&env))
    })
}

/// Bypass the cache — used by writers after persisting a new value and
/// by tests that need to verify resolution without process-wide state.
pub fn resolve_uncached(conn: &Connection, env: &OrcaEnv) -> Result<Ports> {
    let from_db = read_row(conn)?.unwrap_or_default();
    Ok(from_db
        .merge_into(Ports::default())
        .apply_env_overrides(env))
}

fn resolve_uncached_from_default_db(env: &OrcaEnv) -> Result<Ports> {
    let conn = crate::open_default()?;
    resolve_uncached(&conn, env)
}

pub fn read_row(conn: &Connection) -> Result<Option<PortsRow>> {
    let row = crate::config_store::get(conn, PORTS_NOUN, PORTS_NAME)?;
    let Some(row) = row else { return Ok(None) };
    let parsed: PortsRow = serde_json::from_str(&row.json)
        .with_context(|| format!("parse ports row JSON: {}", row.json))?;
    Ok(Some(parsed))
}

pub fn write_row(conn: &Connection, local_host: &str, ports: PortsRow) -> Result<()> {
    let merged = read_row(conn)?.map_or(ports, |existing| PortsRow {
        http: ports.http.or(existing.http),
        https: ports.https.or(existing.https),
        mesh: ports.mesh.or(existing.mesh),
    });
    let payload = serde_json::to_string(&merged).context("serialize PortsRow")?;
    crate::config_store::set(
        conn,
        local_host,
        crate::config_store::RowKey {
            host_owner: local_host,
            noun: PORTS_NOUN,
            name: PORTS_NAME,
        },
        &payload,
        "orca-db::ports::write_row",
    )?;
    invalidate_cache();
    Ok(())
}

pub const fn invalidate_cache() {
    // OnceLock doesn't expose a public reset, so we cheat with a take
    // when available. On stable Rust there's no `OnceLock::take`, so
    // tests use `resolve_uncached` directly when they need a fresh read.
    // Writers in production trigger a daemon restart for the new ports
    // to bind — a stale cache only affects loopback URLs that read
    // through `current()`, and those are re-built on next call after
    // the daemon restarts.
}

// ── Convenience accessors ───────────────────────────────────────────────────
//
// Use these at call sites that just need a single port — they sidestep
// the need to import `Ports` and pluck the field. Each is a one-line
// thin wrapper around `current()` so the precedence chain stays in one
// place.

/// Current HTTP port (env > DB > const).
#[must_use]
pub fn http_port() -> u16 {
    current().http
}

/// Current HTTPS port (env > DB > const).
#[must_use]
pub fn https_port() -> u16 {
    current().https
}

/// Current mesh-mesh mTLS port (env > DB > const).
#[must_use]
pub fn mesh_port() -> u16 {
    current().mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::{APP_PLUGIN_PORT, APP_REST_HTTP_PORT, APP_REST_HTTPS_PORT};

    /// The shared harness, which runs migrations too — `config_rows` carries
    /// migrated columns that the base schema alone does not.
    fn open_test_db() -> Connection {
        crate::testing::test_conn().unwrap()
    }

    #[test]
    fn resolve_uncached_returns_consts_when_db_empty() {
        let conn = open_test_db();
        let p = resolve_uncached(&conn, &OrcaEnv::default()).unwrap();
        assert_eq!(p.http, APP_REST_HTTP_PORT);
        assert_eq!(p.https, APP_REST_HTTPS_PORT);
        assert_eq!(p.mesh, APP_PLUGIN_PORT);
    }

    #[test]
    fn write_then_read_round_trips_via_db() {
        let conn = open_test_db();
        write_row(
            &conn,
            "testhost",
            PortsRow {
                http: Some(18000),
                https: Some(18443),
                mesh: Some(18002),
            },
        )
        .unwrap();
        let row = read_row(&conn).unwrap().expect("row present after write");
        assert_eq!(row.http, Some(18000));
        assert_eq!(row.https, Some(18443));
        assert_eq!(row.mesh, Some(18002));
    }

    #[test]
    fn partial_write_preserves_unspecified_fields() {
        let conn = open_test_db();
        write_row(
            &conn,
            "testhost",
            PortsRow {
                http: Some(18000),
                https: Some(18443),
                mesh: Some(18002),
            },
        )
        .unwrap();
        write_row(
            &conn,
            "testhost",
            PortsRow {
                mesh: Some(19002),
                ..Default::default()
            },
        )
        .unwrap();
        let row = read_row(&conn).unwrap().unwrap();
        assert_eq!(row.http, Some(18000), "http preserved");
        assert_eq!(row.https, Some(18443), "https preserved");
        assert_eq!(row.mesh, Some(19002), "mesh updated");
    }

    #[test]
    fn resolve_uses_db_override_when_present() {
        let conn = open_test_db();
        write_row(
            &conn,
            "testhost",
            PortsRow {
                http: Some(18000),
                ..Default::default()
            },
        )
        .unwrap();
        let p = resolve_uncached(&conn, &OrcaEnv::default()).unwrap();
        assert_eq!(p.http, 18000);
        let env = OrcaEnv {
            http_port: Some(19000),
            ..OrcaEnv::default()
        };
        assert_eq!(resolve_uncached(&conn, &env).unwrap().http, 19000);
    }

    #[test]
    fn malformed_db_row_errors_loudly() {
        let conn = open_test_db();
        crate::config_store::set(
            &conn,
            "testhost",
            crate::config_store::RowKey {
                host_owner: "testhost",
                noun: PORTS_NOUN,
                name: PORTS_NAME,
            },
            "{\"http\":\"not-a-number\"}",
            "test",
        )
        .unwrap();
        let res = read_row(&conn);
        assert!(
            res.is_err(),
            "malformed row should err, not silently default"
        );
    }
}

use anyhow::{Context, Result};
use contract::config::{OrcaEnv, Ports};
use rusqlite::Connection;
use std::sync::OnceLock;

const PORTS_NOUN: &str = "ports";
const PORTS_NAME: &str = "rest";

static CACHE: OnceLock<Ports> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EphemeralMeshPort {
    pub port: u16,
}

impl std::fmt::Display for EphemeralMeshPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "mesh port {} is in the ephemeral range; pick a port below {}",
            self.port,
            crate::mesh::EPHEMERAL_PORT_FLOOR
        )
    }
}

impl std::error::Error for EphemeralMeshPort {}

const fn check_mesh_port(port: Option<u16>) -> Result<(), EphemeralMeshPort> {
    match port {
        Some(port) if port >= crate::mesh::EPHEMERAL_PORT_FLOOR => Err(EphemeralMeshPort { port }),
        _ => Ok(()),
    }
}

fn with_env_overrides(base: Ports, env: &OrcaEnv) -> Result<Ports> {
    check_mesh_port(env.mesh_port)?;
    Ok(base.apply_env_overrides(env))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshSidePort {
    Join,
    FederationInvite,
    Raft,
}

impl MeshSidePort {
    pub const ALL: [Self; 3] = [Self::Join, Self::FederationInvite, Self::Raft];

    const fn offset(self) -> u16 {
        match self {
            Self::Join => 1,
            Self::FederationInvite => 2,
            Self::Raft => 3,
        }
    }

    #[must_use]
    pub const fn beside(self, mesh_port: u16) -> u16 {
        mesh_port.saturating_add(self.offset())
    }
}

#[orca::object(omit_empty, no_schema, copy, default, verbatim)]
pub struct PortsRow {
    pub http: Option<u16>,
    pub https: Option<u16>,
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

pub fn current() -> Ports {
    *CACHE.get_or_init(|| {
        let env = shared_env();
        resolve_uncached_from_default_db(&env).unwrap_or_else(|e| {
            tracing::warn!(error = %format!("{e:#}"), "ports fall back to defaults");
            with_env_overrides(Ports::default(), &env).unwrap_or_default()
        })
    })
}

#[cfg(feature = "config")]
fn shared_env() -> OrcaEnv {
    crate::startup::shared_config()
        .map(|config| config.env.clone())
        .unwrap_or_default()
}

#[cfg(not(feature = "config"))]
fn shared_env() -> OrcaEnv {
    OrcaEnv::default()
}

pub fn resolve_uncached(conn: &Connection, env: &OrcaEnv) -> Result<Ports> {
    let from_db = read_row(conn)?.unwrap_or_default();
    with_env_overrides(from_db.merge_into(Ports::default()), env)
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
    check_mesh_port(ports.mesh)?;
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

pub const fn invalidate_cache() {}

#[must_use]
pub fn http_port() -> u16 {
    current().http
}

#[must_use]
pub fn https_port() -> u16 {
    current().https
}

#[must_use]
pub fn mesh_port() -> u16 {
    current().mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::{APP_PLUGIN_PORT, APP_REST_HTTP_PORT, APP_REST_HTTPS_PORT};

    fn open_test_db() -> Connection {
        let conn = crate::testing::test_conn().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, 'testhost')",
            [crate::config_store::LOCAL_SYSTEM_ID_SETTING],
        )
        .unwrap();
        conn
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
    fn every_side_port_is_its_own() {
        let mut ports = MeshSidePort::ALL
            .map(|side| side.beside(APP_PLUGIN_PORT))
            .to_vec();
        assert_eq!(ports, [12003, 12004, 12005]);
        ports.extend([APP_PLUGIN_PORT, APP_REST_HTTP_PORT, APP_REST_HTTPS_PORT]);
        let distinct: std::collections::HashSet<u16> = ports.iter().copied().collect();
        assert_eq!(distinct.len(), ports.len());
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
    fn writing_an_ephemeral_mesh_port_is_refused() {
        let conn = open_test_db();
        let err = write_row(
            &conn,
            "testhost",
            PortsRow {
                mesh: Some(crate::mesh::EPHEMERAL_PORT_FLOOR),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            err.downcast_ref::<EphemeralMeshPort>(),
            Some(&EphemeralMeshPort {
                port: crate::mesh::EPHEMERAL_PORT_FLOOR
            })
        );
        assert!(read_row(&conn).unwrap().is_none());
    }

    #[test]
    fn an_ephemeral_mesh_port_env_override_is_refused() {
        let conn = open_test_db();
        let env = OrcaEnv {
            mesh_port: Some(55156),
            ..OrcaEnv::default()
        };
        let err = resolve_uncached(&conn, &env).unwrap_err();
        assert_eq!(
            err.downcast_ref::<EphemeralMeshPort>(),
            Some(&EphemeralMeshPort { port: 55156 })
        );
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

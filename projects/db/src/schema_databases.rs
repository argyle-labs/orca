//! Schema database registry — MySQL/Postgres connections used by schema-introspection tools.

use anyhow::Result;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DbTls {
    #[default]
    Verify,
    CaPem {
        ca: DbTlsCa,
    },
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbTlsCa {
    File(CaPemFile),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct CaPemFile(String);

impl CaPemFile {
    pub fn parse(path: impl Into<String>) -> Result<Self> {
        let path = path.into();
        anyhow::ensure!(
            !path.contains('\0') && (path.starts_with('/') || path.starts_with("~/")),
            "CA file {path:?} must be an absolute path or start with ~/"
        );
        Ok(Self(path))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for CaPemFile {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Self::parse(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

impl DbTls {
    #[must_use]
    pub const fn is_disabled(&self) -> bool {
        matches!(self, Self::Disabled)
    }
}

impl std::str::FromStr for DbTls {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "verify" => Ok(Self::Verify),
            "disabled" => Ok(Self::Disabled),
            _ => match s.split_once(':') {
                Some(("file", path)) => Ok(Self::CaPem {
                    ca: DbTlsCa::File(CaPemFile::parse(path)?),
                }),
                _ => anyhow::bail!("TLS mode must be verify, disabled or file:<ca.pem path>"),
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct SchemaDbRow {
    pub name: String,
    pub driver: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: String,
    pub password: String,
    pub database: String,
    pub container: Option<String>,
    pub domains_file: Option<String>,
    pub enabled: bool,
    pub tls: DbTls,
}

fn tls_from_column(json: Option<String>) -> rusqlite::Result<DbTls> {
    json.map_or_else(
        || Ok(DbTls::default()),
        |j| {
            serde_json::from_str(&j).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })
        },
    )
}

pub fn list(conn: &Connection) -> Result<Vec<SchemaDbRow>> {
    let mut stmt = conn.prepare(
        "SELECT name, host, port, user, password, database, container, domains_file, enabled,
                COALESCE(driver, 'mysql'), tls
         FROM schema_databases WHERE enabled = 1 ORDER BY name",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(SchemaDbRow {
            name: row.get(0)?,
            host: row.get(1)?,
            port: row
                .get::<_, Option<i64>>(2)?
                .and_then(|p| u16::try_from(p).ok()),
            user: row.get(3)?,
            password: row.get(4)?,
            database: row.get(5)?,
            container: row.get(6)?,
            domains_file: row.get(7)?,
            enabled: row.get(8)?,
            driver: row.get(9)?,
            tls: tls_from_column(row.get(10)?)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn upsert(conn: &Connection, db: &SchemaDbRow) -> Result<()> {
    conn.execute(
        "INSERT INTO schema_databases (name, host, port, user, password, database, container, domains_file, enabled, driver, tls)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(name) DO UPDATE SET
             host         = excluded.host,
             port         = excluded.port,
             user         = excluded.user,
             password     = excluded.password,
             database     = excluded.database,
             container    = excluded.container,
             domains_file = excluded.domains_file,
             enabled      = excluded.enabled,
             driver       = excluded.driver,
             tls          = excluded.tls",
        rusqlite::params![
            db.name,
            db.host,
            db.port.map(i64::from),
            db.user,
            db.password,
            db.database,
            db.container,
            db.domains_file,
            db.enabled,
            db.driver,
            serde_json::to_string(&db.tls)?,
        ],
    )?;
    Ok(())
}

pub fn remove(conn: &Connection, name: &str) -> Result<bool> {
    let n = conn.execute(
        "DELETE FROM schema_databases WHERE name = ?1",
        rusqlite::params![name],
    )?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn crud() {
        let conn = test_conn().unwrap();
        assert!(list(&conn).unwrap().is_empty());

        let db = SchemaDbRow {
            name: "mydb".into(),
            driver: "postgres".into(),
            host: Some("localhost".into()),
            port: Some(5432),
            user: "admin".into(),
            password: "secret".into(),
            database: "app".into(),
            container: None,
            domains_file: None,
            enabled: true,
            tls: DbTls::CaPem {
                ca: DbTlsCa::File(CaPemFile::parse("/etc/ssl/db-ca.pem").unwrap()),
            },
        };
        upsert(&conn, &db).unwrap();

        let rows = list(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "mydb");
        assert_eq!(rows[0].port, Some(5432));
        assert_eq!(rows[0].driver, "postgres");
        assert_eq!(rows[0].tls, db.tls);

        assert!(remove(&conn, "mydb").unwrap());
        assert!(list(&conn).unwrap().is_empty());
    }

    #[test]
    fn a_row_without_a_tls_column_value_verifies() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT INTO schema_databases (name, user, password, database) VALUES ('old', 'u', 'p', 'd')",
            [],
        )
        .unwrap();
        assert_eq!(list(&conn).unwrap()[0].tls, DbTls::Verify);
    }

    #[test]
    fn tls_modes_parse_from_the_cli_and_the_wire() {
        assert_eq!("verify".parse::<DbTls>().unwrap(), DbTls::Verify);
        assert!("disabled".parse::<DbTls>().unwrap().is_disabled());
        for bad in ["", "insecure", "file:relative.pem", "file:", "secret:db.ca"] {
            assert!(bad.parse::<DbTls>().is_err(), "{bad}");
        }
        let wire: DbTls =
            serde_json::from_str(r#"{"mode":"ca_pem","ca":{"file":"~/ca.pem"}}"#).unwrap();
        assert_eq!(
            wire,
            DbTls::CaPem {
                ca: DbTlsCa::File(CaPemFile::parse("~/ca.pem").unwrap())
            }
        );
        assert!(
            serde_json::from_str::<DbTls>(r#"{"mode":"ca_pem","ca":{"file":"x.pem"}}"#).is_err()
        );
        assert!(serde_json::from_str::<DbTls>(r#"{"mode":"accept_invalid"}"#).is_err());
    }
}

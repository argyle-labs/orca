use std::collections::HashMap;

use anyhow::Result;
use contract::OrcaError;
use plugin_abi::{StoreOp, StoreReply};
use rusqlite::{Connection, OptionalExtension, params};
use utils::json::JsonSchemaDoc;
use utils::time::Timestamp;

use crate::pool::Db;

pub const MAX_KEY_BYTES: usize = 256;
pub const MAX_STORE_BYTES: usize = 1 << 20;

const SETTINGS_SQL: &str = "CREATE TABLE IF NOT EXISTS plugin_settings (
    plugin_id  TEXT PRIMARY KEY,
    schema     TEXT NOT NULL,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
)";

inventory::submit! {
    orca::SchemaFragment { name: "plugin_settings", sql: SETTINGS_SQL }
}

#[derive(Debug, Clone)]
pub struct PluginSettings {
    pub schema: JsonSchemaDoc,
    pub value: JsonSchemaDoc,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, Copy)]
pub struct PluginStore<'a> {
    plugin: &'a str,
}

impl<'a> PluginStore<'a> {
    pub fn of(plugin: &'a str) -> Result<Self> {
        crate::plugin_tables::validate_principal(plugin)?;
        Ok(Self { plugin })
    }

    pub fn get(self, key: &str) -> Result<Option<String>> {
        Db::process().read(|c| {
            Ok(c.query_row(
                "SELECT value FROM plugin_data WHERE plugin_id = ?1 AND key = ?2",
                params![self.plugin, key],
                |r| r.get(0),
            )
            .optional()?)
        })
    }

    pub fn set(self, key: &str, value: &str) -> Result<()> {
        if key.is_empty() || key.len() > MAX_KEY_BYTES {
            return Err(OrcaError::invalid_field(
                "key",
                format!("must be 1..={MAX_KEY_BYTES} bytes"),
            ));
        }
        parse_json("value", value)?;
        Db::process().tx(|tx| {
            let others: i64 = tx.query_row(
                "SELECT COALESCE(SUM(length(CAST(key AS BLOB)) + length(CAST(value AS BLOB))), 0)
                 FROM plugin_data WHERE plugin_id = ?1 AND key <> ?2",
                params![self.plugin, key],
                |r| r.get(0),
            )?;
            let total = usize::try_from(others)? + key.len() + value.len();
            if total > MAX_STORE_BYTES {
                return Err(OrcaError::invalid_field(
                    "value",
                    format!(
                        "plugin `{}` store would hold {total} bytes; the limit is {MAX_STORE_BYTES}",
                        self.plugin
                    ),
                ));
            }
            tx.execute(
                "INSERT INTO plugin_data (plugin_id, key, value, updated_at)
                 VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
                 ON CONFLICT(plugin_id, key) DO UPDATE SET
                     value      = excluded.value,
                     updated_at = excluded.updated_at",
                params![self.plugin, key, value],
            )?;
            Ok(())
        })
    }

    pub fn delete(self, key: &str) -> Result<bool> {
        Db::process().write(|c| {
            Ok(c.execute(
                "DELETE FROM plugin_data WHERE plugin_id = ?1 AND key = ?2",
                params![self.plugin, key],
            )? > 0)
        })
    }

    pub fn keys(self) -> Result<Vec<String>> {
        Db::process().read(|c| {
            let mut stmt =
                c.prepare("SELECT key FROM plugin_data WHERE plugin_id = ?1 ORDER BY key")?;
            let keys = stmt
                .query_map([self.plugin], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(keys)
        })
    }

    pub fn declare_settings(self, schema: &str, defaults: &str) -> Result<()> {
        if schema.len() + defaults.len() > MAX_STORE_BYTES {
            return Err(OrcaError::invalid_field(
                "schema",
                format!("settings schema exceeds {MAX_STORE_BYTES} bytes"),
            ));
        }
        let schema_doc = parse_json("schema", schema)?;
        let defaults_doc = parse_json("defaults", defaults)?;
        check(&defaults_doc, &schema_doc, "defaults")?;
        let kept = self
            .settings()?
            .map(|current| current.value)
            .filter(|value| check(value, &schema_doc, "value").is_ok());
        let value = kept.map_or_else(|| Ok(defaults.to_owned()), |v| serde_json::to_string(&v))?;
        Db::process().write(|c| {
            c.execute(
                "INSERT INTO plugin_settings (plugin_id, schema, value, updated_at)
                 VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
                 ON CONFLICT(plugin_id) DO UPDATE SET
                     schema     = excluded.schema,
                     value      = excluded.value,
                     updated_at = excluded.updated_at",
                params![self.plugin, schema, value],
            )?;
            Ok(())
        })
    }

    pub fn settings(self) -> Result<Option<PluginSettings>> {
        Db::process().read(|c| {
            c.query_row(
                "SELECT schema, value, updated_at FROM plugin_settings WHERE plugin_id = ?1",
                [self.plugin],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?)),
            )
            .optional()?
            .map(settings_of)
            .transpose()
        })
    }

    pub fn set_settings(self, value: &JsonSchemaDoc) -> Result<PluginSettings> {
        let current = self.settings()?.ok_or_else(|| {
            OrcaError::invalid_field(
                "settings",
                format!("plugin `{}` declares no settings", self.plugin),
            )
        })?;
        check(value, &current.schema, "settings")?;
        let text = serde_json::to_string(value)?;
        if text.len() > MAX_STORE_BYTES {
            return Err(OrcaError::invalid_field(
                "settings",
                format!("settings exceed {MAX_STORE_BYTES} bytes"),
            ));
        }
        Db::process().write(|c| {
            c.execute(
                "UPDATE plugin_settings SET value = ?2,
                     updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
                 WHERE plugin_id = ?1",
                params![self.plugin, text],
            )?;
            Ok(())
        })?;
        self.settings()?
            .ok_or_else(|| anyhow::anyhow!("plugin `{}` settings vanished", self.plugin))
    }

    pub fn exec(self, op: &StoreOp) -> Result<StoreReply> {
        Ok(match op {
            StoreOp::DeclareSettings { schema, defaults } => {
                self.declare_settings(schema, defaults)?;
                StoreReply::default()
            }
            StoreOp::Settings => found(
                self.settings()?
                    .map(|s| serde_json::to_string(&s.value))
                    .transpose()?,
            ),
            StoreOp::Get { key } => found(self.get(key)?),
            StoreOp::Set { key, value } => {
                self.set(key, value)?;
                StoreReply::default()
            }
            StoreOp::Delete { key } => StoreReply {
                found: self.delete(key)?,
                ..StoreReply::default()
            },
            StoreOp::Keys => StoreReply {
                keys: self.keys()?,
                ..StoreReply::default()
            },
        })
    }
}

pub fn all_settings() -> Result<HashMap<String, PluginSettings>> {
    Db::process().read(|c| {
        let mut stmt =
            c.prepare("SELECT plugin_id, schema, value, updated_at FROM plugin_settings")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get(3)?),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(plugin, row)| Ok((plugin, settings_of(row)?)))
            .collect()
    })
}

pub fn purge(conn: &Connection, plugin: &str) -> Result<()> {
    conn.execute("DELETE FROM plugin_data WHERE plugin_id = ?1", [plugin])?;
    conn.execute("DELETE FROM plugin_settings WHERE plugin_id = ?1", [plugin])?;
    Ok(())
}

fn found(value: Option<String>) -> StoreReply {
    StoreReply {
        found: value.is_some(),
        value,
        keys: Vec::new(),
    }
}

fn settings_of((schema, value, updated_at): (String, String, Timestamp)) -> Result<PluginSettings> {
    Ok(PluginSettings {
        schema: serde_json::from_str(&schema)?,
        value: serde_json::from_str(&value)?,
        updated_at,
    })
}

fn parse_json(field: &str, text: &str) -> Result<JsonSchemaDoc> {
    serde_json::from_str(text)
        .map_err(|e| OrcaError::invalid_field(field, format!("not JSON: {e}")))
}

fn check(value: &JsonSchemaDoc, schema: &JsonSchemaDoc, field: &str) -> Result<()> {
    let defs = schema
        .get("$defs")
        .or_else(|| schema.get("definitions"))
        .cloned()
        .unwrap_or_default();
    wire::json_validate::validate(value, schema, &defs)
        .map_err(|errs| OrcaError::invalid_field(field, errs.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_store<R>(f: impl FnOnce() -> R) -> R {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        crate::with_thread_db_path(tmp.path(), f)
    }

    const SCHEMA: &str =
        r#"{"type":"object","properties":{"interval":{"type":"integer"}},"required":["interval"]}"#;

    #[test]
    fn plugins_cannot_see_each_others_store() {
        with_store(|| {
            let a = PluginStore::of("alpha").unwrap();
            let b = PluginStore::of("beta").unwrap();
            a.set("token", r#""a-only""#).unwrap();
            assert_eq!(a.get("token").unwrap().as_deref(), Some(r#""a-only""#));
            assert!(b.get("token").unwrap().is_none());
            assert!(b.keys().unwrap().is_empty());
            assert!(!b.delete("token").unwrap());
            assert_eq!(a.keys().unwrap(), vec!["token".to_owned()]);
        });
    }

    #[test]
    fn plugins_cannot_see_each_others_settings() {
        with_store(|| {
            PluginStore::of("alpha")
                .unwrap()
                .declare_settings(SCHEMA, r#"{"interval":5}"#)
                .unwrap();
            assert!(
                PluginStore::of("beta")
                    .unwrap()
                    .settings()
                    .unwrap()
                    .is_none()
            );
        });
    }

    #[test]
    fn invalid_principal_is_refused() {
        assert!(PluginStore::of("../alpha").is_err());
    }

    #[test]
    fn settings_are_validated_against_the_declared_type() {
        with_store(|| {
            let store = PluginStore::of("alpha").unwrap();
            assert!(
                store
                    .set_settings(&serde_json::json!({"interval": 1}))
                    .is_err()
            );
            assert!(
                store
                    .declare_settings(SCHEMA, r#"{"interval":"soon"}"#)
                    .is_err()
            );
            store.declare_settings(SCHEMA, r#"{"interval":5}"#).unwrap();
            assert!(
                store
                    .set_settings(&serde_json::json!({"interval": "x"}))
                    .is_err()
            );
            let saved = store
                .set_settings(&serde_json::json!({"interval": 9}))
                .unwrap();
            assert_eq!(saved.value, serde_json::json!({"interval": 9}));
            store.declare_settings(SCHEMA, r#"{"interval":5}"#).unwrap();
            assert_eq!(store.settings().unwrap().unwrap().value["interval"], 9);
        });
    }

    #[test]
    fn values_must_be_json() {
        with_store(|| {
            assert!(
                PluginStore::of("alpha")
                    .unwrap()
                    .set("k", "not json")
                    .is_err()
            );
        });
    }

    #[test]
    fn store_is_bounded_per_plugin() {
        with_store(|| {
            let a = PluginStore::of("alpha").unwrap();
            let half = format!("\"{}\"", "x".repeat(MAX_STORE_BYTES / 2));
            a.set("one", &half).unwrap();
            assert!(a.set("two", &half).is_err());
            a.set("one", &half).unwrap();
            PluginStore::of("beta").unwrap().set("two", &half).unwrap();
            assert!(a.set(&"k".repeat(MAX_KEY_BYTES + 1), "1").is_err());
        });
    }
}

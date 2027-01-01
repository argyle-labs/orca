use std::collections::BTreeMap;

use anyhow::Result;
use contract::api::Mutation;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Listed, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use fleet_config::common::SecretRefDecl;
use rusqlite::{Connection, OptionalExtension, params};
use utils::BoxFuture;
use utils::id::Id;
use utils::json::ConfigJson;
use utils::time::Timestamp;

pub const TABLE: &str = "instances";

const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS instances (\n    \
    id TEXT PRIMARY KEY,\n    \
    plugin TEXT NOT NULL,\n    \
    name TEXT NOT NULL,\n    \
    config TEXT NOT NULL DEFAULT '{}',\n    \
    secrets TEXT NOT NULL DEFAULT '{}',\n    \
    enabled INTEGER NOT NULL DEFAULT 1,\n    \
    created_at TEXT NOT NULL,\n    \
    updated_at TEXT NOT NULL,\n    \
    UNIQUE(plugin, name)\n);";

plugin_toolkit::inventory::submit! {
    plugin_toolkit::SchemaFragment { name: TABLE, sql: CREATE_TABLE_SQL }
}

const COLUMNS: &[&str] = &[
    "id",
    "plugin",
    "name",
    "config",
    "secrets",
    "enabled",
    "created_at",
    "updated_at",
];

fn replicate_export(conn: &Connection) -> Result<utils::json::ReplicaJson> {
    ::replicate::replicate_table::export_table(conn, TABLE, COLUMNS, "id")
}

fn replicate_merge(conn: &Connection, rows: utils::json::ReplicaJson) -> Result<usize> {
    let rows = surviving_claims(conn, rows)?;
    ::replicate::replicate_table::merge_table(
        conn,
        ::replicate::replicate_table::TableShape {
            table: TABLE,
            columns: COLUMNS,
            pk: "id",
            lww: "updated_at",
            peer_writable: &[],
        },
        rows,
    )
}

plugin_toolkit::inventory::submit! {
    ::replicate::ReplicatedRegistration {
        name: TABLE,
        export: replicate_export,
        merge: replicate_merge,
        keys: &["id"],
        peer_delete: Some(tombstone_is_newer),
        unhashed: &[],
    }
}

fn tombstone_is_newer(conn: &Connection, id: &str) -> bool {
    conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM instances WHERE id = ?1)
             OR EXISTS (SELECT 1 FROM replication_ops o JOIN instances i ON i.id = o.key_val
                 WHERE o.entity = ?2 AND o.key_val = ?1 AND o.op = 'delete'
                   AND o.stamp_ms > CAST((julianday(i.updated_at) - 2440587.5) * 86400000 AS INTEGER))",
        params![id, TABLE],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

fn claim_order(row: &serde_json::Value) -> (String, String) {
    let field = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
    (field("created_at"), field("id"))
}

fn surviving_claims(
    conn: &Connection,
    rows: utils::json::ReplicaJson,
) -> Result<utils::json::ReplicaJson> {
    let rows: Vec<serde_json::Value> = serde_json::from_value(rows)?;
    let mut survivors = Vec::with_capacity(rows.len());
    for row in rows {
        let (plugin, name) = (row["plugin"].as_str(), row["name"].as_str());
        let held: Option<(String, String)> = conn
            .query_row(
                "SELECT created_at, id FROM instances WHERE plugin = ?1 AND name = ?2 AND id <> ?3",
                params![plugin, name, row["id"].as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match held {
            Some(local) if local <= claim_order(&row) => continue,
            Some((_, loser)) => {
                conn.execute("DELETE FROM instances WHERE id = ?1", params![loser])?;
            }
            None => {}
        }
        survivors.push(row);
    }
    Ok(serde_json::Value::Array(survivors))
}

pub type InstanceSecrets = BTreeMap<String, SecretRefDecl>;

#[orca::object(
    description = "One configured instance of a plugin's service: its config, checked against the schema the plugin declares, and its secrets as references.",
    filter(name = InstanceFilter, description = "Which instances a list returns."),
    sort(name = InstanceSortKey, description = "What an instance list is ordered by."),
    resource = "instances",
    verbs(list, get, create, patch, delete),
)]
pub struct Instance {
    pub id: Id,
    #[orca(filter, sort, search)]
    pub plugin: String,
    #[orca(sort(default), search)]
    pub name: String,
    pub config: ConfigJson,
    #[orca(default)]
    pub secrets: InstanceSecrets,
    #[orca(filter)]
    pub enabled: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[orca::object(args, no_default, description = "Address an instance by id.")]
pub struct InstanceKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(args, no_default, description = "A new instance of a plugin.")]
pub struct InstanceDraft {
    #[arg(long)]
    pub plugin: String,
    #[arg(long)]
    pub name: String,
    #[arg(skip)]
    pub config: ConfigJson,
    #[arg(skip)]
    #[orca(default)]
    pub secrets: InstanceSecrets,
    #[arg(long)]
    #[orca(optional)]
    pub enabled: Option<bool>,
}

#[orca::object(
    args,
    default,
    description = "The instance fields to set; every omitted field is left as it is."
)]
pub struct InstanceChanges {
    #[arg(long)]
    #[orca(optional)]
    pub name: Option<String>,
    #[arg(skip)]
    #[orca(optional)]
    pub config: Option<ConfigJson>,
    #[arg(skip)]
    #[orca(optional)]
    pub secrets: Option<InstanceSecrets>,
    #[arg(long)]
    #[orca(optional)]
    pub enabled: Option<bool>,
}

#[must_use]
pub fn schema_noun(plugin: &str) -> String {
    format!("instance.{plugin}")
}

fn validate_config(conn: &Connection, plugin: &str, config: &ConfigJson) -> Result<()> {
    let Some(declared) = db::config_store::get_schema(conn, &schema_noun(plugin))? else {
        return Err(OrcaError::invalid_field(
            "plugin",
            format!("plugin `{plugin}` declares no instance config schema"),
        ));
    };
    let schema = declared.schema()?;
    let defs = schema
        .get("$defs")
        .cloned()
        .unwrap_or_else(|| ConfigJson::Object(serde_json::Map::new()));
    wire::json_validate::validate(config, &schema, &defs)
        .map_err(|errs| OrcaError::invalid_field("config", errs.join("; ")))
}

fn validate_name(name: &str) -> Result<()> {
    if (1..=255).contains(&name.trim().len()) {
        Ok(())
    } else {
        Err(OrcaError::invalid_field(
            "name",
            "give the instance a name of 1 to 255 bytes",
        ))
    }
}

fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Instance> {
    let json_err = |i, e: serde_json::Error| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
    };
    let config: String = r.get(3)?;
    let secrets: String = r.get(4)?;
    Ok(Instance {
        id: r.get(0)?,
        plugin: r.get(1)?,
        name: r.get(2)?,
        config: serde_json::from_str(&config).map_err(|e| json_err(3, e))?,
        secrets: serde_json::from_str(&secrets).map_err(|e| json_err(4, e))?,
        enabled: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

const SELECT: &str =
    "SELECT id, plugin, name, config, secrets, enabled, created_at, updated_at FROM instances";

pub fn of_plugin(conn: &Connection, plugin: Option<&str>) -> Result<Vec<Instance>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT} WHERE ?1 IS NULL OR plugin = ?1 ORDER BY plugin, name"
    ))?;
    let rows = stmt.query_map(params![plugin], from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn one(conn: &Connection, id: &Id) -> Result<Instance> {
    conn.query_row(&format!("{SELECT} WHERE id = ?1"), [id.as_str()], from_row)
        .optional()?
        .ok_or_else(|| OrcaError::not_found(format!("no instance has the id `{id}`")).into())
}

fn save(conn: &Connection, instance: &Instance) -> Result<()> {
    let taken: Option<String> = conn
        .query_row(
            "SELECT id FROM instances WHERE plugin = ?1 AND name = ?2 AND id <> ?3",
            params![instance.plugin, instance.name, instance.id.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    if taken.is_some() {
        return Err(OrcaError::conflict(format!(
            "plugin `{}` already has an instance named `{}`",
            instance.plugin, instance.name
        ))
        .into());
    }
    conn.execute(
        "INSERT INTO instances (id, plugin, name, config, secrets, enabled, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET
             name = excluded.name, config = excluded.config, secrets = excluded.secrets,
             enabled = excluded.enabled, updated_at = excluded.updated_at",
        params![
            instance.id.as_str(),
            instance.plugin,
            instance.name,
            serde_json::to_string(&instance.config)?,
            serde_json::to_string(&instance.secrets)?,
            instance.enabled,
            instance.created_at,
            instance.updated_at,
        ],
    )?;
    db::replication_ops::note_write(
        conn,
        TABLE,
        "id",
        instance.id.as_str(),
        utils::time::now_millis_since_epoch(),
    )?;
    db::replicate::notify_write(TABLE);
    Ok(())
}

fn remove(conn: &Connection, id: &Id) -> Result<()> {
    if conn.execute("DELETE FROM instances WHERE id = ?1", [id.as_str()])? > 0 {
        db::replication_ops::note_delete(
            conn,
            TABLE,
            "id",
            id.as_str(),
            utils::time::now_millis_since_epoch(),
        )?;
        db::replicate::notify_write(TABLE);
    }
    Ok(())
}

fn plan<T>(tool: &str, summary: String, change: PlannedChange) -> Mutation<T> {
    Mutation::Plan {
        plan: Box::new(
            ExecutionPlan::generic(tool, serde_json::json!({}).into())
                .detailed(summary, vec![change]),
        ),
    }
}

impl ResourceStore<Self> for Instance {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async {
            Ok((
                db::pool::Db::process().read(|conn| of_plugin(conn, None))?,
                Vec::new(),
            ))
        })
    }
}

impl Resource for Instance {
    type Item = Self;
    type Filter = InstanceFilter;
    type SortKey = InstanceSortKey;
    type Store = Self;
    type Key = InstanceKey;
    type Draft = InstanceDraft;
    type Changes = InstanceChanges;

    fn get(key: InstanceKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { db::pool::Db::process().read(|conn| one(conn, &key.id)) })
    }

    fn create(draft: InstanceDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            validate_name(&draft.name)?;
            let now = Timestamp::now();
            let instance = Self {
                id: Id::mint(),
                plugin: draft.plugin,
                name: draft.name.trim().to_owned(),
                config: draft.config,
                secrets: draft.secrets,
                enabled: draft.enabled.unwrap_or(true),
                created_at: now,
                updated_at: now,
            };
            db::pool::Db::process()
                .read(|conn| validate_config(conn, &instance.plugin, &instance.config))?;
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.create.name,
                    format!(
                        "instance `{}` of `{}` would be created",
                        instance.name, instance.plugin
                    ),
                    PlannedChange::new(TABLE, "create"),
                ));
            }
            db::pool::Db::process().write(|conn| save(conn, &instance))?;
            Ok(Mutation::Applied { value: instance })
        })
    }

    fn patch(
        key: InstanceKey,
        changes: InstanceChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let mut instance = db::pool::Db::process().read(|conn| one(conn, &key.id))?;
            if let Some(name) = changes.name {
                validate_name(&name)?;
                instance.name = name.trim().to_owned();
            }
            if let Some(config) = changes.config {
                db::pool::Db::process()
                    .read(|conn| validate_config(conn, &instance.plugin, &config))?;
                instance.config = config;
            }
            if let Some(secrets) = changes.secrets {
                instance.secrets = secrets;
            }
            if let Some(enabled) = changes.enabled {
                instance.enabled = enabled;
            }
            instance.updated_at = Timestamp::now();
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.patch.name,
                    format!("instance `{}` would change as listed", key.id),
                    PlannedChange::new(format!("{TABLE}/{}", key.id), "patch"),
                ));
            }
            db::pool::Db::process().write(|conn| save(conn, &instance))?;
            Ok(Mutation::Applied { value: instance })
        })
    }

    fn delete(key: InstanceKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = db::pool::Db::process().read(|conn| one(conn, &key.id))?;
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.delete.name,
                    format!("instance `{}` would be deleted", current.name),
                    PlannedChange::new(format!("{TABLE}/{}", key.id), "delete"),
                ));
            }
            db::pool::Db::process().write(|conn| remove(conn, &key.id))?;
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use contract::api::ListQuery;
    use contract::config_format::RequiredAuthority;

    use super::*;

    fn ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )))
    }

    fn in_db(test: impl AsyncFnOnce()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            db::pool::Db::process()
                .write(|conn| {
                    for plugin in ["alpha", "beta"] {
                        db::config_store::register_schema(
                            conn,
                            &schema_noun(plugin),
                            r#"{"type":"object","required":["url"],"properties":{"url":{"type":"string"}},"additionalProperties":false}"#,
                            &[],
                            RequiredAuthority::Admin,
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(test());
        });
    }

    fn draft(plugin: &str, name: &str, config: ConfigJson) -> InstanceDraft {
        InstanceDraft {
            plugin: plugin.to_owned(),
            name: name.to_owned(),
            config,
            secrets: InstanceSecrets::new(),
            enabled: None,
        }
    }

    async fn created(plugin: &str, name: &str) -> Instance {
        let config = serde_json::json!({ "url": "https://example.test" });
        let Ok(Mutation::Applied { value }) =
            Instance::create(draft(plugin, name, config), &ctx()).await
        else {
            panic!("expected an applied create");
        };
        value
    }

    #[test]
    fn config_that_breaks_the_plugin_schema_is_refused() {
        in_db(async || {
            let bad = serde_json::json!({ "url": 7, "extra": true });
            let err = Instance::create(draft("alpha", "a", bad), &ctx())
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("url") || err.contains("extra"), "{err}");
            let undeclared = serde_json::json!({ "url": "x" });
            assert!(
                Instance::create(draft("ghost", "g", undeclared), &ctx())
                    .await
                    .is_err()
            );
        });
    }

    #[test]
    fn secrets_are_refs_never_inline_values() {
        let inline = serde_json::json!({ "token": "hunter2" });
        assert!(serde_json::from_value::<InstanceSecrets>(inline).is_err());
        let bad_path = serde_json::json!({ "token": { "path": "not-a-path" } });
        assert!(serde_json::from_value::<InstanceSecrets>(bad_path).is_err());
        let good =
            serde_json::json!({ "token": { "source": "onepassword", "path": "orca/alpha/token" } });
        assert!(serde_json::from_value::<InstanceSecrets>(good).is_ok());
    }

    #[test]
    fn a_plugin_sees_only_its_own_instances() {
        in_db(async || {
            created("alpha", "one").await;
            created("beta", "two").await;
            let mine = db::pool::Db::process()
                .read(|conn| of_plugin(conn, Some("alpha")))
                .unwrap();
            assert_eq!(mine.len(), 1);
            assert_eq!(mine[0].plugin, "alpha");
        });
    }

    #[test]
    fn lists_page_by_cursor() {
        in_db(async || {
            for name in ["a", "b", "c"] {
                created("alpha", name).await;
            }
            let first = Instance::list(
                ListQuery {
                    limit: Some(2),
                    ..ListQuery::default()
                },
                &ctx(),
            )
            .await
            .unwrap();
            assert_eq!(first.items.len(), 2);
            let rest = Instance::list(
                ListQuery {
                    cursor: first.next_cursor,
                    limit: Some(2),
                    ..ListQuery::default()
                },
                &ctx(),
            )
            .await
            .unwrap();
            assert_eq!(rest.items.len(), 1);
            assert!(rest.next_cursor.is_none());
        });
    }

    fn claim(id: &str, created_at: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "plugin": "alpha", "name": "shared", "config": "{}", "secrets": "{}",
            "enabled": 1, "created_at": created_at, "updated_at": created_at,
        })
    }

    fn holder() -> Vec<String> {
        db::pool::Db::process()
            .read(|conn| of_plugin(conn, Some("alpha")))
            .unwrap()
            .into_iter()
            .map(|i| i.id.to_string())
            .collect()
    }

    #[test]
    fn two_members_claiming_one_name_keep_the_earliest_then_lowest_id() {
        in_db(async || {
            let merge = |rows: Vec<serde_json::Value>| {
                db::pool::Db::process()
                    .write(|conn| replicate_merge(conn, serde_json::Value::Array(rows)))
                    .unwrap();
            };
            merge(vec![claim("m", "2027-01-01T00:00:02Z")]);
            merge(vec![claim("z", "2027-01-01T00:00:03Z")]);
            assert_eq!(holder(), ["m"], "a later claim loses");
            merge(vec![claim("k", "2027-01-01T00:00:01Z")]);
            assert_eq!(
                holder(),
                ["k"],
                "an earlier claim tombstones the local loser"
            );
            merge(vec![claim("j", "2027-01-01T00:00:01Z")]);
            assert_eq!(holder(), ["j"], "a tie goes to the lower id");
            merge(vec![claim("l", "2027-01-01T00:00:01Z")]);
            assert_eq!(holder(), ["j"]);
        });
    }

    fn peer_tombstone(id: &str, stamp_ms: i64) -> bool {
        db::pool::Db::process()
            .write(|conn| {
                conn.execute(
                    "UPDATE replication_ops SET op = 'delete', stamp_ms = ?2
                     WHERE entity = ?3 AND key_val = ?1",
                    params![id, stamp_ms, TABLE],
                )?;
                Ok(tombstone_is_newer(conn, id))
            })
            .unwrap()
    }

    #[test]
    fn a_peer_delete_applies_only_when_newer_than_the_local_write() {
        in_db(async || {
            let kept = created("alpha", "kept").await;
            let later = utils::time::now_millis_since_epoch() + 60_000;
            assert!(
                !peer_tombstone(kept.id.as_str(), 0),
                "an older delete is refused"
            );
            assert!(
                peer_tombstone(kept.id.as_str(), later),
                "a newer delete propagates"
            );
            assert!(
                db::pool::Db::process()
                    .read(|conn| Ok(tombstone_is_newer(conn, "gone")))
                    .unwrap()
            );
        });
    }
}

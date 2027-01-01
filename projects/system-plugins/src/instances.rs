use std::collections::BTreeMap;

use anyhow::Result;
use contract::api::Mutation;
use contract::paging::Page;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Listed, Query, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use db::table::sqlite::Connection;
use db::table::{Listing, SqlValue, Table, TableRow, Tx};
use fleet_config::common::SecretRefDecl;
use utils::BoxFuture;
use utils::id::Id;
use utils::json::ConfigJson;
use utils::time::Timestamp;

pub const TABLE: &str = "instances";

const MAX_TOMBSTONE_SKEW_MS: i64 = 60_000;

#[orca::object(
    table = "instances",
    index(name = "instances_plugin_name", columns = ["plugin", "name"], unique)
)]
#[derive(Debug, Clone)]
pub struct InstanceRow {
    #[orca(key)]
    pub id: Id,
    pub plugin: String,
    pub name: String,
    pub config: String,
    pub secrets: String,
    pub enabled: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

fn replicate_export(conn: &Connection) -> Result<utils::json::ReplicaJson> {
    ::replicate::replicate_table::export_table(conn, TABLE, InstanceRow::COLUMNS, "id")
}

fn replicate_merge(conn: &Connection, rows: utils::json::ReplicaJson) -> Result<usize> {
    let rows = surviving_claims(Tx::on(conn), rows)?;
    ::replicate::replicate_table::merge_table(
        conn,
        ::replicate::replicate_table::TableShape {
            table: TABLE,
            columns: InstanceRow::COLUMNS,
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
    delete_wins(conn, id).unwrap_or(false)
}

fn delete_wins(conn: &Connection, id: &str) -> Result<bool> {
    let Some(stamp) = db::replication_ops::delete_stamp(conn, TABLE, id)? else {
        return Ok(false);
    };
    if stamp > utils::time::now_millis_since_epoch() + MAX_TOMBSTONE_SKEW_MS {
        return Ok(false);
    }
    let tx = Tx::on(conn);
    let Some(row) = tx.get::<InstanceRow, _>(&id)? else {
        return Ok(false);
    };
    Ok(stamp > row.updated_at.unix_millis() || loses_its_claim(tx, &row)?)
}

fn claim_of(plugin: &str, name: &str) -> Result<[(&'static str, SqlValue); 2]> {
    Ok([
        ("plugin", db::table::value(plugin)?),
        ("name", db::table::value(name)?),
    ])
}

fn claim_order(row: &InstanceRow) -> (i64, &str) {
    (row.created_at.unix_millis(), row.id.as_str())
}

fn loses_its_claim(tx: Tx<'_>, row: &InstanceRow) -> Result<bool> {
    Ok(tx
        .matching::<InstanceRow>(&claim_of(&row.plugin, &row.name)?)?
        .iter()
        .any(|other| other.id != row.id && claim_order(other) < claim_order(row)))
}

fn surviving_claims(
    tx: Tx<'_>,
    rows: utils::json::ReplicaJson,
) -> Result<utils::json::ReplicaJson> {
    let rows: Vec<serde_json::Value> = serde_json::from_value(rows)?;
    let mut survivors = Vec::with_capacity(rows.len());
    for row in rows {
        let field = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
        let Ok(created_at) = Timestamp::parse_stored(&field("created_at")) else {
            continue;
        };
        let id = field("id");
        let incoming = (created_at.unix_millis(), id.as_str());
        let held: Vec<InstanceRow> = tx
            .matching::<InstanceRow>(&claim_of(&field("plugin"), &field("name"))?)?
            .into_iter()
            .filter(|local| local.id.as_str() != id)
            .collect();
        if held.iter().any(|local| claim_order(local) <= incoming) {
            continue;
        }
        for loser in held {
            tx.delete::<InstanceRow, _>(&loser.id)?;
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
    refuse_inline_secrets(config, &schema, "")?;
    let defs = schema
        .get("$defs")
        .cloned()
        .unwrap_or_else(|| ConfigJson::Object(serde_json::Map::new()));
    wire::json_validate::validate(config, &schema, &defs)
        .map_err(|errs| OrcaError::invalid_field("config", errs.join("; ")))
}

fn refuse_inline_secrets(config: &ConfigJson, schema: &ConfigJson, at: &str) -> Result<()> {
    let Some(fields) = config.as_object() else {
        return Ok(());
    };
    for (key, value) in fields {
        let declared = &schema["properties"][key];
        let path = if at.is_empty() {
            key.clone()
        } else {
            format!("{at}.{key}")
        };
        if scrub::is_sensitive_key(key)
            || declared["x-orca-secret"] == true
            || declared["format"] == "password"
        {
            return Err(OrcaError::invalid_field(
                "config",
                format!(
                    "`{path}` is a secret; give it in `secrets` as a reference, never inline in config"
                ),
            ));
        }
        refuse_inline_secrets(value, declared, &path)?;
    }
    Ok(())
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

fn instance_of(row: InstanceRow) -> Result<Instance> {
    Ok(Instance {
        id: row.id,
        plugin: row.plugin,
        name: row.name,
        config: serde_json::from_str(&row.config)?,
        secrets: serde_json::from_str(&row.secrets)?,
        enabled: row.enabled,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn row_of(instance: &Instance) -> Result<InstanceRow> {
    Ok(InstanceRow {
        id: instance.id.clone(),
        plugin: instance.plugin.clone(),
        name: instance.name.clone(),
        config: serde_json::to_string(&instance.config)?,
        secrets: serde_json::to_string(&instance.secrets)?,
        enabled: instance.enabled,
        created_at: instance.created_at,
        updated_at: instance.updated_at,
    })
}

fn instances_of(rows: Vec<InstanceRow>) -> Result<Vec<Instance>> {
    rows.into_iter().map(instance_of).collect()
}

pub fn of_plugin(plugin: Option<&str>) -> Result<Vec<Instance>> {
    let rows = match plugin {
        Some(plugin) => Table::<InstanceRow>::matching(&[("plugin", db::table::value(plugin)?)])?,
        None => Table::<InstanceRow>::all()?,
    };
    instances_of(rows)
}

fn one(id: &Id) -> Result<Instance> {
    instance_of(
        Table::<InstanceRow>::get(id)?
            .ok_or_else(|| OrcaError::not_found(format!("no instance has the id `{id}`")))?,
    )
}

fn save(instance: &Instance) -> Result<()> {
    let row = row_of(instance)?;
    db::pool::Db::process().write(|conn| {
        let tx = Tx::on(conn);
        let taken = tx
            .matching::<InstanceRow>(&claim_of(&row.plugin, &row.name)?)?
            .iter()
            .any(|held| held.id != row.id);
        if taken {
            return Err(OrcaError::conflict(format!(
                "plugin `{}` already has an instance named `{}`",
                row.plugin, row.name
            ))
            .into());
        }
        tx.upsert(&row)?;
        db::replication_ops::note_write(
            conn,
            TABLE,
            "id",
            row.id.as_str(),
            utils::time::now_millis_since_epoch(),
        )
    })?;
    db::replicate::notify_write(TABLE);
    Ok(())
}

fn remove(id: &Id) -> Result<()> {
    let removed = db::pool::Db::process().write(|conn| {
        let removed = Tx::on(conn).delete::<InstanceRow, _>(id)?;
        if removed {
            db::replication_ops::note_delete(
                conn,
                TABLE,
                "id",
                id.as_str(),
                utils::time::now_millis_since_epoch(),
            )?;
        }
        Ok(removed)
    })?;
    if removed {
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
        Box::pin(async { Ok((of_plugin(None)?, Vec::new())) })
    }

    fn page<Q: Resource<Item = Self>>(
        query: Query<Q>,
        _ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            let Some(listing) = Listing::of::<Q>(&query) else {
                return contract::paging::paged::<Q>(of_plugin(None)?, &query);
            };
            let page = Table::<InstanceRow>::page(&listing)?;
            Ok(Page::keyset(
                instances_of(page.items)?,
                page.next_cursor,
                page.total,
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
        Box::pin(async move { one(&key.id) })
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
            save(&instance)?;
            Ok(Mutation::Applied { value: instance })
        })
    }

    fn patch(
        key: InstanceKey,
        changes: InstanceChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let mut instance = one(&key.id)?;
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
            save(&instance)?;
            Ok(Mutation::Applied { value: instance })
        })
    }

    fn delete(key: InstanceKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = one(&key.id)?;
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.delete.name,
                    format!("instance `{}` would be deleted", current.name),
                    PlannedChange::new(format!("{TABLE}/{}", key.id), "delete"),
                ));
            }
            remove(&key.id)?;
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
                    db::config_store::register_schema(
                        conn,
                        &schema_noun("gamma"),
                        r#"{"type":"object","properties":{"url":{"type":"string"},"api_token":{"type":"string"},"login":{"type":"string","format":"password"}}}"#,
                        &[],
                        RequiredAuthority::Admin,
                    )?;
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
            let mine = of_plugin(Some("alpha")).unwrap();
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
        of_plugin(Some("alpha"))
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
                db::replication_ops::note_delete(conn, TABLE, "id", id, stamp_ms)?;
                Ok(tombstone_is_newer(conn, id))
            })
            .unwrap()
    }

    #[test]
    fn a_peer_delete_applies_only_when_newer_than_the_local_write() {
        in_db(async || {
            let kept = created("alpha", "kept").await;
            let later = utils::time::now_millis_since_epoch() + 30_000;
            assert!(
                !peer_tombstone(kept.id.as_str(), 0),
                "an older delete is refused"
            );
            assert!(
                peer_tombstone(kept.id.as_str(), later),
                "a newer delete propagates"
            );
        });
    }

    #[test]
    fn a_delete_stamped_past_the_clock_skew_is_refused() {
        in_db(async || {
            let kept = created("alpha", "kept").await;
            let future = utils::time::now_millis_since_epoch() + 120_000;
            assert!(!peer_tombstone(kept.id.as_str(), future));
        });
    }

    #[test]
    fn a_delete_of_an_unknown_id_is_not_newer() {
        in_db(async || {
            assert!(!peer_tombstone(
                "gone",
                utils::time::now_millis_since_epoch()
            ));
        });
    }

    #[test]
    fn a_second_instance_with_a_taken_name_is_refused() {
        in_db(async || {
            created("alpha", "one").await;
            let config = serde_json::json!({ "url": "https://example.test" });
            let err = Instance::create(draft("alpha", "one", config), &ctx())
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("already has an instance"), "{err}");
        });
    }

    #[test]
    fn a_plaintext_secret_in_config_is_refused() {
        in_db(async || {
            for config in [
                serde_json::json!({ "url": "x", "api_token": "hunter2" }),
                serde_json::json!({ "url": "x", "login": "hunter2" }),
            ] {
                let err = Instance::create(draft("gamma", "g", config), &ctx())
                    .await
                    .unwrap_err()
                    .to_string();
                assert!(err.contains("secrets"), "{err}");
            }
        });
    }
}

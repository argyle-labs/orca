use std::collections::BTreeMap;

use anyhow::Result;
use contract::api::Mutation;
use contract::paging::Page;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Listed, Query, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use db::consistent::{Consistent, WriteOutcome};
use db::table::{Listing, Table};
use fleet_config::common::SecretRefDecl;
use utils::BoxFuture;
use utils::id::Id;
use utils::json::ConfigJson;
use utils::time::Timestamp;

pub const TABLE: &str = "instances";

#[orca::object(
    table = "instances",
    index(name = "instances_plugin_name", columns = ["plugin", "name"], unique),
    replicate(
        crate = ::orca,
        tier = "consistent",
        table = "instances",
        mutable = "name,config,secrets,enabled,updated_at",
        unique = "plugin,name",
    )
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

pub type InstanceSecrets = BTreeMap<String, SecretRefDecl>;

#[orca::object(
    description = "One configured instance of a plugin's service: its config, checked against the schema the plugin declares, and its secrets as references.",
    filter(name = InstanceFilter, description = "Which instances a list returns."),
    sort(name = InstanceSortKey, description = "What an instance list is ordered by."),
    resource = "instances",
    view(group = Systems, order = 3),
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

fn validate_config(plugin: &str, config: &ConfigJson) -> Result<()> {
    let noun = schema_noun(plugin);
    let Some(declared) =
        db::pool::Db::process().read(|conn| db::config_store::get_schema(conn, &noun))?
    else {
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
    let mut root = Vec::new();
    composed(&schema, &defs, &mut root);
    refuse_inline_secrets(config, &root, &defs, "")?;
    wire::json_validate::validate(config, &schema, &defs)
        .map_err(|errs| OrcaError::invalid_field("config", errs.join("; ")))
}

const COMPOSITION: [&str; 3] = ["allOf", "anyOf", "oneOf"];

fn composed<'a>(schema: &'a ConfigJson, defs: &'a ConfigJson, found: &mut Vec<&'a ConfigJson>) {
    if found.iter().any(|seen| std::ptr::eq(*seen, schema)) {
        return;
    }
    found.push(schema);
    if let Some(target) = schema
        .get("$ref")
        .and_then(ConfigJson::as_str)
        .and_then(|r| wire::json_validate::resolve_ref(r, defs))
    {
        composed(target, defs, found);
    }
    for member in COMPOSITION
        .iter()
        .filter_map(|keyword| schema.get(keyword)?.as_array())
        .flatten()
    {
        composed(member, defs, found);
    }
}

fn marks_secret(declared: &ConfigJson) -> bool {
    declared.get("x-orca-secret") == Some(&ConfigJson::Bool(true))
        || declared.get("format").and_then(ConfigJson::as_str) == Some("password")
}

fn refuse_inline_secrets(
    config: &ConfigJson,
    schemas: &[&ConfigJson],
    defs: &ConfigJson,
    at: &str,
) -> Result<()> {
    let Some(fields) = config.as_object() else {
        return Ok(());
    };
    for (key, value) in fields {
        let mut declared = Vec::new();
        for property in schemas.iter().filter_map(|s| s.get("properties")?.get(key)) {
            composed(property, defs, &mut declared);
        }
        let path = if at.is_empty() {
            key.clone()
        } else {
            format!("{at}.{key}")
        };
        let secret = if declared.is_empty() {
            scrub::is_sensitive_key(key)
        } else {
            declared.iter().any(|d| marks_secret(d))
        };
        if secret {
            return Err(OrcaError::invalid_field(
                "config",
                format!(
                    "`{path}` is a secret; give it in `secrets` as a reference, never inline in config"
                ),
            ));
        }
        refuse_inline_secrets(value, &declared, defs, &path)?;
    }
    Ok(())
}

fn validate_secrets(plugin: &str, secrets: &InstanceSecrets) -> Result<()> {
    for (key, reference) in secrets {
        let refused = |why: String| OrcaError::invalid_field("secrets", format!("`{key}`: {why}"));
        let local = ::secrets::sources::is_local(reference.source.as_deref())
            .map_err(|e| refused(format!("{e:#}")))?;
        let path = reference.path.as_str();
        if local && path.split('/').next() != Some(plugin) {
            return Err(refused(format!(
                "a local secret of a `{plugin}` instance has the path `{plugin}/<instance>/<field>`, not `{path}`"
            )));
        }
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

fn written(instance: &Instance, outcome: WriteOutcome) -> Result<()> {
    match outcome {
        WriteOutcome::Conflict => Err(OrcaError::conflict(format!(
            "plugin `{}` already has an instance named `{}`",
            instance.plugin, instance.name
        ))
        .into()),
        WriteOutcome::Missing => {
            Err(OrcaError::not_found(format!("no instance has the id `{}`", instance.id)).into())
        }
        other @ (WriteOutcome::Applied | WriteOutcome::Rejected) => {
            other.require(format_args!("instance `{}`", instance.id))
        }
    }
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
            validate_config(&instance.plugin, &instance.config)?;
            validate_secrets(&instance.plugin, &instance.secrets)?;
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
            written(
                &instance,
                Consistent::<InstanceRow>::insert(&row_of(&instance)?)?,
            )?;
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
                name.trim().clone_into(&mut instance.name);
            }
            if let Some(config) = changes.config {
                validate_config(&instance.plugin, &config)?;
                instance.config = config;
            }
            if let Some(secrets) = changes.secrets {
                validate_secrets(&instance.plugin, &secrets)?;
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
            written(
                &instance,
                Consistent::<InstanceRow>::update(&row_of(&instance)?)?,
            )?;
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
            Consistent::<InstanceRow>::delete(&key.id)?
                .require(format_args!("instance `{}`", key.id))?;
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[cfg(test)]
mod secret_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use contract::api::ListQuery;
    use contract::config_format::RequiredAuthority;

    use super::*;

    pub(super) fn ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )))
    }

    pub(super) fn in_db(test: impl AsyncFnOnce()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            db::consistent::testing::solo();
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
                        r##"{
                            "type": "object",
                            "properties": {
                                "url": { "type": "string" },
                                "token_id": { "type": "string" },
                                "tokenId": { "type": "string" },
                                "token_hook_url": { "type": "string" },
                                "login": { "type": "string", "format": "password" },
                                "marked": { "$ref": "#/$defs/Marked" },
                                "nested": { "anyOf": [{ "$ref": "#/$defs/Nested" }, { "type": "null" }] }
                            },
                            "$defs": {
                                "Marked": { "type": "string", "x-orca-secret": true },
                                "Nested": {
                                    "type": "object",
                                    "properties": {
                                        "token_id": { "type": "string" },
                                        "marked": { "$ref": "#/$defs/Marked" }
                                    }
                                }
                            }
                        }"##,
                        &[],
                        RequiredAuthority::Admin,
                    )?;
                    Ok(())
                })
                .unwrap();
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .build()
                .unwrap()
                .block_on(test());
        });
    }

    pub(super) fn draft(plugin: &str, name: &str, config: ConfigJson) -> InstanceDraft {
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
                    cursor: None,
                    limit: Some(2),
                    q: None,
                    filter: InstanceFilter::default(),
                    sort: None,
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
                    q: None,
                    filter: InstanceFilter::default(),
                    sort: None,
                },
                &ctx(),
            )
            .await
            .unwrap();
            assert_eq!(rest.items.len(), 1);
            assert!(rest.next_cursor.is_none());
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
            let other = created("alpha", "two").await;
            let err = Instance::patch(
                InstanceKey { id: other.id },
                InstanceChanges {
                    name: Some("one".to_owned()),
                    ..InstanceChanges::default()
                },
                &ctx(),
            )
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
                serde_json::json!({ "url": "x", "token": "hunter2" }),
                serde_json::json!({ "url": "x", "login": "hunter2" }),
                serde_json::json!({ "url": "x", "marked": "hunter2" }),
                serde_json::json!({ "url": "x", "nested": { "token": "hunter2" } }),
                serde_json::json!({ "url": "x", "nested": { "marked": "hunter2" } }),
            ] {
                let err = Instance::create(draft("gamma", "g", config), &ctx())
                    .await
                    .unwrap_err()
                    .to_string();
                assert!(err.contains("secrets"), "{err}");
            }
        });
    }

    #[test]
    fn a_declared_field_that_is_not_marked_secret_is_plain_config() {
        in_db(async || {
            let config = serde_json::json!({
                "url": "x",
                "token_id": "root@pam!orca",
                "tokenId": "root@pam!orca",
                "token_hook_url": "https://example.test/hook",
                "nested": { "token_id": "root@pam!orca" },
            });
            Instance::create(draft("gamma", "g", config), &ctx())
                .await
                .unwrap();
        });
    }
}

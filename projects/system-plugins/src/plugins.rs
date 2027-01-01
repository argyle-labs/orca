use std::sync::{Arc, LazyLock};

use anyhow::Result;
use contract::api::Mutation;
use contract::paging::{Page, PageParams};
use contract::resource::{
    BroadcastChanges, ChangeFeed, Listed, Resource, ResourceDecl, ResourceStore, SubList,
    SubResource, SubResourceDecl, Watchable,
};
use contract::{OrcaError, ToolCtx};
use system::fleet::PluginFleetUpdateHook;
use tokio::sync::broadcast;
use utils::BoxFuture;
use utils::time::Timestamp;

use crate::plugin_manager::{
    CatalogInstall, PluginDetailOutput, PluginLoadError, PluginLoadStatus, PluginUpdateArgs,
    PluginUpdateOutput, catalog_entry, current_plugin_rows, install_from_catalog, plugin_update,
};

#[orca::object(
    description = "A plugin: its catalog entry joined with what is installed and loaded on this system.",
    filter(name = PluginFilter, description = "Which plugins a list returns."),
    sort(name = PluginSortKey, description = "What a plugin list is ordered by."),
    resource = "plugins",
    verbs(list, get, create, patch, watch),
    sub(updates = PluginUpdates, data = PluginDataWrites),
    sublist(data = PluginDataEntries),
)]
pub struct Plugin {
    #[orca(
        description = "The plugin's name, also the software it manages.",
        sort(default),
        search
    )]
    pub id: String,
    #[orca(filter)]
    pub status: PluginLoadStatus,
    #[orca(optional, description = "The running version, when loaded.")]
    pub installed_version: Option<String>,
    #[orca(description = "How many tools the loaded plugin contributes.")]
    pub tool_count: usize,
    #[orca(filter, description = "Installed from a file rather than the catalog.")]
    pub sideloaded: bool,
    #[orca(filter, description = "Whether the plugin's tools are offered.")]
    pub enabled: bool,
    #[orca(
        optional,
        description = "The version fleet updates hold this plugin at."
    )]
    pub pin: Option<String>,
    #[orca(optional, description = "Why the installed plugin failed to load.")]
    pub load_error: Option<PluginLoadError>,
    #[orca(
        optional,
        description = "Cause and fixes when the plugin is installed but not loaded."
    )]
    pub remedy: Option<contract::Remedy>,
}

#[orca::object(args, no_default, description = "Address a plugin by its name.")]
pub struct PluginKey {
    #[arg(long)]
    pub id: String,
}

#[orca::object(
    args,
    no_default,
    description = "A plugin to install from the catalog."
)]
pub struct PluginInstall {
    #[arg(long)]
    #[orca(description = "The catalog entry to install.")]
    pub name: String,
}

#[orca::object(
    args,
    default,
    description = "The plugin fields to set; every omitted field is left as it is."
)]
pub struct PluginChanges {
    #[arg(long)]
    #[orca(optional, description = "Offer or withhold the plugin's tools.")]
    pub enabled: Option<bool>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Hold fleet updates at this version; an empty value releases the hold."
    )]
    pub pin: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Update the plugin on this system to this version now."
    )]
    pub version: Option<String>,
}

#[orca::object(description = "One value a plugin stored.")]
pub struct PluginDatum {
    pub key: String,
    #[orca(description = "The stored JSON, as text.")]
    pub value: String,
    pub updated_at: Timestamp,
}

#[orca::object(
    args,
    no_default,
    description = "Set or remove one value a plugin stores."
)]
pub struct PluginDataWrite {
    #[arg(long)]
    pub key: String,
    #[arg(long)]
    #[orca(
        optional,
        description = "The JSON to store; omit it to remove the entry."
    )]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct PluginUpdates;

#[derive(Debug, Clone, Copy)]
pub struct PluginDataWrites;

#[derive(Debug, Clone, Copy)]
pub struct PluginDataEntries;

static CHANGES: LazyLock<broadcast::Sender<()>> = LazyLock::new(|| broadcast::channel(16).0);

pub fn changed() {
    drop(CHANGES.send(()));
}

fn fleet_hook(ctx: &ToolCtx) -> Option<Arc<dyn PluginFleetUpdateHook + Send + Sync>> {
    ctx.service::<Arc<dyn PluginFleetUpdateHook + Send + Sync>>()
        .ok()
}

fn enabled(id: &str) -> Result<bool> {
    Ok(db::pool::Db::process()
        .read(|c| db::plugins::get(c, id))?
        .is_none_or(|row| row.enabled))
}

impl Plugin {
    #[must_use]
    pub fn of(detail: &PluginDetailOutput, enabled: bool, pin: Option<String>) -> Self {
        Self {
            id: detail.name.clone(),
            status: detail.status,
            installed_version: detail.installed_version.clone(),
            tool_count: detail.tools.len(),
            sideloaded: detail.sideloaded,
            enabled,
            pin,
            load_error: detail.load_error.clone(),
            remedy: detail.remedy.clone(),
        }
    }

    fn joined(detail: &PluginDetailOutput, ctx: &ToolCtx) -> Result<Self> {
        let pin = match fleet_hook(ctx) {
            Some(hook) => hook.fleet_pin(&detail.name)?,
            None => None,
        };
        Ok(Self::of(detail, enabled(&detail.name)?, pin))
    }
}

async fn every(ctx: &ToolCtx) -> Result<Vec<Plugin>> {
    current_plugin_rows(ctx)
        .await
        .iter()
        .map(|detail| Plugin::joined(detail, ctx))
        .collect()
}

async fn one(id: &str, ctx: &ToolCtx) -> Result<Plugin> {
    let rows = current_plugin_rows(ctx).await;
    let detail = rows.iter().find(|row| row.name == id).ok_or_else(|| {
        OrcaError::not_found(format!("no plugin named `{id}`")).with_code("plugins.not_found")
    })?;
    Plugin::joined(detail, ctx)
}

fn planned(tool: &str, id: &str, summary: String, action: &str) -> Mutation<Plugin> {
    Mutation::planned(tool, Plugin::NAME, id, summary, action)
}

impl ResourceStore<Self> for Plugin {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async move { Ok((every(ctx).await?, Vec::new())) })
    }
}

impl Watchable for Plugin {
    fn changes() -> Box<dyn ChangeFeed> {
        Box::new(BroadcastChanges(CHANGES.subscribe()))
    }
}

impl Resource for Plugin {
    type Item = Self;
    type Filter = PluginFilter;
    type SortKey = PluginSortKey;
    type Store = Self;
    type Key = PluginKey;
    type Draft = PluginInstall;
    type Changes = PluginChanges;

    fn get(key: PluginKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { one(&key.id, ctx).await })
    }

    fn create(draft: PluginInstall, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            if catalog_entry(ctx, &draft.name).await.is_none() {
                return Err(OrcaError::invalid_field(
                    "name",
                    format!("`{}` is not in the plugin catalog", draft.name),
                ));
            }
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.create.name,
                    &draft.name,
                    format!(
                        "plugin `{}` would be installed from the catalog",
                        draft.name
                    ),
                    "create",
                ));
            }
            let installed = install_from_catalog(
                CatalogInstall {
                    name: &draft.name,
                    version: None,
                    prereleases: crate::plugin_fetch::Prereleases::default(),
                    unsigned: crate::plugin_fetch::Unsigned::default(),
                    pinned: &[],
                },
                ctx,
            )
            .await?;
            Ok(Mutation::Applied {
                value: one(&installed.software, ctx).await?,
            })
        })
    }

    fn patch(
        key: PluginKey,
        changes: PluginChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            one(&key.id, ctx).await?;
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.patch.name,
                    &key.id,
                    format!("plugin `{}` would change as given", key.id),
                    "set",
                ));
            }
            if let Some(on) = changes.enabled
                && !db::pool::Db::process().write(|c| db::plugins::set_enabled(c, &key.id, on))?
            {
                return Err(OrcaError::invalid_field(
                    "enabled",
                    format!("plugin `{}` has no enable switch on this system", key.id),
                ));
            }
            if let Some(pin) = &changes.pin {
                let hook = fleet_hook(ctx).ok_or_else(|| {
                    OrcaError::unavailable("pinning a plugin needs the daemon's mesh wiring")
                })?;
                let version = Some(pin.trim()).filter(|v| !v.is_empty());
                hook.set_fleet_pin(&key.id, version, ctx).await?;
            }
            if let Some(version) = changes.version {
                let update = PluginUpdateArgs {
                    version: Some(version),
                    ..Default::default()
                };
                plugin_update(&key.id, update, ctx).await?;
            }
            changed();
            Ok(Mutation::Applied {
                value: one(&key.id, ctx).await?,
            })
        })
    }
}

impl SubResource for PluginUpdates {
    type Of = Plugin;
    type Body = PluginUpdateArgs;
    type Output = PluginUpdateOutput;

    fn post(
        key: PluginKey,
        body: PluginUpdateArgs,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<PluginUpdateOutput>>> {
        Box::pin(async move {
            let value = plugin_update(&key.id, body, ctx).await?;
            changed();
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubResource for PluginDataWrites {
    type Of = Plugin;
    type Body = PluginDataWrite;
    type Output = PluginDataWrite;

    fn post(
        key: PluginKey,
        body: PluginDataWrite,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<PluginDataWrite>>> {
        Box::pin(async move {
            if let Some(value) = &body.value {
                serde_json::from_str::<utils::json::JsonRpcValue>(value)
                    .map_err(|e| OrcaError::invalid_field("value", format!("not JSON: {e}")))?;
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    PluginDataWrites::TOOL.name,
                    Plugin::NAME,
                    &key.id,
                    format!("plugin `{}` data `{}` would be written", key.id, body.key),
                    "set",
                ));
            }
            db::pool::Db::process().write(|c| match &body.value {
                Some(value) => db::plugin_data::set(c, &key.id, &body.key, value),
                None => db::plugin_data::delete(c, &key.id, &body.key).map(drop),
            })?;
            changed();
            Ok(Mutation::Applied { value: body })
        })
    }
}

impl SubList for PluginDataEntries {
    type Of = Plugin;
    type Item = PluginDatum;

    fn list(
        key: PluginKey,
        page: PageParams,
        _ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<PluginDatum>>> {
        Box::pin(async move {
            let rows = db::pool::Db::process().read(|c| db::plugin_data::list(c, &key.id))?;
            let data = rows
                .into_iter()
                .map(|row| PluginDatum {
                    key: row.key,
                    value: row.value,
                    updated_at: row.updated_at,
                })
                .collect();
            Ok(Page::from_slice(data, &page))
        })
    }
}

pub type PluginList = orca::tool_registry::resource::ListTool<Plugin>;

pub type PluginUpdate = orca::tool_registry::resource::SubPostTool<PluginUpdates>;

#[must_use]
pub fn every_plugin() -> contract::resource::Query<Plugin> {
    contract::resource::Query::<Plugin> {
        cursor: None,
        limit: Some(contract::paging::MAX_LIMIT),
        q: None,
        filter: PluginFilter::default(),
        sort: None,
    }
}

#[must_use]
pub fn update_of(
    id: &str,
    body: PluginUpdateArgs,
) -> orca::tool_registry::resource::PostArgs<PluginKey, PluginUpdateArgs> {
    orca::tool_registry::resource::PostArgs {
        key: PluginKey { id: id.to_owned() },
        body,
    }
}

pub fn update_outcome(mutation: Mutation<PluginUpdateOutput>) -> Result<PluginUpdateOutput> {
    match mutation {
        Mutation::Applied { value } => Ok(value),
        Mutation::Plan { .. } | Mutation::Unknown => {
            anyhow::bail!("the plugin update returned no outcome")
        }
    }
}

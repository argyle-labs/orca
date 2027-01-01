use std::collections::HashMap;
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
use utils::id::Id;
use utils::time::Timestamp;

use crate::plugin_manager::{
    CatalogInstall, PluginDetailOutput, PluginLoadError, PluginLoadStatus, PluginUpdateArgs,
    PluginUpdateOutput, catalog_entry, current_plugin_rows, install_from_catalog, plugin_update,
    uninstall,
};

#[orca::object(
    description = "A plugin: its catalog entry joined with what is installed and loaded on this system.",
    filter(name = PluginFilter, description = "Which plugins a list returns."),
    sort(name = PluginSortKey, description = "What a plugin list is ordered by."),
    resource = "plugins",
    verbs(list, get, create, patch, delete, watch),
    sub(updates = PluginUpdates, data = PluginDataWrites),
    sublist(data = PluginDataEntries),
)]
pub struct Plugin {
    pub id: Id,
    #[orca(
        description = "The plugin's name, also the software it manages.",
        filter,
        sort(default),
        search
    )]
    pub name: String,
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

#[orca::object(args, no_default, description = "Address a plugin by id.")]
pub struct PluginKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "lowercase",
    description = "Where a plugin is installed from."
)]
pub enum PluginSource {
    #[orca(description = "The plugin catalog, by entry name.")]
    Catalog,
    #[orca(description = "An `orca-plugin.toml` manifest, by path or as its text.")]
    Manifest,
}

#[orca::object(args, no_default, description = "A plugin to install.")]
pub struct PluginInstall {
    #[arg(long, value_enum)]
    pub source: PluginSource,
    #[arg(long)]
    #[orca(
        description = "`catalog`: the entry name. `manifest`: the manifest's path, or its TOML text."
    )]
    pub from: String,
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

pub const KIND: &str = "plugins";

static CHANGES: LazyLock<broadcast::Sender<()>> = LazyLock::new(|| broadcast::channel(16).0);

pub fn changed() {
    drop(CHANGES.send(()));
}

fn fleet_hook(ctx: &ToolCtx) -> Option<Arc<dyn PluginFleetUpdateHook + Send + Sync>> {
    ctx.service::<Arc<dyn PluginFleetUpdateHook + Send + Sync>>()
        .ok()
}

fn pin_of(name: &str, ctx: &ToolCtx) -> Result<Option<String>> {
    match fleet_hook(ctx) {
        Some(hook) => hook.fleet_pin(name),
        None => Ok(None),
    }
}

fn ids<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<HashMap<String, Id>> {
    db::stable_ids::identified(KIND, names)
}

fn name_of(id: &Id) -> Result<String> {
    db::stable_ids::name_of(KIND, id)?.ok_or_else(|| {
        OrcaError::not_found(format!("no plugin has the id `{id}`"))
            .with_code("plugins.not_found")
            .into()
    })
}

fn manifest_rows() -> Result<Vec<db::plugins::PluginRow>> {
    db::pool::Db::process().read(db::plugins::list)
}

fn update_action(id: &Id) -> contract::Remediation {
    contract::Remediation::Automatic {
        tool: crate::plugin_manager::UPDATE_TOOL.to_owned(),
        args: contract::JsonAny(serde_json::json!({ "id": id })),
    }
}

impl Plugin {
    #[must_use]
    pub fn of(detail: &PluginDetailOutput, id: Id, enabled: bool, pin: Option<String>) -> Self {
        Self {
            id: id.clone(),
            name: detail.name.clone(),
            status: detail.status,
            installed_version: detail.installed_version.clone(),
            tool_count: detail.tools.len(),
            sideloaded: detail.sideloaded,
            enabled,
            pin,
            load_error: detail.load_error.clone(),
            remedy: detail.remedy.clone().map(|mut remedy| {
                if !detail.sideloaded {
                    remedy.actions.insert(0, update_action(&id));
                }
                remedy
            }),
        }
    }

    fn registered(row: &db::plugins::PluginRow, id: Id) -> Self {
        Self {
            id,
            name: row.id.clone(),
            status: PluginLoadStatus::Manifest,
            installed_version: None,
            tool_count: 0,
            sideloaded: true,
            enabled: row.enabled,
            pin: None,
            load_error: None,
            remedy: None,
        }
    }
}

async fn every(ctx: &ToolCtx) -> Result<Vec<Plugin>> {
    let details = current_plugin_rows(ctx).await;
    let (shared, manifests): (Vec<_>, Vec<_>) = manifest_rows()?
        .into_iter()
        .partition(|row| details.iter().any(|d| d.name == row.id));
    let ids = ids(details
        .iter()
        .map(|d| d.name.as_str())
        .chain(manifests.iter().map(|row| row.id.as_str())))?;
    let id_of = |name: &str| {
        ids.get(name)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no id was minted for plugin `{name}`"))
    };
    let mut plugins = Vec::with_capacity(details.len() + manifests.len());
    for detail in &details {
        let enabled = shared
            .iter()
            .find(|row| row.id == detail.name)
            .is_none_or(|row| row.enabled);
        plugins.push(Plugin::of(
            detail,
            id_of(&detail.name)?,
            enabled,
            pin_of(&detail.name, ctx)?,
        ));
    }
    for row in &manifests {
        plugins.push(Plugin::registered(row, id_of(&row.id)?));
    }
    Ok(plugins)
}

async fn named(name: &str, ctx: &ToolCtx) -> Result<Plugin> {
    every(ctx)
        .await?
        .into_iter()
        .find(|plugin| plugin.name == name)
        .ok_or_else(|| {
            OrcaError::not_found(format!("no plugin named `{name}`"))
                .with_code("plugins.not_found")
                .into()
        })
}

async fn one(id: &Id, ctx: &ToolCtx) -> Result<Plugin> {
    named(&name_of(id)?, ctx).await
}

fn planned(tool: &str, plugin: &str, summary: String, action: &str) -> Mutation<Plugin> {
    Mutation::planned(tool, Plugin::NAME, plugin, summary, action)
}

const INLINE_MANIFEST_DIR: &str = "manifests";

fn manifest_path(from: &str, ctx: &ToolCtx) -> Result<String> {
    if !from.contains('\n') {
        return Ok(from.to_owned());
    }
    let dir = crate::plugin_manager::install_dir_in(&ctx.config.app_dir).join(INLINE_MANIFEST_DIR);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.toml", utils::id::new()));
    std::fs::write(&path, from)?;
    Ok(path.to_string_lossy().into_owned())
}

async fn install(draft: &PluginInstall, ctx: &ToolCtx) -> Result<String> {
    match draft.source {
        PluginSource::Catalog => Ok(install_from_catalog(
            CatalogInstall {
                name: &draft.from,
                version: None,
                prereleases: crate::plugin_fetch::Prereleases::default(),
                unsigned: crate::plugin_fetch::Unsigned::default(),
                pinned: &[],
            },
            ctx,
        )
        .await?
        .software),
        PluginSource::Manifest => {
            plugins::install::install_plugin(&manifest_path(&draft.from, ctx)?, None)
        }
    }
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
            if draft.source == PluginSource::Catalog
                && catalog_entry(ctx, &draft.from).await.is_none()
            {
                return Err(OrcaError::invalid_field(
                    "from",
                    format!("`{}` is not in the plugin catalog", draft.from),
                ));
            }
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.create.name,
                    &draft.from,
                    format!("a plugin would be installed from `{}`", draft.from),
                    "create",
                ));
            }
            let name = install(&draft, ctx).await?;
            changed();
            Ok(Mutation::Applied {
                value: named(&name, ctx).await?,
            })
        })
    }

    fn patch(
        key: PluginKey,
        changes: PluginChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let name = one(&key.id, ctx).await?.name;
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.patch.name,
                    &name,
                    format!("plugin `{name}` would change as given"),
                    "set",
                ));
            }
            if let Some(on) = changes.enabled
                && !db::pool::Db::process().write(|c| db::plugins::set_enabled(c, &name, on))?
            {
                return Err(OrcaError::invalid_field(
                    "enabled",
                    format!("plugin `{name}` has no enable switch on this system"),
                ));
            }
            if let Some(pin) = &changes.pin {
                let hook = fleet_hook(ctx).ok_or_else(|| {
                    OrcaError::unavailable("pinning a plugin needs the daemon's mesh wiring")
                })?;
                let version = Some(pin.trim()).filter(|v| !v.is_empty());
                hook.set_fleet_pin(&name, version, ctx).await?;
            }
            if let Some(version) = changes.version {
                let update = PluginUpdateArgs {
                    version: Some(version),
                    ..Default::default()
                };
                plugin_update(&name, update, ctx).await?;
            }
            changed();
            Ok(Mutation::Applied {
                value: named(&name, ctx).await?,
            })
        })
    }

    fn delete(key: PluginKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = one(&key.id, ctx).await?;
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.delete.name,
                    &current.name,
                    format!("plugin `{}` and its data would be removed", current.name),
                    "delete",
                ));
            }
            if current.status == PluginLoadStatus::Manifest {
                plugins::install::remove_plugin(&current.name)?;
            } else {
                uninstall(&current.name, ctx)?;
            }
            db::stable_ids::forget(KIND, &current.name)?;
            changed();
            Ok(Mutation::Applied { value: current })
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
            let value = plugin_update(&name_of(&key.id)?, body, ctx).await?;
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
            let name = name_of(&key.id)?;
            if let Some(value) = &body.value {
                serde_json::from_str::<utils::json::JsonRpcValue>(value)
                    .map_err(|e| OrcaError::invalid_field("value", format!("not JSON: {e}")))?;
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    PluginDataWrites::TOOL.name,
                    Plugin::NAME,
                    &name,
                    format!("plugin `{name}` data `{}` would be written", body.key),
                    "set",
                ));
            }
            db::pool::Db::process().write(|c| match &body.value {
                Some(value) => db::plugin_data::set(c, &name, &body.key, value),
                None => db::plugin_data::delete(c, &name, &body.key).map(drop),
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
            let name = name_of(&key.id)?;
            let rows = db::pool::Db::process().read(|c| db::plugin_data::list(c, &name))?;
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
    id: &Id,
    body: PluginUpdateArgs,
) -> orca::tool_registry::resource::PostArgs<PluginKey, PluginUpdateArgs> {
    orca::tool_registry::resource::PostArgs {
        key: PluginKey { id: id.clone() },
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

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use contract::api::Mutation;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{
    BroadcastChanges, ChangeFeed, Listed, Resource, ResourceDecl, ResourceStore, SubGet,
    SubResource, SubResourceDecl, Watchable,
};
use contract::{OrcaError, ToolCtx};
use system::fleet::PluginFleetUpdateHook;
use tokio::sync::broadcast;
use utils::BoxFuture;
use utils::id::Id;

use crate::plugin_manager::{
    CatalogInstall, PluginAsset, PluginDetailOutput, PluginFileRequest, PluginLoadError,
    PluginLoadStatus, PluginUpdateArgs, PluginUpdateOutput, catalog_entry, current_plugin_rows,
    install_from_catalog, plugin_file, plugin_update, uninstall,
};

#[orca::object(
    description = "A plugin: its catalog entry joined with what is installed and loaded on this system.",
    filter(name = PluginFilter, description = "Which plugins a list returns."),
    sort(name = PluginSortKey, description = "What a plugin list is ordered by."),
    resource = "plugins",
    view(group = Operations, order = 1),
    verbs(list(on_system), get, create, patch, delete, watch),
    sub(updates = PluginUpdates),
    subget(files = PluginFiles),
    on_system(updates, files),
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
    #[orca(
        optional,
        description = "The plugin's settings, shaped by the type it declares."
    )]
    pub settings: Option<contract::JsonAny>,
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
    #[arg(long, value_parser = contract::api::parse_json::<contract::JsonAny>)]
    #[orca(
        optional,
        description = "Replace the plugin's settings; validated against the type it declares."
    )]
    pub settings: Option<contract::JsonAny>,
}

#[derive(Debug, Clone, Copy)]
pub struct PluginUpdates;

#[derive(Debug, Clone, Copy)]
pub struct PluginFiles;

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
    fleet_hook(ctx).map_or_else(|| Ok(None), |hook| hook.fleet_pin(name))
}

fn ids<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<HashMap<String, Id>> {
    db::stable_ids::identified_by_name(KIND, names)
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
        let remedy = detail.remedy.clone().map(|mut remedy| {
            if !detail.sideloaded {
                remedy.actions.insert(0, update_action(&id));
            }
            remedy
        });
        Self {
            id,
            name: detail.name.clone(),
            status: detail.status,
            installed_version: detail.installed_version.clone(),
            tool_count: detail.tools.len(),
            sideloaded: detail.sideloaded,
            enabled,
            pin,
            load_error: detail.load_error.clone(),
            remedy,
            settings: None,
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
            settings: None,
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
    let mut settings = db::plugin_store::all_settings()?;
    for plugin in &mut plugins {
        plugin.settings = settings
            .remove(&plugin.name)
            .map(|s| contract::JsonAny(s.value));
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
            if let Some(settings) = &changes.settings {
                db::plugin_store::PluginStore::of(&name)?.set_settings(&settings.0)?;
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

    fn preview(out: &PluginUpdateOutput) -> Option<ExecutionPlan> {
        let here = (out.update_available && out.rows.is_empty()).then(|| {
            PlannedChange::new(format!("plugins/{}", out.name), "update").with_detail(format!(
                "{} → {}",
                out.installed_version.as_deref().unwrap_or("not installed"),
                out.target_version
            ))
        });
        let elsewhere = out
            .rows
            .iter()
            .filter(|row| row.status == system::fleet::UpdateRowStatus::UpdateAvailable)
            .map(|row| {
                PlannedChange::new(
                    format!("systems/{}/plugins/{}", row.host, row.name),
                    "update",
                )
                .with_detail(format!(
                    "{} → {}",
                    row.installed.as_deref().unwrap_or("not installed"),
                    row.target.as_deref().unwrap_or("latest")
                ))
            });
        let skipped = out
            .errors
            .iter()
            .map(|error| PlannedChange::new("systems", "skip").with_detail(error.clone()));
        let changes: Vec<PlannedChange> =
            here.into_iter().chain(elsewhere).chain(skipped).collect();
        let summary = if changes.is_empty() {
            format!("`{}` has no update to install", out.name)
        } else {
            format!("`{}` would be updated as listed", out.name)
        };
        Some(
            ExecutionPlan::generic(Self::TOOL.name, contract::JsonAny::default())
                .detailed(summary, changes),
        )
    }

    fn post(
        key: PluginKey,
        body: PluginUpdateArgs,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<PluginUpdateOutput>>> {
        Box::pin(async move {
            let value = plugin_update(&name_of(&key.id)?, body, ctx).await?;
            if !ctx.dry_run() {
                changed();
            }
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubGet for PluginFiles {
    type Of = Plugin;
    type Query = PluginFileRequest;
    type Output = PluginAsset;

    fn get(
        key: PluginKey,
        query: PluginFileRequest,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<PluginAsset>> {
        Box::pin(plugin_file(key.id, query, ctx))
    }
}

pub type PluginList = orca::tool_registry::resource::ListTool<Plugin>;

pub type PluginFileFetch = orca::tool_registry::resource::SubGetTool<PluginFiles>;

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

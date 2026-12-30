use anyhow::Result;
use derive_tool::orca_tool;
use system::system_id::SystemId;

use crate::update_pin::{FLEET_SCOPE, PinStore, list_query, scope_of};

const PLUGIN_PINS: PinStore = PinStore {
    noun: "plugin_update_pin",
};
const SCOPE_SEPARATOR: char = '@';

#[derive::orca_struct(verbatim, no_clone)]
pub struct PluginPin {
    #[orca(description = "The pinned plugin's name.")]
    pub plugin: String,
    #[orca(description = "`fleet` for the fleet-wide pin, otherwise the pinned system's id.")]
    pub scope: String,
    #[orca(description = "The version the plugin is held at.")]
    pub version: String,
}

#[derive::orca_struct(no_clone)]
pub struct PluginPins {
    pub pins: Vec<PluginPin>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none, description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct PluginPinSetArgs {
    #[arg(value_name = "PLUGIN")]
    #[orca(description = "Plugin to hold.")]
    pub plugin: String,
    #[arg(value_name = "VERSION")]
    #[orca(description = "Version to hold at (semver, leading `v` optional).")]
    pub version: String,
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "System to pin it on. Omit to pin it on every system.")]
    pub id: Option<SystemId>,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct PluginPinClearArgs {
    #[arg(value_name = "PLUGIN")]
    #[orca(description = "Plugin whose pin to clear.")]
    pub plugin: String,
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "System whose pin to clear. Omit to clear the fleet-wide pin.")]
    pub id: Option<SystemId>,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct PluginPinListArgs {
    #[orca(optional)]
    #[arg(value_name = "PLUGIN")]
    #[orca(description = "Only this plugin's pins.")]
    pub plugin: Option<String>,
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Only pins on this system, or fleet-wide.")]
    pub id: Option<SystemId>,
    #[arg(long)]
    #[orca(description = "Only pins whose plugin, scope or version contains this text.")]
    pub search: Option<String>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive(Debug, Default)]
pub struct HeldPlugins(Vec<PluginPin>);

impl HeldPlugins {
    pub fn load() -> Result<Self> {
        let pins = PLUGIN_PINS
            .held()?
            .into_iter()
            .filter_map(|p| {
                let (plugin, scope) = p.scope.split_once(SCOPE_SEPARATOR)?;
                Some(PluginPin {
                    plugin: plugin.to_owned(),
                    scope: scope.to_owned(),
                    version: p.version,
                })
            })
            .collect();
        Ok(Self(pins))
    }

    #[must_use]
    pub fn of(&self, plugin: &str, system_id: &str) -> Option<&str> {
        let held = |scope: &str| {
            self.0
                .iter()
                .find(|p| p.plugin == plugin && p.scope.eq_ignore_ascii_case(scope))
        };
        held(system_id)
            .or_else(|| held(FLEET_SCOPE))
            .map(|p| p.version.as_str())
    }
}

fn pin_name(plugin: &str, id: Option<&SystemId>) -> Result<String> {
    if !system_plugins::plugin_discovery::is_allowed_plugin_id(plugin) {
        return Err(crate::commands::invalid_args(format!(
            "`{plugin}` is not a valid plugin name"
        )));
    }
    Ok(format!("{plugin}{SCOPE_SEPARATOR}{}", scope_of(id)))
}

async fn known_pin_name(
    plugin: &str,
    id: Option<&SystemId>,
    ctx: &contract::ToolCtx,
) -> Result<String> {
    let name = pin_name(plugin, id)?;
    if !system_plugins::plugin_manager::is_known_plugin(ctx, plugin).await {
        return Err(crate::commands::invalid_args(format!(
            "no plugin named `{plugin}` is in the catalog or installed here"
        )));
    }
    Ok(name)
}

fn listed(held: HeldPlugins, args: PluginPinListArgs) -> PluginPins {
    let scope = args.id.map(|id| id.to_string());
    let pins: Vec<PluginPin> = held
        .0
        .into_iter()
        .filter(|p| args.plugin.as_deref().is_none_or(|want| p.plugin == want))
        .filter(|p| {
            scope
                .as_deref()
                .is_none_or(|id| p.scope == FLEET_SCOPE || p.scope.eq_ignore_ascii_case(id))
        })
        .collect();
    let page = list_query(args.search, args.limit, args.cursor).apply(pins, |p| {
        [p.plugin.as_str(), p.scope.as_str(), p.version.as_str()]
    });
    PluginPins {
        pins: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    }
}

#[orca_tool(
    id = "019f6a52-3c1e-7b4d-9a2f-5e8c0d1b7a41",
    domain = "plugin",
    verb = "update.pin.set",
    description = "Hold a plugin at one version on one system, or on every system. A pinned plugin is skipped by unpinned `plugin.update` runs and by auto-update. The pin is replicated to every system."
)]
pub(crate) async fn plugin_pin_set(
    args: PluginPinSetArgs,
    ctx: &contract::ToolCtx,
) -> Result<PluginPins> {
    let id = args.id.as_ref();
    PLUGIN_PINS.set(
        &known_pin_name(&args.plugin, id, ctx).await?,
        &args.version,
        id,
    )?;
    Ok(listed(HeldPlugins::load()?, PluginPinListArgs::default()))
}

#[orca_tool(
    id = "019f6a52-3c1e-7b4d-9a2f-5e8c0d1b7a42",
    domain = "plugin",
    verb = "update.pin.clear",
    description = "Release a pin set by `plugin.update.pin.set`, fleet-wide or for one system, so unpinned updates and auto-update reach the plugin again."
)]
pub(crate) fn plugin_pin_clear(
    args: PluginPinClearArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PluginPins> {
    let PluginPinClearArgs { plugin, id } = args;
    PLUGIN_PINS.clear(&pin_name(&plugin, id.as_ref())?, id.as_ref())?;
    Ok(listed(HeldPlugins::load()?, PluginPinListArgs::default()))
}

#[orca_tool(
    id = "019f6a52-3c1e-7b4d-9a2f-5e8c0d1b7a43",
    domain = "plugin",
    verb = "update.pin.list",
    description = "List the active plugin version pins, fleet-wide and per system."
)]
pub(crate) fn plugin_pin_list(
    args: PluginPinListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PluginPins> {
    Ok(listed(HeldPlugins::load()?, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &str = "019f0000-0000-7000-8000-0000000000d1";

    async fn in_scratch_db<T>(run: impl AsyncFnOnce(&contract::ToolCtx) -> T) -> T {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            tmp.path(),
        )));
        ctx.register_service(system_plugins::plugin_manager::PluginCatalog::seeded(
            ["unraid", "plex"]
                .into_iter()
                .filter_map(system_plugins::plugin_discovery::synthesized_entry)
                .collect(),
        ));
        db::with_db_path(tmp.path().join("orca.db"), async {
            db::pool::Db::process()
                .write(|c| db::settings::set(c, db::config_store::LOCAL_SYSTEM_ID_SETTING, SYSTEM))
                .expect("seed local id");
            run(&ctx).await
        })
        .await
    }

    async fn set(
        plugin: &str,
        version: &str,
        id: Option<&str>,
        ctx: &contract::ToolCtx,
    ) -> Result<PluginPins> {
        plugin_pin_set(
            PluginPinSetArgs {
                plugin: plugin.into(),
                version: version.into(),
                id: id.map(|i| i.parse().expect("system id")),
            },
            ctx,
        )
        .await
    }

    fn rows(list: &PluginPins) -> Vec<(&str, &str, &str)> {
        list.pins
            .iter()
            .map(|p| (p.plugin.as_str(), p.scope.as_str(), p.version.as_str()))
            .collect()
    }

    #[tokio::test]
    async fn a_system_pin_overrides_the_fleet_pin_for_that_plugin_only() {
        in_scratch_db(async |ctx| {
            set("unraid", "0.1.8", None, ctx).await.unwrap();
            set("unraid", "0.1.7", Some(SYSTEM), ctx).await.unwrap();
            set("plex", "1.0.0", None, ctx).await.unwrap();
            let held = HeldPlugins::load().unwrap();
            assert_eq!(held.of("unraid", SYSTEM), Some("v0.1.7"));
            assert_eq!(
                held.of("unraid", "019f0000-0000-7000-8000-0000000000d2"),
                Some("v0.1.8")
            );
            assert_eq!(held.of("nfs", SYSTEM), None);

            let only_unraid = plugin_pin_list(
                PluginPinListArgs {
                    plugin: Some("unraid".into()),
                    ..Default::default()
                },
                ctx,
            )
            .unwrap();
            assert_eq!(
                rows(&only_unraid),
                [("unraid", SYSTEM, "v0.1.7"), ("unraid", "fleet", "v0.1.8")]
            );

            let cleared = plugin_pin_clear(
                PluginPinClearArgs {
                    plugin: "unraid".into(),
                    id: Some(SYSTEM.parse().unwrap()),
                },
                ctx,
            )
            .unwrap();
            assert_eq!(
                rows(&cleared),
                [("plex", "fleet", "v1.0.0"), ("unraid", "fleet", "v0.1.8")]
            );
            assert_eq!(
                HeldPlugins::load().unwrap().of("unraid", SYSTEM),
                Some("v0.1.8")
            );
        })
        .await;
    }

    #[tokio::test]
    async fn bad_plugin_names_and_versions_are_refused_with_a_code() {
        in_scratch_db(async |ctx| {
            for err in [
                set("Not/A Plugin", "1.0.0", None, ctx)
                    .await
                    .expect_err("bad name"),
                set("unraid", "latest", None, ctx)
                    .await
                    .expect_err("bad version"),
                set("jellyfin", "1.0.0", None, ctx)
                    .await
                    .expect_err("unknown plugin"),
            ] {
                let code = err
                    .downcast_ref::<contract::OrcaError>()
                    .and_then(|e| e.code.as_deref());
                assert_eq!(code, Some("args.invalid"), "{err}");
            }
        })
        .await;
    }
}

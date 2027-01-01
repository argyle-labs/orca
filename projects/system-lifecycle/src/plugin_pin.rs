use anyhow::Result;
use system::system_id::SystemId;

use crate::update_pin::{FLEET_SCOPE, PinStore, scope_of};

const PLUGIN_PINS: PinStore = PinStore {
    noun: "plugin_update_pin",
};
const SCOPE_SEPARATOR: char = '@';

#[orca::object(verbatim, no_clone)]
pub struct PluginPin {
    #[orca(description = "The pinned plugin's name.")]
    pub plugin: String,
    #[orca(description = "`fleet` for the fleet-wide pin, otherwise the pinned system's id.")]
    pub scope: String,
    #[orca(description = "The version the plugin is held at.")]
    pub version: String,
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

pub async fn set_plugin_pin(
    plugin: &str,
    version: &str,
    id: Option<&SystemId>,
    ctx: &contract::ToolCtx,
) -> Result<()> {
    PLUGIN_PINS.set(&known_pin_name(plugin, id, ctx).await?, version, id)
}

pub fn clear_plugin_pin(plugin: &str, id: Option<&SystemId>) -> Result<()> {
    PLUGIN_PINS.clear(&pin_name(plugin, id)?, id)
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
                .write(|c| {
                    ::settings::set_in(db::table::Tx::on(c), ::settings::LOCAL_SYSTEM_ID, SYSTEM)
                })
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
    ) -> Result<()> {
        let id: Option<SystemId> = id.map(|i| i.parse().expect("system id"));
        set_plugin_pin(plugin, version, id.as_ref(), ctx).await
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

            clear_plugin_pin("unraid", Some(&SYSTEM.parse().unwrap())).unwrap();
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

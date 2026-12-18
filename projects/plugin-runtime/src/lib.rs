use plugin_toolkit::anyhow::Result;
use plugin_toolkit::plugin::Plugin;
use plugin_toolkit::serve::PluginSpec;

pub fn serve(plugin: Plugin) -> Result<()> {
    utils::capabilities::clear_inherited_ambient();
    plugin.serve(&tool_registry::INVENTORY_DISPATCHER)
}

#[must_use]
pub fn into_spec(plugin: Plugin) -> PluginSpec {
    plugin.into_spec(&tool_registry::INVENTORY_DISPATCHER)
}

pub fn manifest_for(prefix: &str) -> Result<String> {
    plugin_toolkit::tool_manifest::manifest_for(&tool_registry::INVENTORY_DISPATCHER, prefix)
}

pub fn manifest_for_prefixes(prefixes: &[&str]) -> Result<String> {
    plugin_toolkit::tool_manifest::manifest_for_prefixes(
        &tool_registry::INVENTORY_DISPATCHER,
        prefixes,
    )
}

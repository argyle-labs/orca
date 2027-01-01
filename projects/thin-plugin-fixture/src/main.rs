plugin_toolkit::instrument::bootstrap!();

use plugin_toolkit::plugin::PluginServer;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    PluginServer::named("thin-plugin-fixture", plugin_toolkit::plugin_version!()).serve()
}

plugin_toolkit::instrument::bootstrap!();

use plugin_toolkit::plugin::Plugin;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    Plugin::named("thin-plugin-fixture", plugin_toolkit::plugin_version!()).serve()
}

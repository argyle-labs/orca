use contract::plugin_instrument;

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct ProfileArgs {
    #[arg(value_name = "PLUGIN")]
    #[orca(description = "Plugin to profile (its `target_software`, e.g. `docker`).")]
    pub plugin: String,
    #[arg(long)]
    #[orca(
        description = "Turn profiling OFF for the plugin instead of on. The plugin runs stock again after its next respawn."
    )]
    pub off: bool,
}

#[orca::object(no_clone)]
pub struct ProfileOutput {
    #[orca(description = "The plugin the flag was set for.")]
    pub plugin: String,
    #[orca(description = "Whether instrumentation is now enabled for the plugin.")]
    pub enabled: bool,
    #[orca(
        description = "Directory heap-profile dumps land in once the plugin respawns with profiling active. `None` if no state dir could be resolved."
    )]
    pub prof_dir: Option<String>,
    #[orca(
        description = "Whether this call respawned the plugin. Currently always `false` — the operator restarts the plugin to activate (toggle+restart contract)."
    )]
    pub respawned: bool,
    #[orca(description = "Human-readable next step + the `jeprof` collect/diff recipe.")]
    pub recipe: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx() -> contract::ToolCtx {
        contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::isolated()))
    }
}

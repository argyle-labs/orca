use contract::config::{Config, LOCAL_USER};
use std::path::PathBuf;

#[must_use]
pub fn agent_search_dirs(config: &Config) -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(1);
    if let Some(profile_dir) = active_profile_agents_dir(config) {
        dirs.push(profile_dir);
    }
    dirs
}

#[must_use]
pub fn load_agent_prompt(name: &str, config: &Config) -> Option<String> {
    let dirs = agent_search_dirs(config);
    let refs: Vec<&std::path::Path> = dirs.iter().map(PathBuf::as_path).collect();
    crate::embedded::load_agent_prompt_from_dirs(name, &refs)
}

#[must_use]
pub fn load_agent_field(name: &str, config: &Config, field: &str) -> Option<String> {
    let dirs = agent_search_dirs(config);
    let refs: Vec<&std::path::Path> = dirs.iter().map(PathBuf::as_path).collect();
    let raw = crate::embedded::load_agent_raw_from_dirs(name, &refs)?;
    crate::embedded::frontmatter_field_from_str(&raw, field).filter(|v| !v.is_empty())
}

fn active_profile_agents_dir(config: &Config) -> Option<PathBuf> {
    let mgr = namespace::NamespaceManager::from_config(config);
    let active = db::with_thread_db_path(&config.db_path, || {
        Ok(mgr.resolve_active(LOCAL_USER)?)
    })
    .ok()
    .flatten()?;
    Some(active.agents_dir())
}

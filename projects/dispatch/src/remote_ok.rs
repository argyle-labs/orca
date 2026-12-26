use std::collections::HashSet;
use std::sync::OnceLock;

static LOCAL_ONLY: OnceLock<HashSet<&'static str>> = OnceLock::new();

pub fn install(local_only: impl IntoIterator<Item = &'static str>) {
    let set: HashSet<&'static str> = local_only.into_iter().collect();
    LOCAL_ONLY.set(set).ok();
}

pub fn is_allowed(tool: &str) -> bool {
    !LOCAL_ONLY.get().is_some_and(|s| s.contains(tool))
        && !crate::tool_roles::is_plugin_local_only(tool)
}

pub fn snapshot_local_only() -> Vec<&'static str> {
    LOCAL_ONLY
        .get()
        .map(|s| s.iter().copied().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_allow_with_local_only_denylist() {
        assert!(is_allowed("system.detail"));
        assert!(is_allowed("proxmox.cluster_list"));
        assert_eq!(snapshot_local_only(), Vec::<&str>::new());

        install(["system.dev_enable", "system.dev_disable"]);

        assert!(!is_allowed("system.dev_enable"));
        assert!(!is_allowed("system.dev_disable"));
        assert!(is_allowed("system.detail"));
        assert!(is_allowed("proxmox.cluster_list"));
        assert!(is_allowed("some.brand_new.plugin_tool"));

        let mut snap = snapshot_local_only();
        snap.sort_unstable();
        assert_eq!(snap, vec!["system.dev_disable", "system.dev_enable"]);

        install(["never_added"]);
        assert!(is_allowed("never_added"));
    }
}

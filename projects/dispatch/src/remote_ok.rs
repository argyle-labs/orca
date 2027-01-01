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
        assert!(is_allowed("systems.get"));
        assert!(is_allowed("proxmox.cluster_list"));
        assert_eq!(snapshot_local_only(), Vec::<&str>::new());

        install(["systems.create", "systems.delete"]);

        assert!(!is_allowed("systems.create"));
        assert!(!is_allowed("systems.delete"));
        assert!(is_allowed("systems.get"));
        assert!(is_allowed("proxmox.cluster_list"));
        assert!(is_allowed("some.brand_new.plugin_tool"));

        let mut snap = snapshot_local_only();
        snap.sort_unstable();
        assert_eq!(snap, vec!["systems.create", "systems.delete"]);

        install(["never_added"]);
        assert!(is_allowed("never_added"));
    }
}

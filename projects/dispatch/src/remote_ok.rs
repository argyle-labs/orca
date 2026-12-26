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

/// Snapshot of the currently-denied (`local_only`) names for introspection.
pub fn snapshot_local_only() -> Vec<&'static str> {
    LOCAL_ONLY
        .get()
        .map(|s| s.iter().copied().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The denylist is a process-wide OnceLock — all behavior lives in one test
    // so the uninstalled-state and first-call-wins assertions are observable
    // regardless of test-runner process model.
    #[test]
    fn default_allow_with_local_only_denylist() {
        // Before install: everything is allowed (default REMOTE_OK).
        assert!(is_allowed("system.detail"));
        assert!(is_allowed("proxmox.cluster_list"));
        assert_eq!(snapshot_local_only(), Vec::<&str>::new());

        // Install a denylist of local_only opt-outs.
        install(["system.dev_enable", "system.dev_disable"]);

        // Denylisted tools are refused; everything else — core, plugin,
        // never-seen — stays allowed by default.
        assert!(!is_allowed("system.dev_enable"));
        assert!(!is_allowed("system.dev_disable"));
        assert!(is_allowed("system.detail"));
        assert!(is_allowed("proxmox.cluster_list"));
        assert!(is_allowed("some.brand_new.plugin_tool"));

        let mut snap = snapshot_local_only();
        snap.sort_unstable();
        assert_eq!(snap, vec!["system.dev_disable", "system.dev_enable"]);

        // First call wins — later installs are no-ops.
        install(["never_added"]);
        assert!(is_allowed("never_added"));
    }
}

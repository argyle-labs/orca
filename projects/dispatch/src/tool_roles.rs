use std::collections::{HashMap, HashSet};
use std::sync::{OnceLock, RwLock};

static ROLES: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
static MUTATIONS: OnceLock<HashSet<&'static str>> = OnceLock::new();
static SECOND_FACTOR: OnceLock<HashSet<&'static str>> = OnceLock::new();
/// Plugin tools, installed at plugin load and removed at unload. The static
/// tables are link-time and frozen; plugins come and go at runtime.
static PLUGIN_TOOLS: RwLock<Option<HashMap<String, PluginToolPolicy>>> = RwLock::new(None);

pub use plugin_abi::{ToolFlag, ToolRole};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolicyFlag {
    ExecuteGated,
    DryRunAware,
    DataMutation,
    LocalOnly,
    ToolCallable,
    RemoteAdmin,
    Sensitive,
}

impl PolicyFlag {
    const fn bit(self) -> u8 {
        match self {
            Self::ExecuteGated => 1,
            Self::DryRunAware => 1 << 1,
            Self::DataMutation => 1 << 2,
            Self::LocalOnly => 1 << 3,
            Self::ToolCallable => 1 << 4,
            Self::RemoteAdmin => 1 << 5,
            Self::Sensitive => 1 << 6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginToolPolicy {
    pub role: &'static str,
    flags: u8,
}

impl PluginToolPolicy {
    #[must_use]
    pub const fn from_manifest(role: ToolRole) -> Self {
        Self {
            role: role.as_str(),
            flags: 0,
        }
    }

    #[must_use]
    pub fn from_flags(role: ToolRole, flags: &[ToolFlag]) -> Self {
        let has = |flag| flags.contains(&flag);
        Self::from_manifest(role)
            .execute_gated(!has(ToolFlag::Ungated))
            .data_mutation(has(ToolFlag::DataMutation))
            .local_only(!has(ToolFlag::RemoteDispatchable))
            .tool_callable(has(ToolFlag::ToolCallable))
            .remote_admin(has(ToolFlag::RemoteAdmin))
            .sensitive(has(ToolFlag::Sensitive))
            .dry_run_aware(has(ToolFlag::DryRunAware))
    }

    const fn with(mut self, flag: PolicyFlag, on: bool) -> Self {
        if on {
            self.flags |= flag.bit();
        } else {
            self.flags &= !flag.bit();
        }
        self
    }

    const fn has(self, flag: PolicyFlag) -> bool {
        self.flags & flag.bit() != 0
    }

    #[must_use]
    pub const fn execute_gated(self, execute_gated: bool) -> Self {
        self.with(PolicyFlag::ExecuteGated, execute_gated)
    }

    #[must_use]
    pub const fn data_mutation(self, data_mutation: bool) -> Self {
        self.with(PolicyFlag::DataMutation, data_mutation)
    }

    #[must_use]
    pub const fn local_only(self, local_only: bool) -> Self {
        self.with(PolicyFlag::LocalOnly, local_only)
    }

    #[must_use]
    pub const fn tool_callable(self, tool_callable: bool) -> Self {
        self.with(PolicyFlag::ToolCallable, tool_callable)
    }

    #[must_use]
    pub const fn remote_admin(self, remote_admin: bool) -> Self {
        self.with(PolicyFlag::RemoteAdmin, remote_admin)
    }

    #[must_use]
    pub const fn sensitive(self, sensitive: bool) -> Self {
        self.with(PolicyFlag::Sensitive, sensitive)
    }

    #[must_use]
    pub fn dry_run_aware(mut self, dry_run_aware: bool) -> Self {
        if dry_run_aware && matches!(self.role, "any" | "read") {
            self.role = ToolRole::Admin.as_str();
        }
        self.with(PolicyFlag::DryRunAware, dry_run_aware)
    }

    #[must_use]
    pub const fn is_execute_gated(self) -> bool {
        self.has(PolicyFlag::ExecuteGated)
    }

    #[must_use]
    pub const fn is_dry_run_aware(self) -> bool {
        self.has(PolicyFlag::DryRunAware)
    }

    #[must_use]
    pub const fn is_data_mutation(self) -> bool {
        self.has(PolicyFlag::DataMutation)
    }

    #[must_use]
    pub const fn is_local_only(self) -> bool {
        self.has(PolicyFlag::LocalOnly)
    }

    #[must_use]
    pub const fn is_tool_callable(self) -> bool {
        self.has(PolicyFlag::ToolCallable)
    }

    #[must_use]
    pub const fn is_remote_admin(self) -> bool {
        self.has(PolicyFlag::RemoteAdmin)
    }

    #[must_use]
    pub const fn is_sensitive(self) -> bool {
        self.has(PolicyFlag::Sensitive)
    }

    #[must_use]
    pub fn read_unconfirmed(self) -> bool {
        self.role == ToolRole::Any.as_str() && !self.is_execute_gated() && self.is_data_mutation()
    }
}

/// Install the policies of one plugin's tools, replacing any previous entry
/// under the same name.
pub fn install_plugin_tools(entries: impl IntoIterator<Item = (String, PluginToolPolicy)>) {
    let mut guard = PLUGIN_TOOLS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.get_or_insert_with(HashMap::new).extend(entries);
}

/// Drop the policies of unloaded plugin tools.
pub fn remove_plugin_tools<'a>(names: impl IntoIterator<Item = &'a str>) {
    let mut guard = PLUGIN_TOOLS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(map) = guard.as_mut() {
        for n in names {
            map.remove(n);
        }
    }
}

/// True if a loaded plugin declared `tool` local-only.
#[must_use]
pub fn is_plugin_local_only(tool: &str) -> bool {
    plugin_policy(tool).is_some_and(PluginToolPolicy::is_local_only)
}

fn plugin_policy(tool: &str) -> Option<PluginToolPolicy> {
    PLUGIN_TOOLS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(|m| m.get(tool).copied())
}

/// Whether a loaded plugin declared `tool` execute-gated, i.e. its own gate
/// plans on `dryRun` instead of applying.
#[must_use]
pub fn plugin_execute_gated(tool: &str) -> bool {
    plugin_policy(tool).is_some_and(PluginToolPolicy::is_execute_gated)
}

#[must_use]
pub fn plugin_dry_run_aware(tool: &str) -> bool {
    plugin_policy(tool).is_some_and(PluginToolPolicy::is_dry_run_aware)
}

#[must_use]
pub fn plugin_dry_run_ok(tool: &str) -> bool {
    plugin_policy(tool).is_some_and(|p| p.is_execute_gated() || p.is_dry_run_aware())
}

#[must_use]
pub fn is_tool_callable(tool: &str) -> bool {
    crate::registry::tool_callable(tool)
        || plugin_policy(tool).is_some_and(PluginToolPolicy::is_tool_callable)
}

/// Whether a loaded plugin's `any` tool lacks an explicit read declaration.
#[must_use]
pub fn plugin_read_unconfirmed(tool: &str) -> bool {
    plugin_policy(tool).is_some_and(PluginToolPolicy::read_unconfirmed)
}

/// Install the lookup. Idempotent — first call wins; subsequent calls are
/// no-ops. Matches the registry's single-instance lifecycle.
pub fn install(pairs: impl IntoIterator<Item = (&'static str, &'static str)>) {
    let map: HashMap<&'static str, &'static str> = pairs.into_iter().collect();
    ROLES.set(map).ok();
}

/// Install the data-mutation lookup. Idempotent — first call wins. Populated
/// once at startup from `dispatch::data_mutation_names`, sibling to [`install`].
pub fn install_mutations(names: impl IntoIterator<Item = &'static str>) {
    let set: HashSet<&'static str> = names.into_iter().collect();
    MUTATIONS.set(set).ok();
}

pub fn is_data_mutation(tool: &str) -> bool {
    MUTATIONS.get().is_some_and(|s| s.contains(tool))
        || plugin_policy(tool).is_some_and(PluginToolPolicy::is_data_mutation)
        || crate::unit_surface::unit_policy(tool).is_some_and(|(_, m)| m)
}

/// Install the second-factor lookup. Idempotent — first call wins. Populated
/// once at startup from `dispatch::second_factor_names`, sibling to
/// [`install_mutations`].
pub fn install_second_factor(names: impl IntoIterator<Item = &'static str>) {
    let set: HashSet<&'static str> = names.into_iter().collect();
    SECOND_FACTOR.set(set).ok();
}

pub fn requires_fresh_second_factor(tool: &str) -> bool {
    SECOND_FACTOR.get().is_some_and(|s| s.contains(tool))
}

#[must_use]
pub fn required_role(tool: &str) -> &'static str {
    known_role(tool).unwrap_or("any")
}

pub fn required_role_with(tool: &str, plugin_owns: impl Fn(&str) -> bool) -> &'static str {
    known_role_with(tool, plugin_owns).unwrap_or("any")
}

pub fn known_role(tool: &str) -> Option<&'static str> {
    known_role_with(tool, crate::registry::dynamic_owns)
}

#[must_use]
pub fn admission_role(tool: &str) -> Option<&'static str> {
    if crate::registry::owner_scope(tool).is_some() {
        return Some("read");
    }
    known_role(tool)
}

fn known_role_with(tool: &str, plugin_owns: impl Fn(&str) -> bool) -> Option<&'static str> {
    ROLES
        .get()
        .and_then(|m| m.get(tool).copied())
        .or_else(|| plugin_policy(tool).map(|p| p.role))
        .or_else(|| crate::unit_surface::unit_policy(tool).map(|(role, _)| role))
        // Routable without an installed entry: the static table before
        // `install`, the fixed surfaces' `any` reads (only their admin pairs
        // are installed), and a loaded plugin tool with no installed policy,
        // which fails closed to admin.
        .or_else(|| crate::registry::required_role(tool))
        .or_else(|| fixed_surface_role(tool))
        .or_else(|| plugin_owns(tool).then_some("admin"))
        .or_else(|| crate::peer_tools::role(tool))
}

fn fixed_surface_role(tool: &str) -> Option<&'static str> {
    use crate::{diagnostics_surface as diag, ups_surface as ups};
    let pairs = if diag::diagnostics_owns(tool) {
        diag::diagnostics_role_pairs()
    } else if ups::ups_owns(tool) {
        ups::ups_role_pairs()
    } else if crate::tunnel_surface::tunnel_owns(tool) {
        crate::tunnel_surface::tunnel_role_pairs()
    } else if crate::vpn_surface::vpn_owns(tool) {
        crate::vpn_surface::vpn_role_pairs()
    } else {
        return None;
    };
    Some(
        pairs
            .into_iter()
            .find_map(|(n, r)| (n == tool).then_some(r))
            .unwrap_or("any"),
    )
}

#[must_use]
pub fn is_remote_admin_safe(tool: &str) -> bool {
    crate::registry::remote_admin(tool)
        || plugin_policy(tool).is_some_and(PluginToolPolicy::is_remote_admin)
}

#[must_use]
pub fn is_custody(tool: &str) -> bool {
    !is_remote_admin_safe(tool)
}

pub use contract::roles::{effective_role, role_rank, satisfies};

pub use tool_registry::{CallerGrant, ToolRequirement, authorize, second_factor_missing};

#[cfg(test)]
mod tests {
    use super::*;

    // `install` writes to a process-global OnceLock and is shared across the
    // whole test binary, so we exercise its semantics through the public
    // accessors without re-installing in every test.

    #[test]
    fn role_rank_orders_the_four_tiers_above_any() {
        let ranks: Vec<u8> = ["any", "read-only", "user", "admin", "super-admin"]
            .into_iter()
            .map(role_rank)
            .collect();
        assert_eq!(ranks, [0, 1, 2, 3, 4]);
        assert_eq!(role_rank("read"), role_rank("read-only"));
        assert_eq!(role_rank("member"), role_rank("user"));
        assert_eq!(role_rank("bogus"), 0);
    }

    #[test]
    fn an_ungated_any_tool_that_mutates_is_unconfirmed() {
        let p = |eg, dm| {
            PluginToolPolicy::from_manifest(ToolRole::Any)
                .execute_gated(eg)
                .data_mutation(dm)
        };
        assert!(p(false, true).read_unconfirmed());
        assert!(!p(false, false).read_unconfirmed());
        assert!(!p(true, true).read_unconfirmed());
        assert!(
            !PluginToolPolicy::from_manifest(ToolRole::Admin)
                .data_mutation(true)
                .read_unconfirmed()
        );
    }

    #[test]
    fn satisfies_any_requirement_passes_every_caller() {
        assert!(satisfies("admin", "any"));
        assert!(satisfies("member", "any"));
        assert!(satisfies("", "any"));
    }

    #[test]
    fn second_factor_ok_is_independent_of_role() {
        let mut ctx = tool_registry::test_ctx();
        assert!(second_factor_missing(true, &ctx));
        assert!(!second_factor_missing(false, &ctx));
        ctx.set_second_factor(true);
        assert!(!second_factor_missing(true, &ctx));
    }

    #[test]
    fn super_admin_requirement_refuses_admin() {
        assert!(satisfies("super-admin", "super-admin"));
        assert!(!satisfies("admin", "super-admin"));
        assert!(!satisfies("member", "super-admin"));
    }

    #[test]
    fn satisfies_admin_requirement_passes_admin_and_super_admin() {
        assert!(satisfies("admin", "admin"));
        assert!(satisfies("super-admin", "admin"));
        assert!(!satisfies("member", "admin"));
        assert!(!satisfies("", "admin"));
    }

    #[test]
    fn satisfies_read_requirement_passes_read_and_above() {
        assert!(satisfies("admin", "read"));
        assert!(satisfies("read", "read"));
        assert!(satisfies("read-only", "read"));
        assert!(satisfies("member", "read"));
        assert!(!satisfies("any", "read"));
        assert!(!satisfies("", "read"));
    }

    #[test]
    fn authorize_admin_passes_everything() {
        assert!(authorize(
            CallerGrant::new("admin", false),
            ToolRequirement::new("admin", true)
        ));
        assert!(authorize(
            CallerGrant::new("admin", false),
            ToolRequirement::new("admin", false)
        ));
        assert!(authorize(
            CallerGrant::new("admin", false),
            ToolRequirement::new("read", false)
        ));
    }

    #[test]
    fn authorize_role_satisfied_without_opt_in() {
        assert!(authorize(
            CallerGrant::new("read", false),
            ToolRequirement::new("read", false)
        ));
        assert!(authorize(
            CallerGrant::new("member", false),
            ToolRequirement::new("any", false)
        ));
    }

    #[test]
    fn authorize_opt_in_unlocks_data_mutation_for_non_admin() {
        // read/member + can_mutate may run an admin-gated DATA MUTATION.
        assert!(authorize(
            CallerGrant::new("read", true),
            ToolRequirement::new("admin", true)
        ));
        assert!(authorize(
            CallerGrant::new("member", true),
            ToolRequirement::new("admin", true)
        ));
    }

    #[test]
    fn authorize_opt_in_never_unlocks_control_plane_admin() {
        // Same opt-in, but the tool is NOT a data mutation → still denied.
        assert!(!authorize(
            CallerGrant::new("read", true),
            ToolRequirement::new("admin", false)
        ));
        assert!(!authorize(
            CallerGrant::new("member", true),
            ToolRequirement::new("admin", false)
        ));
    }

    #[test]
    fn authorize_opt_in_requires_authenticated_identity() {
        // A data mutation, opted in, but no real identity → denied.
        assert!(!authorize(
            CallerGrant::new("", true),
            ToolRequirement::new("admin", true)
        ));
        assert!(!authorize(
            CallerGrant::new("any", true),
            ToolRequirement::new("admin", true)
        ));
    }

    #[test]
    fn authorize_without_opt_in_denies_non_admin_mutation() {
        assert!(!authorize(
            CallerGrant::new("read", false),
            ToolRequirement::new("admin", true)
        ));
        assert!(!authorize(
            CallerGrant::new("member", false),
            ToolRequirement::new("admin", true)
        ));
    }

    #[test]
    fn satisfies_unknown_requirement_fails_closed() {
        assert!(!satisfies("admin", "wizard"));
        assert!(!satisfies("member", ""));
    }

    #[test]
    fn required_role_for_unknown_tool_is_any_when_uninstalled_or_missing() {
        // Either we ran before `install` (uninstalled path) or after (installed
        // path with no entry for this name). Either way, unknown names map to
        // "any" so the gate falls open and the registry's own 404 wins.
        assert_eq!(required_role("__no_such_tool__"), "any");
    }

    #[test]
    fn every_routable_tool_is_known() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        for def in crate::mcp_definitions() {
            let name = def["name"].as_str().expect("tool def has a name");
            assert!(known_role(name).is_some(), "{name} routes but is unknown");
        }
        assert_eq!(
            known_role(crate::diagnostics_surface::DIAGNOSE_TOOL),
            Some("any")
        );
        assert_eq!(known_role(crate::ups_surface::STATE_TOOL), Some("any"));
        assert_eq!(known_role(crate::ups_surface::CONFIG_TOOL), Some("any"));
        assert_eq!(
            known_role(crate::diagnostics_surface::REPAIR_TOOL),
            Some("admin")
        );
        assert_eq!(
            known_role(crate::ups_surface::CONFIGURE_TOOL),
            Some("admin")
        );
        assert_eq!(known_role("__no_such_tool__"), None);
    }

    #[test]
    fn from_manifest_keeps_each_declared_role() {
        for role in [
            ToolRole::Any,
            ToolRole::Read,
            ToolRole::Admin,
            ToolRole::SuperAdmin,
        ] {
            assert_eq!(PluginToolPolicy::from_manifest(role).role, role.as_str());
        }
    }

    #[test]
    fn dry_run_aware_raises_low_roles_and_keeps_super_admin() {
        let p = |r| PluginToolPolicy::from_manifest(r).dry_run_aware(true).role;
        assert_eq!(p(ToolRole::Any), "admin");
        assert_eq!(p(ToolRole::Read), "admin");
        assert_eq!(p(ToolRole::Admin), "admin");
        assert_eq!(p(ToolRole::SuperAdmin), "super-admin");
    }

    #[test]
    fn plugin_local_only_is_installed_and_removed() {
        let name = "tool_roles_test_plugin.engine_update";
        let policy = PluginToolPolicy::from_manifest(ToolRole::Admin);
        assert!(!policy.is_local_only());
        assert!(!policy.local_only(false).is_local_only());
        install_plugin_tools([(name.to_owned(), policy.local_only(true))]);
        assert!(is_plugin_local_only(name));
        assert!(!crate::remote_ok::is_allowed(name));
        remove_plugin_tools([name]);
        assert!(!is_plugin_local_only(name));
        assert!(crate::remote_ok::is_allowed(name));
    }

    #[test]
    fn plugin_tools_install_and_remove_drive_required_role() {
        let name = "tool_roles_test_plugin.adopt";
        assert_eq!(required_role(name), "any");
        install_plugin_tools([(
            name.to_owned(),
            PluginToolPolicy::from_manifest(ToolRole::Admin)
                .execute_gated(true)
                .data_mutation(true),
        )]);
        assert_eq!(required_role(name), "admin");
        assert!(is_data_mutation(name));
        assert!(!authorize(
            CallerGrant::new("member", false),
            ToolRequirement::new(required_role(name), true)
        ));
        assert!(authorize(
            CallerGrant::new("admin", false),
            ToolRequirement::new(required_role(name), true)
        ));
        remove_plugin_tools([name]);
        assert_eq!(required_role(name), "any");
        assert!(!is_data_mutation(name));
    }

    #[test]
    fn super_admin_plugin_tool_refuses_admin() {
        let name = "tool_roles_test_plugin.root";
        install_plugin_tools([(
            name.to_owned(),
            PluginToolPolicy::from_manifest(ToolRole::SuperAdmin),
        )]);
        assert_eq!(required_role(name), "super-admin");
        assert!(!authorize(
            CallerGrant::new("admin", false),
            ToolRequirement::new(required_role(name), false)
        ));
        assert!(authorize(
            CallerGrant::new("super-admin", false),
            ToolRequirement::new(required_role(name), false)
        ));
        remove_plugin_tools([name]);
    }

    #[test]
    fn declared_read_plugin_tool_admits_read_caller() {
        let name = "tool_roles_test_plugin.read_role";
        install_plugin_tools([(
            name.to_owned(),
            PluginToolPolicy::from_manifest(ToolRole::Read),
        )]);
        assert!(authorize(
            CallerGrant::new("read", false),
            ToolRequirement::new(required_role(name), false)
        ));
        assert!(authorize(
            CallerGrant::new("member", false),
            ToolRequirement::new(required_role(name), false)
        ));
        assert!(!authorize(
            CallerGrant::new("any", false),
            ToolRequirement::new(required_role(name), false)
        ));
        remove_plugin_tools([name]);
    }

    #[test]
    fn install_seeds_lookup_and_required_role_returns_installed_value() {
        // First-call-wins: if another test in this binary installed first,
        // we read whatever is in there. Install our own as best-effort and
        // verify lookup behaves consistently with whatever map is live.
        install([("system.dev_enable", "admin"), ("system.doctor", "any")]);
        // Whichever install won, the lookup must be stable and deterministic.
        let role = required_role("system.dev_enable");
        assert!(role == "admin" || role == "any", "got {role}");
    }
}

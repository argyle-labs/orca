//! The exact privileges workstation power needs, granted to the service user
//! by `orca identity privilege repair` (root). The daemon itself never runs as
//! root.

use contract::config::APP_SYSTEMD_SERVICE;

pub const POLKIT_RULE_PATH: &str = "/etc/polkit-1/rules.d/50-orca-power.rules";
/// The one `.link` file the daemon may rewrite, pre-created and handed to the
/// service user so it needs no write access to `/etc/systemd/network`.
pub const WOL_LINK_PATH: &str = "/etc/systemd/network/50-orca-wol.link";

pub fn unit_dropin_path() -> String {
    format!("/etc/systemd/system/{APP_SYSTEMD_SERVICE}.service.d/50-orca-power.conf")
}

/// polkit actions the daemon uses: persisting wake-on-LAN through
/// NetworkManager, suspending, and holding block/delay sleep inhibitors.
pub const POLKIT_ACTIONS: &[&str] = &[
    "org.freedesktop.NetworkManager.settings.modify.system",
    "org.freedesktop.login1.suspend",
    "org.freedesktop.login1.suspend-multiple-sessions",
    "org.freedesktop.login1.inhibit-block-sleep",
    "org.freedesktop.login1.inhibit-delay-sleep",
];

/// `user` must already be a validated service-user name: it is embedded in
/// JavaScript.
pub fn polkit_rule(user: &str) -> String {
    let cases: String = POLKIT_ACTIONS
        .iter()
        .map(|a| format!("    case \"{a}\":\n"))
        .collect();
    format!(
        "// Managed by orca — do not edit.\n\
         // Workstation power for the orca service user only.\n\
         polkit.addRule(function(action, subject) {{\n\
         \x20 if (subject.user !== \"{user}\") {{\n\
         \x20   return polkit.Result.NOT_HANDLED;\n\
         \x20 }}\n\
         \x20 switch (action.id) {{\n\
         {cases}\
         \x20     return polkit.Result.YES;\n\
         \x20 }}\n\
         \x20 return polkit.Result.NOT_HANDLED;\n\
         }});\n"
    )
}

/// Setting wake-on-LAN live needs CAP_NET_ADMIN. Only a system unit can hold an
/// ambient capability; a user unit relies on NetworkManager to apply it.
pub const UNIT_DROPIN: &str = "# Managed by orca — do not edit.\n\
     [Service]\n\
     AmbientCapabilities=CAP_NET_ADMIN\n";

pub const WOL_LINK_PLACEHOLDER: &str = "# Managed by orca: written by system.power.arm when NetworkManager does not manage the link.\n";

#[cfg(target_os = "linux")]
pub fn install(user: &str) -> anyhow::Result<Vec<String>> {
    use anyhow::Context;
    use std::path::Path;

    let mut granted = Vec::new();
    let rules_dir = Path::new(POLKIT_RULE_PATH)
        .parent()
        .context("polkit rule path has no parent")?;
    if rules_dir.is_dir() {
        std::fs::write(POLKIT_RULE_PATH, polkit_rule(user))
            .with_context(|| format!("write {POLKIT_RULE_PATH}"))?;
        granted.push(format!("polkit: {}", POLKIT_ACTIONS.join(", ")));
    }

    let link = Path::new(WOL_LINK_PATH);
    if let Some(dir) = link.parent()
        && dir.is_dir()
    {
        if !link.exists() {
            std::fs::write(link, WOL_LINK_PLACEHOLDER)
                .with_context(|| format!("write {WOL_LINK_PATH}"))?;
        }
        let uid = utils::user::uid_for_name(user)?
            .with_context(|| format!("service user '{user}' does not exist"))?;
        std::os::unix::fs::chown(link, Some(uid), None)
            .with_context(|| format!("chown {WOL_LINK_PATH} to {user}"))?;
        granted.push(format!("{user} owns {WOL_LINK_PATH}"));
    }

    let unit = format!("/etc/systemd/system/{APP_SYSTEMD_SERVICE}.service");
    if Path::new(&unit).exists() {
        let dropin = unit_dropin_path();
        if let Some(dir) = Path::new(&dropin).parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        }
        std::fs::write(&dropin, UNIT_DROPIN).with_context(|| format!("write {dropin}"))?;
        granted.push(format!(
            "{APP_SYSTEMD_SERVICE}.service: AmbientCapabilities=CAP_NET_ADMIN"
        ));
    }
    Ok(granted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_polkit_rule_grants_only_the_listed_actions_to_only_the_service_user() {
        let rule = polkit_rule("orca");
        assert!(rule.contains("subject.user !== \"orca\""));
        for action in POLKIT_ACTIONS {
            assert!(rule.contains(&format!("case \"{action}\":")), "{action}");
        }
        assert_eq!(rule.matches("polkit.Result.YES").count(), 1);
        assert!(!rule.contains("subject.isInGroup"));
    }

    #[test]
    fn the_unit_dropin_adds_exactly_cap_net_admin() {
        let caps: Vec<&str> = UNIT_DROPIN
            .lines()
            .filter(|l| l.contains("Capabilit"))
            .collect();
        assert_eq!(caps, ["AmbientCapabilities=CAP_NET_ADMIN"]);
        assert!(unit_dropin_path().ends_with(".service.d/50-orca-power.conf"));
    }
}

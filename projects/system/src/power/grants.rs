//! The exact privileges workstation power needs, granted to the service user
//! by `orca identity privilege repair` (root). The daemon itself never runs as
//! root.

pub const POLKIT_RULE_PATH: &str = "/etc/polkit-1/rules.d/50-orca-power.rules";
/// The one `.link` file the daemon may rewrite, pre-created and handed to the
/// service user so it needs no write access to `/etc/systemd/network`.
pub const WOL_LINK_PATH: &str = "/etc/systemd/network/50-orca-wol.link";

/// The only binary on the host holding CAP_NET_ADMIN for orca: a file
/// capability on `orca-wol`, runnable by root and the service user's group.
pub const WOL_HELPER_PATH: &str = "/usr/local/libexec/orca-wol";
pub const SEAT0_PATH: &str = "/run/systemd/seats/seat0";
pub const WORKSTATION_CLASS: &str = "workstation";

const CAP_NET_ADMIN: u32 = 12;
const VFS_CAP_REVISION_2: u32 = 0x0200_0000;
const VFS_CAP_FLAGS_EFFECTIVE: u32 = 0x1;

/// The `security.capability` xattr for `cap_net_admin+ep`.
pub fn net_admin_file_capability() -> [u8; 20] {
    let mut v = [0u8; 20];
    v[0..4].copy_from_slice(&(VFS_CAP_REVISION_2 | VFS_CAP_FLAGS_EFFECTIVE).to_le_bytes());
    v[4..8].copy_from_slice(&(1u32 << CAP_NET_ADMIN).to_le_bytes());
    v
}

/// A member whose logind seat drives a display is a workstation: someone sits
/// at it, and it is the kind of machine that sleeps.
pub fn seat_is_graphical(seat0: &str) -> bool {
    seat0.lines().any(|l| l.trim() == "CAN_GRAPHICAL=1")
}

pub fn this_is_a_workstation() -> bool {
    std::fs::read_to_string(SEAT0_PATH).is_ok_and(|s| seat_is_graphical(&s))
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

    if this_is_a_workstation() {
        install_wol_helper(user)?;
        granted.push(format!(
            "{WOL_HELPER_PATH}: cap_net_admin+ep, root:{user} 0750"
        ));
    }
    Ok(granted)
}

/// Copies the `orca-wol` shipped beside this binary. The capability is set
/// after the chown, which would clear it, and before the rename, so the helper
/// never exists without its owner and mode.
#[cfg(target_os = "linux")]
fn install_wol_helper(user: &str) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let source = crate::update::current_binary_path()?.with_file_name("orca-wol");
    anyhow::ensure!(
        source.is_file(),
        "{} is missing; it ships in the same release as orca",
        source.display()
    );
    let gid = utils::user::primary_gid_for_name(user)?
        .with_context(|| format!("service user '{user}' does not exist"))?;
    let target = Path::new(WOL_HELPER_PATH);
    let dir = target.parent().context("helper path has no parent")?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let tmp = dir.join(format!(".orca-wol.{}", std::process::id()));
    let installed = (|| -> anyhow::Result<()> {
        std::fs::copy(&source, &tmp).with_context(|| format!("copy {}", source.display()))?;
        std::os::unix::fs::chown(&tmp, Some(0), Some(gid)).context("chown orca-wol")?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o750))
            .context("chmod orca-wol")?;
        set_file_capability(&tmp, &net_admin_file_capability())?;
        std::fs::rename(&tmp, target).with_context(|| format!("install {WOL_HELPER_PATH}"))
    })();
    if installed.is_err() {
        _ = std::fs::remove_file(&tmp);
    }
    installed
}

#[cfg(target_os = "linux")]
fn set_file_capability(path: &std::path::Path, value: &[u8]) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: both strings are NUL-terminated and `value` is valid for its length.
    let set = unsafe {
        libc::setxattr(
            path.as_ptr(),
            c"security.capability".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    if set != 0 {
        return Err(std::io::Error::last_os_error()).context("set cap_net_admin on orca-wol");
    }
    Ok(())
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
    fn the_file_capability_is_cap_net_admin_effective_and_permitted_only() {
        let v = net_admin_file_capability();
        assert_eq!(u32::from_le_bytes(v[0..4].try_into().unwrap()), 0x0200_0001);
        assert_eq!(u32::from_le_bytes(v[4..8].try_into().unwrap()), 1 << 12);
        assert!(
            v[8..].iter().all(|b| *b == 0),
            "nothing inheritable, no high caps"
        );
    }

    #[test]
    fn only_a_graphical_seat_makes_a_workstation() {
        assert!(seat_is_graphical(
            "IS_SEAT0=1\nCAN_GRAPHICAL=1\nCAN_TTY=1\n"
        ));
        assert!(!seat_is_graphical(
            "IS_SEAT0=1\nCAN_GRAPHICAL=0\nCAN_TTY=1\n"
        ));
        assert!(!seat_is_graphical(""));
    }
}

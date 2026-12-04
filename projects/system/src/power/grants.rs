//! The exact privileges workstation power needs, granted to the service user
//! by `orca identity privilege repair` (root). The daemon itself never runs as
//! root.

pub const POLKIT_RULE_PATH: &str = "/etc/polkit-1/rules.d/50-orca-power.rules";

/// The only binary on the host holding CAP_NET_ADMIN for orca: a file
/// capability on `orca-wol`, runnable by root and the service user's group.
pub const WOL_HELPER_PATH: &str = "/usr/local/libexec/orca-wol";
pub const SEAT0_PATH: &str = "/run/systemd/seats/seat0";
pub const WORKSTATION_CLASS: &str = "workstation";
/// Root-owned, one class per line: a member is a workstation only when root
/// declared it here, so no service-user write can earn it the power grants.
pub const MEMBER_CLASSES_PATH: &str = "/etc/orca/member-classes";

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

pub fn qualifies(declared: &[String], seat0: &str) -> bool {
    declared.iter().any(|c| c == WORKSTATION_CLASS) && seat_is_graphical(seat0)
}

#[cfg(unix)]
pub fn this_is_a_workstation() -> bool {
    let declared = crate::cron::load_root_owned_list(MEMBER_CLASSES_PATH).unwrap_or_default();
    qualifies(
        &declared,
        &std::fs::read_to_string(SEAT0_PATH).unwrap_or_default(),
    )
}

#[cfg(not(unix))]
pub fn this_is_a_workstation() -> bool {
    false
}

/// Removes whichever of `paths` exist, naming each one removed.
pub fn remove_grants(paths: &[&std::path::Path]) -> anyhow::Result<Vec<String>> {
    let mut removed = Vec::new();
    for path in paths {
        match std::fs::remove_file(path) {
            Ok(()) => removed.push(format!("removed {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(anyhow::Error::new(e).context(format!("remove {}", path.display())));
            }
        }
    }
    Ok(removed)
}

/// polkit actions the daemon uses: suspending, and holding block/delay sleep
/// inhibitors.
pub const POLKIT_ACTIONS: &[&str] = &[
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

/// Grants go only to workstations; every other member has them removed. The
/// sudoers line follows the same test when sudoers is rendered.
#[cfg(target_os = "linux")]
pub fn install(user: &str) -> anyhow::Result<Vec<String>> {
    use anyhow::Context;
    use std::path::Path;

    if !this_is_a_workstation() {
        return remove_grants(&[Path::new(POLKIT_RULE_PATH), Path::new(WOL_HELPER_PATH)]);
    }
    let mut granted = Vec::new();
    let rules_dir = Path::new(POLKIT_RULE_PATH)
        .parent()
        .context("polkit rule path has no parent")?;
    if rules_dir.is_dir() {
        std::fs::write(POLKIT_RULE_PATH, polkit_rule(user))
            .with_context(|| format!("write {POLKIT_RULE_PATH}"))?;
        granted.push(format!("polkit: {}", POLKIT_ACTIONS.join(", ")));
    }
    install_wol_helper(user)?;
    granted.push(format!(
        "{WOL_HELPER_PATH}: cap_net_admin+ep, root:{user} 0750"
    ));
    Ok(granted)
}

/// Installs the `orca-wol` beside this binary, or else the one published in
/// this binary's own release, checksum-verified. The capability is set
/// after the chown, which would clear it, and before the rename, so the helper
/// never exists without its owner and mode.
#[cfg(target_os = "linux")]
fn install_wol_helper(user: &str) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let beside = crate::update::current_binary_path()?.with_file_name("orca-wol");
    let bytes = if beside.is_file() {
        std::fs::read(&beside).with_context(|| format!("read {}", beside.display()))?
    } else {
        utils::reactor::block_on(crate::update::fetch_named_release_asset(
            utils::build_info::version(),
            "orca-wol",
            crate::update::build_target(),
            "",
        ))
        .context("fetch orca-wol from this release")?
        .0
    };
    let gid = utils::user::primary_gid_for_name(user)?
        .with_context(|| format!("service user '{user}' does not exist"))?;
    let target = Path::new(WOL_HELPER_PATH);
    let dir = target.parent().context("helper path has no parent")?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let tmp = dir.join(format!(".orca-wol.{}", std::process::id()));
    let installed = (|| -> anyhow::Result<()> {
        std::fs::write(&tmp, &bytes).context("write orca-wol")?;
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
        assert!(!rule.contains("NetworkManager"));
        assert!(
            POLKIT_ACTIONS
                .iter()
                .all(|a| a.starts_with("org.freedesktop.login1."))
        );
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

    #[test]
    fn a_workstation_is_declared_by_root_and_has_a_graphical_seat() {
        let graphical = "IS_SEAT0=1\nCAN_GRAPHICAL=1\n";
        let declared = vec!["ci-runner".to_string(), "workstation".to_string()];
        assert!(qualifies(&declared, graphical));
        assert!(!qualifies(&["ci-runner".to_string()], graphical));
        assert!(!qualifies(&[], graphical));
        assert!(!qualifies(&declared, "IS_SEAT0=1\nCAN_GRAPHICAL=0\n"));
        assert!(!qualifies(&declared, ""));
    }

    #[test]
    fn a_member_that_no_longer_qualifies_has_every_grant_removed() {
        let dir = tempfile::tempdir().unwrap();
        let rule = dir.path().join("50-orca-power.rules");
        let helper = dir.path().join("orca-wol");
        std::fs::write(&rule, "rule").unwrap();
        std::fs::write(&helper, "helper").unwrap();
        let removed = remove_grants(&[&rule, &helper]).unwrap();
        assert_eq!(removed.len(), 2);
        assert!(!rule.exists() && !helper.exists());
        assert!(remove_grants(&[&rule, &helper]).unwrap().is_empty());
    }
}

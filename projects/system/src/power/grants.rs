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

/// polkit actions the daemon uses: suspending, powering off and rebooting
/// (`system.power`), and holding block sleep and delay shutdown/sleep
/// inhibitors.
pub const POLKIT_ACTIONS: &[&str] = &[
    "org.freedesktop.login1.suspend",
    "org.freedesktop.login1.suspend-multiple-sessions",
    "org.freedesktop.login1.power-off",
    "org.freedesktop.login1.power-off-multiple-sessions",
    "org.freedesktop.login1.reboot",
    "org.freedesktop.login1.reboot-multiple-sessions",
    "org.freedesktop.login1.inhibit-delay-shutdown",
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

pub const WOL_HELPER_ABSENT: &str =
    "orca-wol not installed: wake-on-LAN must be armed manually (ethtool -s <iface> wol g)";

/// The helper is root's to place: orca only uses one that already exists at
/// [`WOL_HELPER_PATH`] with root owning it and every directory above it, and
/// nobody else able to write any of them.
pub fn wol_helper_ready(path: &std::path::Path) -> anyhow::Result<()> {
    if std::fs::symlink_metadata(path).is_err() {
        anyhow::bail!("{WOL_HELPER_ABSENT}");
    }
    utils::privileged::check_trusted(path)
        .map_err(|e| anyhow::anyhow!("refusing {}: {e}", path.display()))
}

pub struct Grants {
    pub granted: Vec<String>,
    pub not_granted: Vec<String>,
}

/// Grants go only to workstations; every other member has them removed. The
/// sudoers line follows the same test when sudoers is rendered.
#[cfg(target_os = "linux")]
pub fn install(user: &str) -> anyhow::Result<Grants> {
    use anyhow::Context;
    use std::path::Path;

    let (declared, undeclared) = member_classes_ready(Path::new(MEMBER_CLASSES_PATH));
    if !this_is_a_workstation() {
        let mut granted =
            remove_grants(&[Path::new(POLKIT_RULE_PATH), Path::new(WOL_HELPER_PATH)])?;
        granted.extend(declared);
        return Ok(Grants {
            granted,
            not_granted: undeclared,
        });
    }
    let mut grants = Grants {
        granted: declared,
        not_granted: undeclared,
    };
    let rules_dir = Path::new(POLKIT_RULE_PATH)
        .parent()
        .context("polkit rule path has no parent")?;
    if rules_dir.is_dir() {
        std::fs::write(POLKIT_RULE_PATH, polkit_rule(user))
            .with_context(|| format!("write {POLKIT_RULE_PATH}"))?;
        grants
            .granted
            .push(format!("polkit: {}", POLKIT_ACTIONS.join(", ")));
    }
    match wol_helper_ready(Path::new(WOL_HELPER_PATH)) {
        Ok(()) => {
            grant_wol_helper(user)?;
            grants.granted.push(format!(
                "{WOL_HELPER_PATH}: cap_net_admin+ep, root:{user} 0750"
            ));
        }
        Err(e) => grants.not_granted.push(format!("{e:#}")),
    }
    Ok(grants)
}

/// An empty, root-owned class file declares this member has no classes, so the
/// gateway guard knows rather than refusing as unknown. Root adds `gateway` or
/// `gateway-host` by hand; an existing file is left alone.
#[cfg(unix)]
pub fn ensure_member_classes_file(path: &std::path::Path) -> anyhow::Result<Vec<String>> {
    use anyhow::Context;
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(dir)
            .with_context(|| format!("create {}", dir.display()))?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(path)
    {
        Ok(mut f) => {
            f.flush()?;
            Ok(vec![format!(
                "{}: created empty (no classes)",
                path.display()
            )])
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(Vec::new()),
        Err(e) => Err(anyhow::Error::new(e).context(format!("create {}", path.display()))),
    }
}

/// Creates the class file when missing, then reads it back through the same
/// root-owned check the guard uses, reporting a file the guard would not trust.
#[cfg(unix)]
pub fn member_classes_ready(path: &std::path::Path) -> (Vec<String>, Vec<String>) {
    let mut done = Vec::new();
    let mut failed = Vec::new();
    match ensure_member_classes_file(path) {
        Ok(created) => done.extend(created),
        Err(e) => failed.push(format!("{e:#}")),
    }
    if let Err(e) = crate::cron::load_root_owned_list(&path.display().to_string()) {
        failed.push(format!(
            "{}: the gateway guard will not trust it ({e}); every power action here is refused",
            path.display()
        ));
    }
    (done, failed)
}

/// The capability goes on last because a chown clears it.
#[cfg(target_os = "linux")]
fn grant_wol_helper(user: &str) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let gid = utils::user::primary_gid_for_name(user)?
        .with_context(|| format!("service user '{user}' does not exist"))?;
    let target = Path::new(WOL_HELPER_PATH);
    std::os::unix::fs::chown(target, Some(0), Some(gid)).context("chown orca-wol")?;
    std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o750))
        .context("chmod orca-wol")?;
    set_file_capability(target, &net_admin_file_capability())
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
    fn an_absent_helper_says_how_to_arm_by_hand() {
        let dir = tempfile::tempdir().unwrap();
        let err = wol_helper_ready(&dir.path().join("orca-wol")).unwrap_err();
        assert_eq!(err.to_string(), WOL_HELPER_ABSENT);
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_root_does_not_own_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("orca-wol");
        std::fs::write(&helper, "helper").unwrap();
        let err = wol_helper_ready(&helper).unwrap_err().to_string();
        assert!(err.starts_with("refusing"), "{err}");
        assert!(!err.contains("not installed"), "{err}");
    }

    #[test]
    fn install_writes_an_empty_class_file_once_and_never_overwrites_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca").join("member-classes");
        assert_eq!(ensure_member_classes_file(&path).unwrap().len(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        std::fs::write(&path, "gateway\n").unwrap();
        assert!(ensure_member_classes_file(&path).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "gateway\n");
    }

    #[cfg(unix)]
    #[test]
    fn repair_reports_a_class_file_the_guard_would_not_trust() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("member-classes");
        let (done, failed) = member_classes_ready(&path);
        assert_eq!(done.len(), 1);
        assert_eq!(failed.len(), 1, "a test-user-owned file is not root-owned");
        assert!(failed[0].contains("will not trust"));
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

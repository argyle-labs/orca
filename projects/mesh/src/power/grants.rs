pub const POLKIT_RULE_PATH: &str = "/etc/polkit-1/rules.d/50-orca-power.rules";

pub const WOL_HELPER_PATH: &str = "/usr/local/libexec/orca-wol";
pub const WOL_HELPER_ASSET: &str = "orca-wol";
pub const SEAT0_PATH: &str = "/run/systemd/seats/seat0";
pub const WORKSTATION_CLASS: &str = "workstation";
pub const MEMBER_CLASSES_PATH: &str = "/etc/orca/member-classes";

const CAP_NET_ADMIN: u32 = 12;
const VFS_CAP_REVISION_2: u32 = 0x0200_0000;
const VFS_CAP_FLAGS_EFFECTIVE: u32 = 0x1;

#[must_use]
pub fn net_admin_file_capability() -> [u8; 20] {
    let mut v = [0u8; 20];
    v[0..4].copy_from_slice(&(VFS_CAP_REVISION_2 | VFS_CAP_FLAGS_EFFECTIVE).to_le_bytes());
    v[4..8].copy_from_slice(&(1u32 << CAP_NET_ADMIN).to_le_bytes());
    v
}

#[must_use]
pub fn seat_is_graphical(seat0: &str) -> bool {
    seat0.lines().any(|l| l.trim() == "CAN_GRAPHICAL=1")
}

#[must_use]
pub fn qualifies(declared: &[String], seat0: &str) -> bool {
    declared.iter().any(|c| c == WORKSTATION_CLASS) && seat_is_graphical(seat0)
}

inventory::submit! {
    system::policy_scope::MemberClassProbe(|_| this_is_a_workstation().then_some(WORKSTATION_CLASS))
}

#[cfg(unix)]
#[must_use]
pub fn this_is_a_workstation() -> bool {
    let declared =
        system::root_owned::load_root_owned_list(MEMBER_CLASSES_PATH).unwrap_or_default();
    qualifies(
        &declared,
        &std::fs::read_to_string(SEAT0_PATH).unwrap_or_default(),
    )
}

#[cfg(not(unix))]
pub fn this_is_a_workstation() -> bool {
    false
}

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

pub const POLKIT_ACTIONS: &[&str] = &[
    "org.freedesktop.login1.suspend",
    "org.freedesktop.login1.suspend-multiple-sessions",
    "org.freedesktop.login1.inhibit-block-sleep",
    "org.freedesktop.login1.inhibit-delay-sleep",
];

#[must_use]
pub fn polkit_rule(user: &str) -> String {
    let cases = POLKIT_ACTIONS
        .iter()
        .map(|a| format!("    case \"{a}\":\n"))
        .collect::<Vec<_>>()
        .concat();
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

pub fn wol_helper_ready(path: &std::path::Path) -> anyhow::Result<()> {
    if std::fs::symlink_metadata(path).is_err() {
        anyhow::bail!("{WOL_HELPER_ABSENT}");
    }
    utils::privileged::check_trusted(path)
        .map_err(|e| anyhow::anyhow!("refusing {}: {e}", path.display()))
}

#[derive(Debug)]
pub struct Grants {
    pub granted: Vec<String>,
    pub not_granted: Vec<String>,
}

#[cfg(target_os = "linux")]
pub fn install(user: &str) -> anyhow::Result<Grants> {
    use anyhow::Context;
    use std::path::Path;

    if !this_is_a_workstation() {
        return Ok(Grants {
            granted: remove_grants(&[Path::new(POLKIT_RULE_PATH), Path::new(WOL_HELPER_PATH)])?,
            not_granted: Vec::new(),
        });
    }
    let mut grants = Grants {
        granted: Vec::new(),
        not_granted: Vec::new(),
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

#[cfg(target_os = "linux")]
fn grant_wol_helper(user: &str) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::path::Path;

    let gid = system::user::primary_gid_for_name(user)?
        .with_context(|| format!("service user '{user}' does not exist"))?;
    grant_wol_helper_to(Path::new(WOL_HELPER_PATH), gid)
}

#[cfg(target_os = "linux")]
fn grant_wol_helper_to(target: &std::path::Path, gid: u32) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;

    std::os::unix::fs::chown(target, Some(0), Some(gid)).context("chown orca-wol")?;
    std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o750))
        .context("chmod orca-wol")?;
    set_file_capability(target, &net_admin_file_capability())
}

#[cfg(target_os = "linux")]
pub fn write_wol_helper(bytes: &[u8]) -> anyhow::Result<Option<String>> {
    use anyhow::Context;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    let target = Path::new(WOL_HELPER_PATH);
    let granted_gid = std::fs::metadata(target)
        .ok()
        .map(|m| m.gid())
        .filter(|gid| *gid != 0);
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        utils::privileged::check_trusted(dir)
            .map_err(|e| anyhow::anyhow!("refusing to write {}: {e}", target.display()))?;
    }
    utils::atomic::write_mode(target, bytes, 0o750)?;
    std::os::unix::fs::chown(target, Some(0), Some(0)).context("chown orca-wol")?;
    match granted_gid {
        Some(gid) => grant_wol_helper_to(target, gid).map(|()| None),
        None => Ok(Some(
            "no capability grant yet; `sudo orca system bootstrap` grants it to the service user"
                .to_owned(),
        )),
    }
}

#[cfg(target_os = "linux")]
fn set_file_capability(path: &std::path::Path, value: &[u8]) -> anyhow::Result<()> {
    use anyhow::Context;
    rustix::fs::setxattr(
        path,
        "security.capability",
        value,
        rustix::fs::XattrFlags::empty(),
    )
    .context("set cap_net_admin on orca-wol")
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
        let declared = vec!["ci-runner".to_owned(), "workstation".to_owned()];
        assert!(qualifies(&declared, graphical));
        assert!(!qualifies(&["ci-runner".to_owned()], graphical));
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

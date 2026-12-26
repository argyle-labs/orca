use crate::mount_guard::HostPlatform;
use contract::{ManualSteps, Remedy};
use std::fmt;
use std::path::Path;

const FSTAB: &str = "/etc/fstab";
const SYSTEMD_UNIT_DIRS: [&str; 4] = [
    "/etc/systemd/system",
    "/run/systemd/system",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtherManager {
    Fstab { file: String },
    SystemdUnit { path: String },
    Automounter { map: String },
}

impl fmt::Display for OtherManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fstab { file } => write!(f, "{file}"),
            Self::SystemdUnit { path } => write!(f, "systemd mount unit {path}"),
            Self::Automounter { map } => write!(f, "automounter map {map}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerSources {
    pub fstab: String,
    pub systemd_units: Vec<String>,
    pub automount_maps: Vec<AutomountMap>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomountMap {
    pub path: String,
    pub mount_root: String,
    pub contents: String,
}

fn same(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

fn live_lines(raw: &str) -> impl Iterator<Item = &str> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}

#[must_use]
pub fn fstab_manages(fstab: &str, target: &str) -> bool {
    live_lines(fstab).any(|l| {
        l.split_whitespace()
            .nth(1)
            .is_some_and(|mountpoint| same(&unescape_fstab(mountpoint), target))
    })
}

fn unescape_fstab(field: &str) -> String {
    field.replace("\\040", " ").replace("\\011", "\t")
}

#[must_use]
pub fn systemd_unit_name(target: &str) -> String {
    let trimmed = target.trim_matches('/');
    if trimmed.is_empty() {
        return "-.mount".to_owned();
    }
    let mut out = String::new();
    for (i, b) in trimmed.bytes().enumerate() {
        match b {
            b'/' => out.push('-'),
            b'.' if i == 0 => out.push_str("\\x2e"),
            b if b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'.') => {
                out.push(char::from(b));
            }
            b => {
                out.push_str("\\x");
                out.extend(char::from_digit(u32::from(b >> 4), 16));
                out.extend(char::from_digit(u32::from(b & 0xf), 16));
            }
        }
    }
    out.push_str(".mount");
    out
}

#[must_use]
pub fn master_maps(master: &str, map_dir: &str, own_map: &str) -> Vec<(String, String)> {
    live_lines(master)
        .filter_map(|l| {
            let mut fields = l.split_whitespace();
            let root = fields.next()?;
            let map = fields.next()?;
            if root.starts_with('+') || map.starts_with('-') || map.starts_with('+') {
                return None;
            }
            let path = if map.starts_with('/') {
                map.to_owned()
            } else {
                format!("{}/{map}", map_dir.trim_end_matches('/'))
            };
            (path != own_map).then(|| (root.to_owned(), path))
        })
        .collect()
}

#[must_use]
pub fn automount_manages(map: &AutomountMap, target: &str) -> bool {
    let key = if map.mount_root == "/-" {
        target.trim_end_matches('/').to_owned()
    } else {
        match target
            .trim_end_matches('/')
            .strip_prefix(map.mount_root.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
        {
            Some(rest) if !rest.is_empty() => rest.to_owned(),
            _ => return false,
        }
    };
    live_lines(&map.contents).any(|l| {
        l.split_whitespace()
            .next()
            .is_some_and(|k| same(k, &key) || k == "*")
    })
}

#[must_use]
pub fn other_managers(target: &str, sources: &ManagerSources) -> Vec<OtherManager> {
    let mut found = Vec::new();
    if fstab_manages(&sources.fstab, target) {
        found.push(OtherManager::Fstab {
            file: FSTAB.to_owned(),
        });
    }
    let unit = systemd_unit_name(target);
    found.extend(
        sources
            .systemd_units
            .iter()
            .filter(|path| Path::new(path).file_name().is_some_and(|n| *n == *unit))
            .map(|path| OtherManager::SystemdUnit { path: path.clone() }),
    );
    found.extend(
        sources
            .automount_maps
            .iter()
            .filter(|m| automount_manages(m, target))
            .map(|m| OtherManager::Automounter {
                map: m.path.clone(),
            }),
    );
    found
}

#[must_use]
pub fn scan_host(targets: &[&str], platform: HostPlatform) -> ManagerSources {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let (master_path, map_dir) = match platform {
        HostPlatform::Linux => (crate::autofs::detect_master_file(), "/etc"),
        HostPlatform::Macos => ("/etc/auto_master", "/etc"),
    };
    let systemd_units = match platform {
        HostPlatform::Linux => targets
            .iter()
            .flat_map(|t| {
                let unit = systemd_unit_name(t);
                SYSTEMD_UNIT_DIRS.map(|dir| format!("{dir}/{unit}"))
            })
            .filter(|p| Path::new(p).is_file())
            .collect(),
        HostPlatform::Macos => Vec::new(),
    };
    let automount_maps = master_maps(&read(master_path), map_dir, crate::autofs::MAP_FILE)
        .into_iter()
        .map(|(mount_root, path)| AutomountMap {
            contents: read(&path),
            path,
            mount_root,
        })
        .collect();
    ManagerSources {
        fstab: read(FSTAB),
        systemd_units,
        automount_maps,
    }
}

#[must_use]
pub fn other_manager_remedy(target: &str, managers: &[OtherManager]) -> Remedy {
    let names: Vec<String> = managers.iter().map(ToString::to_string).collect();
    let mut steps = ManualSteps::new(format!(
        "{target} is managed by orca and by {}",
        names.join(", ")
    ));
    for m in managers {
        steps = match m {
            OtherManager::Fstab { file } => steps
                .step(
                    format!("Remove the {target} entry from {file}"),
                    "Delete or comment out the line whose mountpoint is the target.",
                )
                .file(file.clone()),
            OtherManager::SystemdUnit { path } => steps
                .step(
                    format!("Disable and remove {path}"),
                    "Stop the unit, disable it, delete the file and reload systemd.",
                )
                .file(path.clone()),
            OtherManager::Automounter { map } => steps
                .step(
                    format!("Remove the {target} key from {map}"),
                    "Delete the map entry, then reload the automounter.",
                )
                .file(map.clone()),
        };
    }
    let steps = steps
        .step(
            "Or remove the placement from orca",
            "Keep the other manager and delete orca's mount placement for this target instead.",
        )
        .verify("orca resumes converging the target once only one manager remains")
        .warning("orca never edits another manager's configuration on its own");
    Remedy::new(
        "storage.mount.other_manager",
        format!("{target} has two mount managers"),
    )
    .cause(format!(
        "{target} is declared by orca and by {}; orca will not mount or unmount it so the two never fight.",
        names.join(", ")
    ))
    .action(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FSTAB_SAMPLE: &str = "\
# static
UUID=abc / ext4 defaults 0 1
//10.0.0.10/backups /mnt/backups cifs credentials=/root/.smb 0 0
#//10.0.0.11/data /mnt/data cifs defaults 0 0
//nas/my\\040share /mnt/my\\040share cifs defaults 0 0
";

    #[test]
    fn fstab_entry_marks_the_target_foreign() {
        assert!(fstab_manages(FSTAB_SAMPLE, "/mnt/backups"));
        assert!(fstab_manages(FSTAB_SAMPLE, "/mnt/backups/"));
        assert!(fstab_manages(FSTAB_SAMPLE, "/mnt/my share"));
        assert!(!fstab_manages(FSTAB_SAMPLE, "/mnt/data"));
    }

    #[test]
    fn systemd_unit_names_follow_path_escaping() {
        assert_eq!(systemd_unit_name("/mnt/data"), "mnt-data.mount");
        assert_eq!(
            systemd_unit_name("/mnt/my-share/"),
            "mnt-my\\x2dshare.mount"
        );
        assert_eq!(systemd_unit_name("/"), "-.mount");
    }

    #[test]
    fn foreign_systemd_unit_is_reported() {
        let sources = ManagerSources {
            systemd_units: vec!["/etc/systemd/system/mnt-data.mount".to_owned()],
            ..ManagerSources::default()
        };
        assert_eq!(
            other_managers("/mnt/data", &sources),
            [OtherManager::SystemdUnit {
                path: "/etc/systemd/system/mnt-data.mount".to_owned()
            }]
        );
        assert!(other_managers("/mnt/backups", &sources).is_empty());
    }

    #[test]
    fn macos_auto_master_direct_and_indirect_maps_are_read() {
        let master = "\
+auto_master
/net\t-hosts\t-nobrowse
/home\tauto_home\t-nobrowse
/-\tauto_smb\t-nosuid
/-\t/etc/auto.orca
/Volumes/nas\tauto_nas
";
        let maps = master_maps(master, "/etc", "/etc/auto.orca");
        assert_eq!(
            maps,
            [
                ("/home".to_owned(), "/etc/auto_home".to_owned()),
                ("/-".to_owned(), "/etc/auto_smb".to_owned()),
                ("/Volumes/nas".to_owned(), "/etc/auto_nas".to_owned()),
            ]
        );
    }

    #[test]
    fn macos_auto_smb_entry_marks_the_target_foreign() {
        let sources = ManagerSources {
            automount_maps: vec![
                AutomountMap {
                    path: "/etc/auto_smb".to_owned(),
                    mount_root: "/-".to_owned(),
                    contents: "/Volumes/backups -fstype=smbfs ://willow/backups\n".to_owned(),
                },
                AutomountMap {
                    path: "/etc/auto_nas".to_owned(),
                    mount_root: "/Volumes/nas".to_owned(),
                    contents: "media -fstype=smbfs ://maple/media\n".to_owned(),
                },
            ],
            ..ManagerSources::default()
        };
        assert_eq!(
            other_managers("/Volumes/backups", &sources),
            [OtherManager::Automounter {
                map: "/etc/auto_smb".to_owned()
            }]
        );
        assert_eq!(
            other_managers("/Volumes/nas/media", &sources),
            [OtherManager::Automounter {
                map: "/etc/auto_nas".to_owned()
            }]
        );
        assert!(other_managers("/Volumes/data", &sources).is_empty());
    }

    #[test]
    fn remedy_names_both_managers_and_stays_manual() {
        let remedy = other_manager_remedy(
            "/mnt/backups",
            &[OtherManager::Fstab {
                file: "/etc/fstab".to_owned(),
            }],
        );
        assert!(
            remedy
                .cause
                .as_deref()
                .unwrap()
                .contains("orca and by /etc/fstab")
        );
        let [contract::Remediation::Manual(steps)] = remedy.actions.as_slice() else {
            panic!("expected one manual plan");
        };
        assert_eq!(steps.steps[0].file.as_deref(), Some("/etc/fstab"));
    }
}

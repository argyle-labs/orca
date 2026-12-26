use crate::mount_guard::{HostPlatform, norm_path, same_path};
use contract::{ManualSteps, Remedy};
use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

const FSTAB: &str = "/etc/fstab";
const PVE_STORAGE_CFG: &str = "/etc/pve/storage.cfg";
const PVE_MOUNTED_KINDS: [&str; 4] = ["nfs", "cifs", "cephfs", "glusterfs"];
const SYSTEMD_UNIT_DIRS: [&str; 5] = [
    "/etc/systemd/system",
    "/run/systemd/system",
    "/run/systemd/generator",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtherManager {
    Fstab { file: String },
    SystemdUnit { path: String },
    Automounter { map: String },
    Proxmox { file: String },
}

impl fmt::Display for OtherManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fstab { file } => write!(f, "{file}"),
            Self::SystemdUnit { path } => write!(f, "systemd mount unit {path}"),
            Self::Automounter { map } => write!(f, "automounter map {map}"),
            Self::Proxmox { file } => write!(f, "Proxmox storage {file}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerSources {
    pub fstab: String,
    pub systemd_units: Vec<String>,
    pub automount_maps: Vec<AutomountMap>,
    pub pve_storage: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomountMap {
    pub path: String,
    pub mount_root: String,
    pub contents: String,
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
            .is_some_and(|mountpoint| same_path(&unescape_fstab(mountpoint), target))
    })
}

fn unescape_fstab(field: &str) -> String {
    field.replace("\\040", " ").replace("\\011", "\t")
}

#[must_use]
pub fn systemd_unit_name(target: &str) -> String {
    let target = norm_path(target);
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

fn systemd_unit_names(target: &str) -> [String; 2] {
    let mount = systemd_unit_name(target);
    let automount = format!("{}.automount", mount.trim_end_matches(".mount"));
    [mount, automount]
}

#[must_use]
pub fn pve_storage_mountpoints(cfg: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<(String, Option<String>)> = None;
    for line in cfg.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            out.extend(current.take().map(pve_mountpoint));
            current = line.split_once(':').and_then(|(kind, id)| {
                PVE_MOUNTED_KINDS
                    .contains(&kind.trim())
                    .then(|| (id.trim().to_owned(), None))
            });
        } else if let Some((_, path)) = current.as_mut()
            && let Some(p) = trimmed.strip_prefix("path ")
        {
            *path = Some(p.trim().to_owned());
        }
    }
    out.extend(current.map(pve_mountpoint));
    out
}

fn pve_mountpoint((id, path): (String, Option<String>)) -> String {
    path.unwrap_or_else(|| format!("/mnt/pve/{id}"))
}

#[derive(Debug, Clone, Copy)]
pub struct MasterFiles<'a> {
    pub map_dir: &'a str,
    pub own_map: &'a str,
    pub read: fn(&str) -> String,
    pub list_dir: fn(&str) -> Vec<String>,
}

impl MasterFiles<'_> {
    fn resolve(&self, map: &str) -> String {
        if map.starts_with('/') {
            map.to_owned()
        } else {
            format!("{}/{map}", self.map_dir.trim_end_matches('/'))
        }
    }

    fn collect(&self, path: &str, seen: &mut BTreeSet<String>, out: &mut Vec<(String, String)>) {
        if !seen.insert(norm_path(path)) {
            return;
        }
        let contents = (self.read)(path);
        for l in live_lines(&contents) {
            let mut fields = l.split_whitespace();
            let Some(root) = fields.next() else {
                continue;
            };
            if let Some(dir) = root.strip_prefix("+dir:") {
                for file in (self.list_dir)(dir)
                    .iter()
                    .filter(|f| f.ends_with(".autofs"))
                {
                    self.collect(file, seen, out);
                }
                continue;
            }
            if let Some(include) = root.strip_prefix('+') {
                self.collect(&self.resolve(include), seen, out);
                continue;
            }
            let Some(map) = fields.next() else {
                continue;
            };
            if map.starts_with('-') || map.starts_with('+') {
                continue;
            }
            let path = self.resolve(map);
            if !same_path(&path, self.own_map) {
                out.push((root.to_owned(), path));
            }
        }
    }
}

#[must_use]
pub fn master_maps(master_path: &str, files: &MasterFiles<'_>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    files.collect(master_path, &mut BTreeSet::new(), &mut out);
    out
}

#[must_use]
pub fn automount_manages(map: &AutomountMap, target: &str) -> bool {
    let target = norm_path(target);
    let key = if map.mount_root == "/-" {
        target
    } else {
        match target
            .strip_prefix(&norm_path(&map.mount_root))
            .and_then(|rest| rest.strip_prefix('/'))
        {
            Some(rest) if !rest.is_empty() => rest.to_owned(),
            _ => return false,
        }
    };
    live_lines(&map.contents).any(|l| {
        l.split_whitespace()
            .next()
            .is_some_and(|k| same_path(k, &key) || k == "*")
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
    let units = systemd_unit_names(target);
    found.extend(
        sources
            .systemd_units
            .iter()
            .filter(|path| {
                Path::new(path)
                    .file_name()
                    .is_some_and(|n| units.iter().any(|u| *n == **u))
            })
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
    if pve_storage_mountpoints(&sources.pve_storage)
        .iter()
        .any(|m| same_path(m, target))
    {
        found.push(OtherManager::Proxmox {
            file: PVE_STORAGE_CFG.to_owned(),
        });
    }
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
                systemd_unit_names(t)
                    .into_iter()
                    .flat_map(|unit| SYSTEMD_UNIT_DIRS.map(|dir| format!("{dir}/{unit}")))
            })
            .filter(|p| Path::new(p).is_file())
            .collect(),
        HostPlatform::Macos => Vec::new(),
    };
    let list_dir = |dir: &str| -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|entries| {
                let mut files: Vec<String> = entries
                    .filter_map(|e| Some(e.ok()?.path().to_str()?.to_owned()))
                    .collect();
                files.sort();
                files
            })
            .unwrap_or_default()
    };
    let files = MasterFiles {
        map_dir,
        own_map: crate::autofs::MAP_FILE,
        read,
        list_dir,
    };
    let automount_maps = master_maps(master_path, &files)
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
        pve_storage: match platform {
            HostPlatform::Linux => read(PVE_STORAGE_CFG),
            HostPlatform::Macos => String::new(),
        },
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
            OtherManager::Proxmox { file } => steps
                .step(
                    format!("Remove the Proxmox storage mounted at {target}"),
                    "Remove the storage under Datacenter > Storage (or with pvesm remove); Proxmox then stops mounting it.",
                )
                .file(file.clone()),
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
        const MASTER: &str = "\
+auto_master
/net\t-hosts\t-nobrowse
/home\tauto_home\t-nobrowse
/-\tauto_smb\t-nosuid
/-\t/etc/auto.orca
/Volumes/nas\tauto_nas
";
        let read = |p: &str| {
            if p == "/etc/auto_master" {
                MASTER.to_owned()
            } else {
                String::new()
            }
        };
        let maps = master_maps("/etc/auto_master", &files(read, |_| Vec::new()));
        assert_eq!(
            maps,
            [
                ("/home".to_owned(), "/etc/auto_home".to_owned()),
                ("/-".to_owned(), "/etc/auto_smb".to_owned()),
                ("/Volumes/nas".to_owned(), "/etc/auto_nas".to_owned()),
            ]
        );
    }

    fn files(read: fn(&str) -> String, list_dir: fn(&str) -> Vec<String>) -> MasterFiles<'static> {
        MasterFiles {
            map_dir: "/etc",
            own_map: "/etc/auto.orca",
            read,
            list_dir,
        }
    }

    #[test]
    fn master_includes_and_drop_in_dirs_are_expanded() {
        let read = |p: &str| {
            match p {
                "/etc/auto.master" => "+dir:/etc/auto.master.d\n+auto.extra\n+auto.master\n",
                "/etc/auto.master.d/nas.autofs" => "/-\t/etc/auto.nas\n",
                "/etc/auto.master.d/orca.autofs" => "/-\t/etc//./auto.orca --timeout=0\n",
                "/etc/auto.master.d/notes.txt" => "/-\t/etc/auto.ignored\n",
                "/etc/auto.extra" => "/srv\tauto.srv\n",
                _ => "",
            }
            .to_owned()
        };
        let list_dir = |d: &str| {
            assert_eq!(d, "/etc/auto.master.d");
            ["nas.autofs", "notes.txt", "orca.autofs"]
                .map(|f| format!("{d}/{f}"))
                .to_vec()
        };
        assert_eq!(
            master_maps("/etc/auto.master", &files(read, list_dir)),
            [
                ("/-".to_owned(), "/etc/auto.nas".to_owned()),
                ("/srv".to_owned(), "/etc/auto.srv".to_owned()),
            ]
        );
    }

    #[test]
    fn proxmox_storage_marks_its_mountpoint_foreign() {
        let cfg = "\
dir: local
\tpath /var/lib/vz
\tcontent iso

cifs: willow-backups
\tserver 10.0.0.10
\tshare backups

nfs: maple
\texport /mnt/user/media
\tpath /mnt/pve/maple-media
";
        assert_eq!(
            pve_storage_mountpoints(cfg),
            ["/mnt/pve/willow-backups", "/mnt/pve/maple-media"]
        );
        let sources = ManagerSources {
            pve_storage: cfg.to_owned(),
            ..ManagerSources::default()
        };
        assert_eq!(
            other_managers("/mnt/pve/willow-backups/", &sources),
            [OtherManager::Proxmox {
                file: "/etc/pve/storage.cfg".to_owned()
            }]
        );
        assert!(other_managers("/var/lib/vz", &sources).is_empty());
    }

    #[test]
    fn automount_and_generated_units_are_reported() {
        let sources = ManagerSources {
            systemd_units: vec![
                "/etc/systemd/system/mnt-data.automount".to_owned(),
                "/run/systemd/generator/mnt-media.mount".to_owned(),
            ],
            ..ManagerSources::default()
        };
        assert_eq!(other_managers("/mnt/data", &sources).len(), 1);
        assert_eq!(other_managers("/mnt//media", &sources).len(), 1);
        assert!(other_managers("/mnt/backups", &sources).is_empty());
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

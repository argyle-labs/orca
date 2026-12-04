use std::path::{Component, Path, PathBuf};

pub const DENIED_ROOTS: &[&str] = &[
    "/etc",
    "/root",
    "/proc",
    "/sys",
    "/dev",
    "/boot",
    "/run",
    "/var/run",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/opt/orca",
    "/var/spool",
    "/var/lib/docker",
    "/var/lib/containerd",
    "/var/lib/containers",
    "/var/lib/lxc",
    "/var/lib/libvirt",
    "/var/lib/orca",
    "/private/etc",
    "/private/var/root",
    "/private/var/db",
    "/Library/Keychains",
];

pub const DENIED_ENTRIES: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".orca",
    "Library/Keychains",
    ".aws",
    ".docker",
    ".kube",
    ".config",
    ".config/gcloud",
    ".config/gh",
    ".config/op",
    ".config/rclone",
    ".local/share",
    ".local/share/keyrings",
    ".local/share/containers",
    ".netrc",
    ".password-store",
    ".git-credentials",
    ".pgpass",
    ".npmrc",
    ".cargo/credentials.toml",
    ".azure",
    ".terraform.d",
];

pub const HOME_PARENTS: &[&str] = &["/home", "/Users"];

pub fn folded_segments(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

pub fn folded_starts_with(path: &Path, prefix: &Path) -> bool {
    let (p, pre) = (folded_segments(path), folded_segments(prefix));
    p.len() >= pre.len() && p.iter().zip(pre.iter()).all(|(a, b)| a == b)
}

fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn entry_segments(entry: &str) -> Vec<String> {
    entry.split('/').map(str::to_ascii_lowercase).collect()
}

pub fn denied_entry_in(path: &Path) -> Option<&'static str> {
    let segments = folded_segments(path);
    DENIED_ENTRIES.iter().copied().find(|entry| {
        let pat = entry_segments(entry);
        segments.windows(pat.len()).any(|w| w == &pat[..])
    })
}

fn folded_child_exists(dir: &Path, rest: &[String]) -> bool {
    let Some((head, tail)) = rest.split_first() else {
        return true;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.filter_map(|e| e.ok()).any(|e| {
        e.file_name().to_string_lossy().to_ascii_lowercase() == *head
            && folded_child_exists(&e.path(), tail)
    })
}

pub fn denied_entry_below(dir: &Path) -> Option<&'static str> {
    let names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_ascii_lowercase())
        .collect();
    DENIED_ENTRIES.iter().copied().find(|entry| {
        let pat = entry_segments(entry);
        names.contains(&pat[0]) && folded_child_exists(dir, &pat)
    })
}

pub fn is_home_parent_segment(segment: &str) -> bool {
    HOME_PARENTS
        .iter()
        .any(|h| h.trim_start_matches('/').eq_ignore_ascii_case(segment))
}

pub fn is_bare_home(path: &Path) -> bool {
    HOME_PARENTS
        .iter()
        .flat_map(|h| [PathBuf::from(h), resolved(Path::new(h))])
        .any(|h| path == h || path.parent() == Some(h.as_path()))
}

pub fn denied_root_hit(path: &Path, extra: &[PathBuf]) -> Option<PathBuf> {
    DENIED_ROOTS
        .iter()
        .map(PathBuf::from)
        .chain(extra.iter().cloned())
        .flat_map(|d| [d.clone(), resolved(&d)])
        .find(|d| folded_starts_with(path, d) || folded_starts_with(d, path))
}

pub fn is_denied(path: &Path, extra: &[PathBuf]) -> bool {
    path.parent().is_none()
        || denied_root_hit(path, extra).is_some()
        || is_bare_home(path)
        || denied_entry_in(path).is_some()
        || denied_entry_below(path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denies_system_roots_in_both_directions_and_case_folded() {
        for p in [
            "/",
            "/etc",
            "/ETC/ssh",
            "/usr/local",
            "/var/lib/docker/x",
            "/opt/orca/x",
        ] {
            assert!(is_denied(Path::new(p), &[]), "{p}");
        }
        assert!(is_denied(Path::new("/var/lib"), &[]));
        assert!(is_denied(Path::new("/opt"), &[]));
        assert!(!is_denied(Path::new("/opt/stacks"), &[]));
    }

    #[test]
    fn denies_extra_roots() {
        let extra = [PathBuf::from("/srv/orca-home")];
        assert!(is_denied(Path::new("/srv/orca-home/x"), &extra));
        assert!(!is_denied(Path::new("/srv/other"), &extra));
    }

    #[test]
    fn denies_bare_home_but_not_a_subdir() {
        for p in ["/home", "/home/u", "/Users", "/Users/u"] {
            assert!(is_bare_home(Path::new(p)), "{p}");
            assert!(is_denied(Path::new(p), &[]), "{p}");
        }
        assert!(!is_bare_home(Path::new("/home/u/stacks")));
    }

    #[test]
    fn home_parent_segments_fold_case() {
        assert!(is_home_parent_segment("home"));
        assert!(is_home_parent_segment("users"));
        assert!(!is_home_parent_segment("srv"));
    }

    #[test]
    fn denies_credential_segments_anywhere() {
        for p in [
            "/home/u/.ssh",
            "/srv/x/.AWS/y",
            "/srv/x/.config/gcloud",
            "/srv/x/Library/Keychains",
            "/srv/x/.local/share/keyrings",
        ] {
            assert!(denied_entry_in(Path::new(p)).is_some(), "{p}");
        }
        assert!(denied_entry_in(Path::new("/srv/x/config")).is_none());
    }

    #[test]
    fn denies_a_dir_holding_a_credential_entry() {
        let t = std::env::temp_dir().join(format!("orca-hostpaths-{}", std::process::id()));
        std::fs::create_dir_all(t.join(".SSH")).unwrap();
        assert_eq!(denied_entry_below(&t), Some(".ssh"));
        assert!(is_denied(&t, &[]));
        std::fs::remove_dir_all(&t).unwrap();
    }
}

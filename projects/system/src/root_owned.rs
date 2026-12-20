pub fn parse_allowlist(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or_default().trim())
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn check_root_only_writable(path: &str, owner_uid: u32, mode: u32) -> Result<(), String> {
    if owner_uid != 0 {
        return Err(format!(
            "{path} is owned by uid {owner_uid}, not root; refusing to trust it"
        ));
    }
    if mode & 0o022 != 0 {
        return Err(format!(
            "{path} is group/world-writable (mode {:o}); refusing to trust it",
            mode & 0o7777
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub fn load_root_owned_list(list: &str) -> Result<Vec<String>, String> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let path = std::path::Path::new(list);
    for dir in path
        .ancestors()
        .skip(1)
        .filter(|d| *d != std::path::Path::new("/"))
    {
        let shown = dir.display().to_string();
        let meta = std::fs::symlink_metadata(dir).map_err(|e| format!("stat {shown}: {e}"))?;
        if !meta.is_dir() {
            return Err(format!("{shown} is not a directory; refusing to trust it"));
        }
        check_root_only_writable(&shown, meta.uid(), meta.mode())?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| format!("open {list}: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("fstat {list}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{list} is not a regular file"));
    }
    check_root_only_writable(list, meta.uid(), meta.mode())?;
    let mut text = String::new();
    file.take(64 * 1024)
        .read_to_string(&mut text)
        .map_err(|e| format!("read {list}: {e}"))?;
    Ok(parse_allowlist(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_parses_logins_and_ignores_comments() {
        let a = parse_allowlist("# managed\nbackup\n\n  media  # arr stack\n");
        assert_eq!(a, vec!["backup".to_owned(), "media".to_owned()]);
    }

    #[test]
    fn allowlist_and_its_dirs_must_be_root_owned_and_not_group_or_world_writable() {
        let f = "/etc/orca/cron-users";
        assert!(check_root_only_writable(f, 0, 0o100_644).is_ok());
        assert!(check_root_only_writable(f, 0, 0o100_600).is_ok());
        assert!(check_root_only_writable(f, 1000, 0o100_644).is_err());
        assert!(check_root_only_writable(f, 0, 0o100_664).is_err());
        assert!(check_root_only_writable(f, 0, 0o100_646).is_err());
        assert!(check_root_only_writable("/etc/orca", 0, 0o040_755).is_ok());
        assert!(check_root_only_writable("/etc/orca", 0, 0o041_777).is_err());
        assert!(check_root_only_writable("/etc", 999, 0o040_755).is_err());
    }
}

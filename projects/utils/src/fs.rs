use anyhow::{Context, Result, bail};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::Path;

pub use crate::atomic::write_mode as write_atomic;

pub fn read_regular_nofollow(path: &Path) -> Result<File> {
    let before = fs::symlink_metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if !before.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = opts
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let after = f.metadata()?;
    if !after.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (after.dev(), after.ino()) != (before.dev(), before.ino()) {
            bail!("{} changed while opening it", path.display());
        }
    }
    Ok(f)
}

pub fn read_to_string_opt(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

#[derive(Debug)]
pub struct FileLock {
    _file: File,
}

impl FileLock {
    pub fn acquire(path: &Path) -> Result<Self> {
        let file = open_lock_file(path)?;
        file.lock()
            .with_context(|| format!("lock {}", path.display()))?;
        Ok(Self { _file: file })
    }

    pub fn try_acquire(path: &Path) -> Result<Option<Self>> {
        let file = open_lock_file(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => {
                Err(e).with_context(|| format!("lock {}", path.display()))
            }
        }
    }
}

fn open_lock_file(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("open lock {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn a_held_lock_refuses_a_second_holder_until_dropped() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("locks").join("a.lock");
        let held = FileLock::acquire(&path).unwrap();
        assert!(FileLock::try_acquire(&path).unwrap().is_none());
        drop(held);
        assert!(FileLock::try_acquire(&path).unwrap().is_some());
    }

    #[test]
    fn read_to_string_opt_maps_missing_to_none() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("f");
        assert_eq!(read_to_string_opt(&path).unwrap(), None);
        fs::write(&path, "x").unwrap();
        assert_eq!(read_to_string_opt(&path).unwrap().as_deref(), Some("x"));
        assert!(read_to_string_opt(dir.path()).is_err());
    }

    #[test]
    fn read_regular_nofollow_reads_files_and_refuses_the_rest() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("f");
        fs::write(&file, b"x").unwrap();
        assert!(read_regular_nofollow(&file).is_ok());
        assert!(read_regular_nofollow(dir.path()).is_err());
        #[cfg(unix)]
        {
            let link = dir.path().join("l");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(read_regular_nofollow(&link).is_err());
        }
    }

    #[test]
    fn write_atomic_replaces_with_the_given_mode() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sub").join("f");
        write_atomic(&path, b"one", 0o600).unwrap();
        write_atomic(&path, b"two", 0o600).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}

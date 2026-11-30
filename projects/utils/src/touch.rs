//! Symlink-refusing create-or-refresh of a file under a trusted root.

use std::ffi::{CStr, CString, OsStr};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

/// Outcome of [`touch_nofollow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touched {
    Created,
    Refreshed,
}

/// Create `root/rel` (mode 0600) or refresh its timestamps, refusing a symlink at `root`, any component of `rel`, or the final name; `rel` must be plain relative components.
pub fn touch_nofollow(root: &Path, rel: &Path) -> io::Result<Touched> {
    let parts = rel
        .components()
        .map(|c| match c {
            Component::Normal(n) => Ok(n),
            _ => Err(invalid(format!(
                "{} has a non-plain component",
                rel.display()
            ))),
        })
        .collect::<io::Result<Vec<&OsStr>>>()?;
    let (name, dirs) = parts
        .split_last()
        .ok_or_else(|| invalid(format!("{} names no file", rel.display())))?;
    let dir_flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
    let mut dir = open_at(libc::AT_FDCWD, &cstr(root.as_os_str())?, dir_flags)?;
    for d in dirs {
        dir = open_at(dir.as_raw_fd(), &cstr(d)?, dir_flags)?;
    }
    let name = cstr(name)?;
    let dirfd = dir.as_raw_fd();
    let create = || {
        open_at(
            dirfd,
            &name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
        )
    };
    match create() {
        Ok(_) => return Ok(Touched::Created),
        Err(e) if e.raw_os_error() == Some(libc::EEXIST) => {}
        Err(e) => return Err(e),
    }
    match refresh(dirfd, &name) {
        Ok(()) => Ok(Touched::Refreshed),
        Err(e) if matches!(e.raw_os_error(), Some(libc::EPERM | libc::EACCES)) => {
            if !regular_at(dirfd, &name) {
                return Err(not_regular());
            }
            if unsafe { libc::unlinkat(dirfd, name.as_ptr(), 0) } != 0 {
                return Err(io::Error::last_os_error());
            }
            create()?;
            Ok(Touched::Refreshed)
        }
        Err(e) => Err(e),
    }
}

fn refresh(dirfd: libc::c_int, name: &CStr) -> io::Result<()> {
    let file = std::fs::File::from(open_at(
        dirfd,
        name,
        libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
    )?);
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    if unsafe { libc::futimens(file.as_raw_fd(), std::ptr::null()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn regular_at(dirfd: libc::c_int, name: &CStr) -> bool {
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        libc::fstatat(dirfd, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) == 0
            && (st.st_mode & libc::S_IFMT) == libc::S_IFREG
    }
}

fn open_at(dirfd: libc::c_int, name: &CStr, flags: libc::c_int) -> io::Result<OwnedFd> {
    let fd = unsafe {
        libc::openat(
            dirfd,
            name.as_ptr(),
            flags | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn cstr(s: &OsStr) -> io::Result<CString> {
    CString::new(s.as_bytes()).map_err(|_| invalid("path contains NUL".into()))
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::{Duration, SystemTime};

    fn stamp(p: &Path) -> SystemTime {
        std::fs::metadata(p).unwrap().modified().unwrap()
    }

    fn age(p: &Path) -> SystemTime {
        let old = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::open(p).unwrap().set_modified(old).unwrap();
        old
    }

    #[test]
    fn creates_0600_then_refresh_advances_mtime() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("a/b")).unwrap();
        let rel = Path::new("a/b/flag");
        assert_eq!(touch_nofollow(d.path(), rel).unwrap(), Touched::Created);
        let p = d.path().join(rel);
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let old = age(&p);
        assert_eq!(touch_nofollow(d.path(), rel).unwrap(), Touched::Refreshed);
        assert!(stamp(&p) > old + Duration::from_secs(3000));
    }

    #[test]
    fn read_only_file_is_refreshed() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("flag");
        std::fs::write(&p, "").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o444)).unwrap();
        let old = age(&p);
        assert_eq!(
            touch_nofollow(d.path(), Path::new("flag")).unwrap(),
            Touched::Refreshed
        );
        assert!(std::fs::symlink_metadata(&p).unwrap().is_file());
        assert!(stamp(&p) > old + Duration::from_secs(3000));
    }

    #[test]
    fn symlinked_root_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let link = d.path().join("link");
        symlink(&root, &link).unwrap();
        assert!(touch_nofollow(&link, Path::new("x")).is_err());
        assert!(!root.join("x").exists());
    }

    #[test]
    fn symlinked_component_and_final_name_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let (root, outside) = (d.path().join("root"), d.path().join("outside"));
        std::fs::create_dir_all(root.join("j")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        symlink(&outside, root.join("evil")).unwrap();
        assert!(touch_nofollow(&root, Path::new("evil/f")).is_err());
        symlink(outside.join("target"), root.join("j/f")).unwrap();
        assert!(touch_nofollow(&root, Path::new("j/f")).is_err());
        std::fs::write(outside.join("real"), "").unwrap();
        symlink(outside.join("real"), root.join("j/g")).unwrap();
        assert!(touch_nofollow(&root, Path::new("j/g")).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn directory_at_the_name_is_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("dir")).unwrap();
        assert!(touch_nofollow(d.path(), Path::new("dir")).is_err());
    }

    #[test]
    fn non_plain_components_are_refused() {
        let d = tempfile::tempdir().unwrap();
        for rel in ["../x", "a/../x", "./x", "/abs", ""] {
            assert!(touch_nofollow(d.path(), Path::new(rel)).is_err(), "{rel}");
        }
    }
}

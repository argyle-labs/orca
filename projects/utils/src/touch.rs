//! Symlink-refusing create-or-refresh of a file under a trusted root.

use std::ffi::{CStr, CString, OsStr};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// Outcome of [`touch_nofollow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touched {
    Created,
    Refreshed,
}

/// Create `root/rel` (mode 0600 (before umask)) or set an existing regular file's timestamps to now. Unix-only.
///
/// No symlink is followed at the last component of `root`, any component of `rel`, or the
/// final name; ancestors of `root` are trusted. `rel` must be plain relative components and
/// its directories must exist (ENOENT otherwise; none are created). An existing file is never
/// opened or deleted, and refresh errors (e.g. caller not owner) propagate. Hard links at the
/// final name are not detected.
pub fn touch_nofollow(root: &Path, rel: &Path) -> io::Result<Touched> {
    let parts = rel
        .components()
        .map(|c| match c {
            Component::Normal(n) => Ok(n),
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => Err(invalid(format!(
                "{} has a non-plain component",
                rel.display()
            ))),
        })
        .collect::<io::Result<Vec<&OsStr>>>()?;
    let (name, dirs) = parts
        .split_last()
        .ok_or_else(|| invalid(format!("{} names no file", rel.display())))?;
    let dir_flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
    let root: PathBuf = root.components().collect();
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
    refresh(dirfd, &name)?;
    Ok(Touched::Refreshed)
}

fn refresh(dirfd: libc::c_int, name: &CStr) -> io::Result<()> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dirfd, name.as_ptr(), &raw mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(not_regular());
    }
    // A swap after the fstatat only retimes whatever inode is now at the name; nothing is opened or followed.
    if unsafe {
        libc::utimensat(
            dirfd,
            name.as_ptr(),
            std::ptr::null(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn open_at(dirfd: libc::c_int, name: &CStr, flags: libc::c_int) -> io::Result<OwnedFd> {
    let fd = unsafe {
        libc::openat(
            dirfd,
            name.as_ptr(),
            flags | libc::O_CLOEXEC,
            libc::c_uint::from(0o600_u16),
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
    io::Error::new(io::ErrorKind::AlreadyExists, "not a regular file")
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
        let old = SystemTime::now() - Duration::from_hours(1);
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
        assert!(stamp(&p) > old + Duration::from_mins(50));
    }

    fn errno(r: io::Result<Touched>) -> i32 {
        r.unwrap_err().raw_os_error().unwrap()
    }

    fn refused_not_regular(r: io::Result<Touched>) {
        let e = r.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert!(e.raw_os_error().is_none());
    }

    #[test]
    fn read_only_file_keeps_content_and_inode() {
        use std::os::unix::fs::MetadataExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("flag");
        std::fs::write(&p, "keep").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o444)).unwrap();
        let ino = std::fs::metadata(&p).unwrap().ino();
        let old = age(&p);
        assert_eq!(
            touch_nofollow(d.path(), Path::new("flag")).unwrap(),
            Touched::Refreshed
        );
        let m = std::fs::symlink_metadata(&p).unwrap();
        assert!(m.is_file());
        assert_eq!(m.ino(), ino);
        assert_eq!(m.permissions().mode() & 0o777, 0o444);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "keep");
        assert!(stamp(&p) > old + Duration::from_mins(50));
    }

    #[test]
    fn fifo_at_the_name_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let p = cstr(d.path().join("fifo").as_os_str()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(p.as_ptr(), 0o600) }, 0);
        refused_not_regular(touch_nofollow(d.path(), Path::new("fifo")));
    }

    #[test]
    fn missing_directory_is_not_created() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            errno(touch_nofollow(d.path(), Path::new("nope/f"))),
            libc::ENOENT
        );
        assert!(!d.path().join("nope").exists());
    }

    #[test]
    fn symlinked_root_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let link = d.path().join("link");
        symlink(&root, &link).unwrap();
        assert!(matches!(
            errno(touch_nofollow(&link, Path::new("x"))),
            libc::ELOOP | libc::ENOTDIR
        ));
        let slashed = d.path().join("link/");
        assert!(matches!(
            errno(touch_nofollow(&slashed, Path::new("x"))),
            libc::ELOOP | libc::ENOTDIR
        ));
        assert!(!root.join("x").exists());
    }

    #[test]
    fn symlinked_component_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let (root, outside) = (d.path().join("root"), d.path().join("outside"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        symlink(&outside, root.join("evil")).unwrap();
        assert!(matches!(
            errno(touch_nofollow(&root, Path::new("evil/f"))),
            libc::ELOOP | libc::ENOTDIR
        ));
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn symlink_at_final_name_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let (root, outside) = (d.path().join("root"), d.path().join("outside"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        symlink(outside.join("target"), root.join("dangling")).unwrap();
        refused_not_regular(touch_nofollow(&root, Path::new("dangling")));
        std::fs::write(outside.join("real"), "").unwrap();
        let old = age(&outside.join("real"));
        symlink(outside.join("real"), root.join("live")).unwrap();
        refused_not_regular(touch_nofollow(&root, Path::new("live")));
        assert_eq!(stamp(&outside.join("real")), old);
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn directory_at_the_name_is_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("dir")).unwrap();
        refused_not_regular(touch_nofollow(d.path(), Path::new("dir")));
    }

    #[test]
    fn non_plain_components_are_refused() {
        let d = tempfile::tempdir().unwrap();
        for rel in ["../x", "a/../x", "./x", "/abs", ""] {
            let e = touch_nofollow(d.path(), Path::new(rel)).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{rel}");
        }
    }
}

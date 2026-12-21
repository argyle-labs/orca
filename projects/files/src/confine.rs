use anyhow::{Context, Result};
use rustix::fs::{AtFlags, CWD, Dir, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::fs::File;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

fn escape(rel: &Path, why: &str) -> anyhow::Error {
    contract::OrcaError::forbidden(format!(
        "files: {} {why} its registered root",
        rel.display()
    ))
    .into()
}

fn open_at(
    dir: Option<&OwnedFd>,
    name: &Path,
    flags: OFlags,
) -> std::result::Result<OwnedFd, Errno> {
    let flags = flags | OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let base = dir.map_or(CWD, AsFd::as_fd);
    rustix::fs::openat(base, name, flags, Mode::empty())
}

pub fn open_beneath(root: &Path, rel: &Path) -> Result<File> {
    let mut stack = vec![open_at(None, root, OFlags::DIRECTORY).map_err(std::io::Error::from)?];
    let comps: Vec<Component<'_>> = rel.components().collect();
    for (i, comp) in comps.iter().enumerate() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                return Err(escape(rel, "is absolute, not relative to"));
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.len() == 1 {
                    return Err(escape(rel, "climbs out of"));
                }
                stack.pop();
            }
            Component::Normal(name) => {
                let last = i + 1 == comps.len();
                let flags = OFlags::NOFOLLOW
                    | if last {
                        OFlags::empty()
                    } else {
                        OFlags::DIRECTORY
                    };
                let top = stack.last().context("confinement lost its root fd")?;
                match open_at(Some(top), Path::new(name), flags) {
                    Ok(fd) => stack.push(fd),
                    Err(Errno::LOOP) => {
                        return Err(escape(rel, "passes through a symlink in"));
                    }
                    Err(Errno::NOTDIR) if !last => {
                        let walked: PathBuf = comps.iter().take(i + 1).collect();
                        let lstat = std::fs::symlink_metadata(root.join(walked));
                        if lstat.is_ok_and(|m| m.file_type().is_symlink()) {
                            return Err(escape(rel, "passes through a symlink in"));
                        }
                        return Err(std::io::Error::from(Errno::NOTDIR).into());
                    }
                    Err(e) => return Err(std::io::Error::from(e).into()),
                }
            }
        }
    }
    let file = File::from(stack.pop().context("confinement lost its root fd")?);
    let ft = file.metadata()?.file_type();
    if !ft.is_file() && !ft.is_dir() {
        return Err(contract::OrcaError::forbidden(format!(
            "files: {} is not a regular file or directory",
            rel.display()
        ))
        .into());
    }
    Ok(file)
}

#[must_use]
pub fn relative_to_root(root: &Path, path: &Path) -> Option<PathBuf> {
    let canonical = root.canonicalize().ok();
    [Some(root.to_path_buf()), canonical]
        .into_iter()
        .flatten()
        .find_map(|r| path.strip_prefix(&r).ok().map(Path::to_path_buf))
}

#[must_use]
pub fn outside_roots(path: &Path) -> anyhow::Error {
    contract::OrcaError::forbidden(format!(
        "files: {} is outside every registered root",
        path.display()
    ))
    .into()
}

pub fn read_dir_names(dir: &File) -> Result<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(dir).map_err(std::io::Error::from)? {
        let entry = entry.map_err(std::io::Error::from)?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            names.push(std::ffi::OsStr::from_bytes(name).to_owned());
        }
    }
    Ok(names)
}

pub fn lstat_at(dir: &File, name: &std::ffi::OsStr) -> Result<Stat> {
    Ok(rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(std::io::Error::from)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;

    fn scratch(tag: &str) -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix(&format!("orca-confine-{tag}-"))
            .tempdir()
            .unwrap()
    }

    fn assert_forbidden(res: Result<File>) {
        let err = res.expect_err("must be refused");
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .unwrap_or_else(|| panic!("not an OrcaError: {err}"));
        assert_eq!(oe.kind, contract::ErrorKind::Forbidden, "{oe}");
    }

    #[test]
    fn opens_files_and_dirs_beneath_the_root() {
        let t = scratch("ok");
        fs::create_dir(t.path().join("a")).unwrap();
        fs::write(t.path().join("a").join("f.md"), "hi").unwrap();
        let mut s = String::new();
        open_beneath(t.path(), Path::new("a/f.md"))
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "hi");
        // `..` that stays inside the root is fine.
        open_beneath(t.path(), Path::new("a/../a/./f.md")).unwrap();
        assert!(
            open_beneath(t.path(), Path::new(""))
                .unwrap()
                .metadata()
                .unwrap()
                .is_dir()
        );
    }

    #[test]
    fn dot_dot_out_of_the_root_is_refused() {
        let t = scratch("dotdot");
        let root = t.path().join("root");
        fs::create_dir_all(root.join("x")).unwrap();
        fs::write(t.path().join("secret"), "s").unwrap();
        assert_forbidden(open_beneath(&root, Path::new("../secret")));
        assert_forbidden(open_beneath(&root, Path::new("x/../../secret")));
    }

    #[test]
    fn absolute_rel_is_refused() {
        let t = scratch("abs");
        assert_forbidden(open_beneath(t.path(), Path::new("/etc/hosts")));
    }

    #[test]
    fn symlinks_are_refused_final_and_mid_path() {
        let t = scratch("link");
        let root = t.path().join("root");
        let outside = t.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), root.join("f")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("d")).unwrap();
        assert_forbidden(open_beneath(&root, Path::new("f")));
        assert_forbidden(open_beneath(&root, Path::new("d/secret")));
        assert_forbidden(open_beneath(&root, Path::new("d")));
    }

    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let t = scratch("fifo");
        let made = utils::command::new("mkfifo")
            .arg(t.path().join("pipe"))
            .status()
            .unwrap();
        assert!(made.success());
        assert_forbidden(open_beneath(t.path(), Path::new("pipe")));
    }

    #[test]
    fn missing_is_not_found() {
        let t = scratch("missing");
        let err = open_beneath(t.path(), Path::new("nope")).unwrap_err();
        assert_eq!(
            err.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[test]
    fn relative_to_root_matches_either_spelling() {
        let t = scratch("rel");
        let canon = t.path().canonicalize().unwrap();
        assert_eq!(
            relative_to_root(t.path(), &t.path().join("a/b")).unwrap(),
            Path::new("a/b")
        );
        assert_eq!(
            relative_to_root(t.path(), &canon.join("a")).unwrap(),
            Path::new("a")
        );
        assert!(relative_to_root(t.path(), Path::new("/etc/hosts")).is_none());
    }
}

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

pub use utils::host_paths::{
    DENIED_ENTRIES, DENIED_ROOTS, HOME_PARENTS, denied_entry_below, denied_entry_in,
    denied_root_hit, folded_segments, folded_starts_with, is_bare_home, is_denied,
};

pub const DEFAULT_ALLOWED_PARENTS: &[&str] = &["/opt", "/srv"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RootError {
    #[error("{kind} {root:?} is empty or contains a NUL, '.' or '..'")]
    Malformed { kind: String, root: String },
    #[error("{kind} {root:?} is not an absolute path")]
    NotAbsolute { kind: String, root: String },
    #[error("{kind} {root:?} does not exist")]
    NotFound { kind: String, root: String },
    #[error("{kind} {root:?} is not a directory")]
    NotDirectory { kind: String, root: String },
    #[error("{kind} {root:?} cannot be read: {error}")]
    Unreadable {
        kind: String,
        root: String,
        error: String,
    },
    #[error("{kind} {root:?} is reached through a symlink")]
    Symlinked { kind: String, root: String },
    #[error("{kind} {root:?} is a bind mount of another path")]
    BindMounted { kind: String, root: String },
    #[error("{kind} {root:?} is a protected host path")]
    Denied { kind: String, root: String },
    #[error("{kind} {root:?} is not inside any allowed parent")]
    NotAllowed { kind: String, root: String },
    #[error(
        "allowed parent {parent:?} must be an absolute directory other than '/' without '.' or '..'"
    )]
    BadParent { parent: String },
    #[error("no allowed parent directory exists on this host")]
    NoParents,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ValidatedRoot(PathBuf);

impl ValidatedRoot {
    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn into_path(self) -> PathBuf {
        self.0
    }

    pub fn to_string_lossy(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }

    #[cfg(unix)]
    pub fn open(&self, rel: &Path) -> Result<File, BeneathError> {
        open_beneath(&self.0, rel)
    }
}

impl AsRef<Path> for ValidatedRoot {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Existence {
    Required,
    MayCreate,
}

fn clean_absolute(path: &str) -> Option<PathBuf> {
    if path.is_empty()
        || path.contains('\0')
        || path.split('/').any(|seg| seg == "." || seg == "..")
    {
        return None;
    }
    let p = Path::new(path);
    p.is_absolute().then(|| p.components().collect())
}

pub fn allowed_parents(extra: &[&str]) -> Result<Vec<PathBuf>, RootError> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if p.is_dir() && !out.contains(&p) {
            out.push(p);
        }
    };
    for p in DEFAULT_ALLOWED_PARENTS {
        add(PathBuf::from(p));
    }
    for p in extra {
        let clean = clean_absolute(p)
            .filter(|c| c.parent().is_some())
            .ok_or_else(|| RootError::BadParent {
                parent: (*p).to_string(),
            })?;
        add(clean);
    }
    if out.is_empty() {
        return Err(RootError::NoParents);
    }
    Ok(out)
}

fn io_error(kind: &str, root: &str, e: &io::Error) -> RootError {
    let (kind, root) = (kind.to_string(), root.to_string());
    match e.kind() {
        io::ErrorKind::NotFound => RootError::NotFound { kind, root },
        k => RootError::Unreadable {
            kind,
            root,
            error: k.to_string(),
        },
    }
}

fn resolve(
    kind: &str,
    root: &str,
    given: &Path,
    existence: Existence,
) -> Result<PathBuf, RootError> {
    let mut base = given;
    let mut tail: Vec<&OsStr> = Vec::new();
    let existing = loop {
        match base.canonicalize() {
            Ok(c) => break c,
            Err(e) if e.kind() == io::ErrorKind::NotFound && existence == Existence::MayCreate => {
                match (base.file_name(), base.parent()) {
                    (Some(name), Some(parent)) => {
                        tail.push(name);
                        base = parent;
                    }
                    _ => return Err(io_error(kind, root, &e)),
                }
            }
            Err(e) => return Err(io_error(kind, root, &e)),
        }
    };
    if !existing.is_dir() {
        return Err(RootError::NotDirectory {
            kind: kind.to_string(),
            root: root.to_string(),
        });
    }
    Ok(tail.iter().rev().fold(existing, |p, n| p.join(n)))
}

fn validate(
    kind: &str,
    root: &str,
    allowed: &[PathBuf],
    existence: Existence,
) -> Result<ValidatedRoot, RootError> {
    let err_root = || (kind.to_string(), root.to_string());
    let Some(given) = clean_absolute(root) else {
        let (kind, root) = err_root();
        let malformed = root.is_empty()
            || root.contains('\0')
            || root.split('/').any(|seg| seg == "." || seg == "..");
        return Err(if malformed {
            RootError::Malformed { kind, root }
        } else {
            RootError::NotAbsolute { kind, root }
        });
    };
    let canonical = resolve(kind, root, &given, existence)?;
    let mut inside = false;
    let mut matched = false;
    for a in allowed {
        let Ok(rel) = given.strip_prefix(a) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        inside = true;
        if a.canonicalize().is_ok_and(|ac| canonical == ac.join(rel)) {
            matched = true;
            break;
        }
    }
    let (k, r) = err_root();
    if !inside {
        return Err(RootError::NotAllowed { kind: k, root: r });
    }
    if !matched {
        tracing::debug!(root = %given.display(), canonical = %canonical.display(), "root resolves elsewhere");
        return Err(RootError::Symlinked { kind: k, root: r });
    }
    let extra: Vec<PathBuf> = utils::home::orca_home().into_iter().collect();
    if is_denied(&canonical, &extra) {
        return Err(RootError::Denied { kind: k, root: r });
    }
    if is_bind_mount(&canonical) {
        return Err(RootError::BindMounted { kind: k, root: r });
    }
    Ok(ValidatedRoot(canonical))
}

pub fn validate_root(
    kind: &str,
    root: &str,
    allowed: &[PathBuf],
) -> Result<ValidatedRoot, RootError> {
    validate(kind, root, allowed, Existence::Required)
}

pub fn validate_planned_root(
    kind: &str,
    root: &str,
    allowed: &[PathBuf],
) -> Result<ValidatedRoot, RootError> {
    validate(kind, root, allowed, Existence::MayCreate)
}

fn valid(
    kind: &str,
    roots: &[String],
    allowed: &[PathBuf],
    existence: Existence,
) -> (Vec<ValidatedRoot>, Vec<RootError>) {
    let mut ok: Vec<ValidatedRoot> = Vec::new();
    let mut bad = Vec::new();
    for r in roots {
        match validate(kind, r, allowed, existence) {
            Ok(v) if !ok.contains(&v) => ok.push(v),
            Ok(_) => {}
            Err(e) => bad.push(e),
        }
    }
    (ok, bad)
}

pub fn valid_roots(
    kind: &str,
    roots: &[String],
    allowed: &[PathBuf],
) -> (Vec<ValidatedRoot>, Vec<RootError>) {
    valid(kind, roots, allowed, Existence::Required)
}

pub fn valid_planned_roots(
    kind: &str,
    roots: &[String],
    allowed: &[PathBuf],
) -> (Vec<ValidatedRoot>, Vec<RootError>) {
    valid(kind, roots, allowed, Existence::MayCreate)
}

pub fn canonical_in_roots(dir: &str, roots: &[ValidatedRoot]) -> Option<PathBuf> {
    let path = Path::new(dir);
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    let real = path.canonicalize().ok().filter(|p| p.is_dir())?;
    roots
        .iter()
        .any(|r| {
            real.strip_prefix(r.path())
                .is_ok_and(|rel| rel.components().next().is_some())
        })
        .then_some(real)
}

fn unescape_mountinfo(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = (bytes[i] == b'\\' && i + 4 <= bytes.len())
            .then(|| std::str::from_utf8(&bytes[i + 1..i + 4]).ok())
            .flatten()
            .and_then(|d| u8::from_str_radix(d, 8).ok());
        match octal {
            Some(b) => {
                out.push(b);
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn mount_is_bind(mountinfo: &str, path: &Path) -> bool {
    mountinfo.lines().any(|line| {
        let mut f = line.split(' ');
        let (Some(fs_root), Some(mount_point)) = (f.nth(3), f.next()) else {
            return false;
        };
        Path::new(&unescape_mountinfo(mount_point)) == path && unescape_mountinfo(fs_root) != "/"
    })
}

#[cfg(target_os = "linux")]
fn is_bind_mount(path: &Path) -> bool {
    std::fs::read_to_string("/proc/self/mountinfo").is_ok_and(|m| mount_is_bind(&m, path))
}

#[cfg(not(target_os = "linux"))]
fn is_bind_mount(_path: &Path) -> bool {
    false
}

#[derive(Debug, thiserror::Error)]
pub enum BeneathError {
    #[error("path is absolute, not relative to the root")]
    Absolute,
    #[error("path climbs out of the root")]
    Climbs,
    #[error("path passes through a symlink in the root")]
    Symlink,
    #[error("path is not a regular file or directory")]
    NotRegular,
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[cfg(unix)]
fn open_at(
    dir: Option<&std::os::fd::OwnedFd>,
    name: &Path,
    flags: libc::c_int,
) -> io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(name.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let base = dir.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
    let flags = flags | libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK;
    let fd = unsafe { libc::openat(base, c.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
pub fn open_beneath(root: &Path, rel: &Path) -> Result<File, BeneathError> {
    let mut stack = vec![open_at(None, root, libc::O_DIRECTORY)?];
    let comps: Vec<Component> = rel.components().collect();
    for (i, comp) in comps.iter().enumerate() {
        match comp {
            Component::Prefix(_) | Component::RootDir => return Err(BeneathError::Absolute),
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.len() == 1 {
                    return Err(BeneathError::Climbs);
                }
                stack.pop();
            }
            Component::Normal(name) => {
                let last = i + 1 == comps.len();
                let flags = libc::O_NOFOLLOW | if last { 0 } else { libc::O_DIRECTORY };
                let top = stack.last().ok_or(BeneathError::Climbs)?;
                match open_at(Some(top), Path::new(name), flags) {
                    Ok(fd) => stack.push(fd),
                    Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
                        return Err(BeneathError::Symlink);
                    }
                    Err(e) if e.raw_os_error() == Some(libc::ENOTDIR) && !last => {
                        let lstat = std::fs::symlink_metadata(
                            root.join(comps[..=i].iter().collect::<PathBuf>()),
                        );
                        if lstat.is_ok_and(|m| m.file_type().is_symlink()) {
                            return Err(BeneathError::Symlink);
                        }
                        return Err(e.into());
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
    let file = File::from(stack.pop().ok_or(BeneathError::Climbs)?);
    let ft = file.metadata()?.file_type();
    if !ft.is_file() && !ft.is_dir() {
        return Err(BeneathError::NotRegular);
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        (t, p)
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn mkdir(p: &Path) -> PathBuf {
        std::fs::create_dir_all(p).unwrap();
        p.to_path_buf()
    }

    #[test]
    fn accepts_a_real_dir_strictly_inside_an_allowed_parent() {
        let (_t, base) = tmp();
        let root = mkdir(&base.join("stacks"));
        let got = validate_root("root", &s(&root), &[base]).unwrap();
        assert_eq!(got.path(), root);
        assert_eq!(got.to_string_lossy(), s(&root));
    }

    #[test]
    fn refuses_malformed_roots() {
        let (_t, base) = tmp();
        let allowed = [base.clone()];
        let b = s(&base);
        for bad in [
            String::new(),
            "rel/path".to_string(),
            format!("{b}/a/../a"),
            format!("{b}/a/./b"),
            format!("{b}/a\0b"),
        ] {
            assert!(
                matches!(
                    validate_root("root", &bad, &allowed),
                    Err(RootError::Malformed { .. } | RootError::NotAbsolute { .. })
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn normalizes_trailing_and_double_slashes() {
        let (_t, base) = tmp();
        let root = mkdir(&base.join("stacks"));
        for spelled in [format!("{}/", s(&root)), format!("{}//stacks", s(&base))] {
            let got = validate_root("root", &spelled, &[base.clone()]).unwrap();
            assert_eq!(got.path(), root, "{spelled}");
        }
    }

    #[test]
    fn refuses_slash_the_parent_itself_missing_and_regular_files() {
        let (_t, base) = tmp();
        let allowed = [base.clone()];
        assert!(matches!(
            validate_root("root", "/", &allowed),
            Err(RootError::NotAllowed { .. })
        ));
        assert!(matches!(
            validate_root("root", &s(&base), &allowed),
            Err(RootError::NotAllowed { .. })
        ));
        assert!(matches!(
            validate_root("root", &s(&base.join("nope")), &allowed),
            Err(RootError::NotFound { .. })
        ));
        let file = base.join("f");
        std::fs::write(&file, "x").unwrap();
        assert!(matches!(
            validate_root("root", &s(&file), &allowed),
            Err(RootError::NotDirectory { .. })
        ));
    }

    #[test]
    fn planned_roots_may_not_exist_yet_but_stay_inside_a_parent() {
        let (_t, base) = tmp();
        let allowed = [base.clone()];
        let got = validate_planned_root("root", &s(&base.join("a/b/stacks")), &allowed).unwrap();
        assert_eq!(got.path(), base.join("a/b/stacks"));
        assert!(matches!(
            validate_planned_root("root", "/nonexistent-orca-parent/x", &allowed),
            Err(RootError::NotAllowed { .. })
        ));
        assert!(validate_planned_root("root", "relative/x", &allowed).is_err());
    }

    #[test]
    fn refuses_protected_paths_and_bare_homes() {
        let (_t, base) = tmp();
        let home = mkdir(&base.join("home"));
        let allowed = [base.clone()];
        let ssh = mkdir(&base.join("x/.ssh"));
        assert!(matches!(
            validate_root("root", &s(&ssh), &allowed),
            Err(RootError::Denied { .. })
        ));
        let holder = mkdir(&base.join("holder"));
        mkdir(&holder.join(".gnupg"));
        assert!(matches!(
            validate_root("root", &s(&holder), &allowed),
            Err(RootError::Denied { .. })
        ));
        assert!(validate_root("root", &s(&home), &allowed).is_ok());
        for sys in ["/etc", "/usr", "/var", "/proc", "/root", "/home", "/Users"] {
            let parents = allowed_parents(&[]).unwrap_or_else(|_| vec![PathBuf::from("/")]);
            assert!(validate_root("root", sys, &parents).is_err(), "{sys}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_symlinked_root_and_symlinks_below_the_parent() {
        let (_t, base) = tmp();
        let real = mkdir(&base.join("real"));
        let allowed = [base.clone()];
        let link = base.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let out = base.join("etc");
        std::os::unix::fs::symlink("/etc", &out).unwrap();
        let slash = base.join("slash");
        std::os::unix::fs::symlink("/", &slash).unwrap();
        for l in [&link, &out, &slash] {
            assert!(
                matches!(
                    validate_root("root", &s(l), &allowed),
                    Err(RootError::Symlinked { .. })
                ),
                "{}",
                l.display()
            );
        }
        let nested = mkdir(&real.join("deep"));
        let mid = base.join("mid");
        std::os::unix::fs::symlink(&real, &mid).unwrap();
        let via = mid.join("deep");
        assert!(nested.is_dir());
        assert!(matches!(
            validate_root("root", &s(&via), &allowed),
            Err(RootError::Symlinked { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_allowed_parent_is_followed_but_nothing_below_it() {
        let (_t, base) = tmp();
        let real_parent = mkdir(&base.join("usr-home"));
        let parent_link = base.join("home");
        std::os::unix::fs::symlink(&real_parent, &parent_link).unwrap();
        mkdir(&real_parent.join("u/stacks"));
        let allowed = [parent_link.clone()];
        let ok = validate_root("root", &s(&parent_link.join("u/stacks")), &allowed).unwrap();
        assert_eq!(ok.path(), real_parent.join("u/stacks"));
        std::os::unix::fs::symlink(real_parent.join("u"), real_parent.join("alias")).unwrap();
        assert!(matches!(
            validate_root("root", &s(&parent_link.join("alias/stacks")), &allowed),
            Err(RootError::Symlinked { .. })
        ));
    }

    #[test]
    fn caller_parents_must_be_sound() {
        for bad in ["/", "rel", "/a/../b", "", "/a/./b"] {
            assert!(
                matches!(allowed_parents(&[bad]), Err(RootError::BadParent { .. })),
                "{bad:?}"
            );
        }
        let (_t, base) = tmp();
        let b = s(&base);
        let got = allowed_parents(&[b.as_str(), "/definitely/missing"]).unwrap();
        assert!(got.contains(&base));
        assert!(!got.iter().any(|p| p.ends_with("missing")));
    }

    #[test]
    fn valid_roots_returns_canonical_roots_and_reports_the_rest() {
        let (_t, base) = tmp();
        let good = mkdir(&base.join("g"));
        let roots = vec![s(&good), s(&good), "/var".to_string()];
        let (ok, bad) = valid_roots("discovery_root", &roots, &[base]);
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].path(), good);
        assert_eq!(bad.len(), 1);
        assert!(bad[0].to_string().contains("discovery_root \"/var\""));
    }

    #[test]
    fn canonical_in_roots_needs_a_dir_strictly_inside() {
        let (_t, base) = tmp();
        let root_dir = mkdir(&base.join("root"));
        let root = validate_root("root", &s(&root_dir), &[base.clone()]).unwrap();
        let inner = mkdir(&root_dir.join("web"));
        let roots = [root];
        assert_eq!(canonical_in_roots(&s(&inner), &roots), Some(inner.clone()));
        assert_eq!(canonical_in_roots(&s(&root_dir), &roots), None);
        assert_eq!(canonical_in_roots("relative", &roots), None);
        assert_eq!(
            canonical_in_roots(&format!("{}/../x", s(&inner)), &roots),
            None
        );
        assert_eq!(canonical_in_roots(&s(&inner), &[]), None);
        assert_eq!(canonical_in_roots("/", &roots), None);
    }

    #[cfg(unix)]
    #[test]
    fn canonical_in_roots_refuses_a_symlink_that_leaves_the_root() {
        let (_t, base) = tmp();
        let root_dir = mkdir(&base.join("root"));
        let outside = mkdir(&base.join("outside"));
        std::os::unix::fs::symlink(&outside, root_dir.join("escape")).unwrap();
        let root = validate_root("root", &s(&root_dir), &[base]).unwrap();
        assert_eq!(
            canonical_in_roots(&s(&root_dir.join("escape")), &[root]),
            None
        );
    }

    #[test]
    fn mountinfo_bind_of_a_subpath_is_detected() {
        let info = "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n40 36 8:1 /srv/data /opt/stacks rw - ext4 /dev/sda1 rw\n41 36 0:30 / /mnt/sp\\040ace rw - tmpfs tmpfs rw\n";
        assert!(mount_is_bind(info, Path::new("/opt/stacks")));
        assert!(!mount_is_bind(info, Path::new("/")));
        assert!(!mount_is_bind(info, Path::new("/mnt/sp ace")));
        assert!(!mount_is_bind(info, Path::new("/opt")));
    }

    #[cfg(unix)]
    #[test]
    fn open_beneath_stays_inside_the_root() {
        use std::io::Read;
        let (_t, base) = tmp();
        let root_dir = mkdir(&base.join("root"));
        std::fs::write(root_dir.join("f"), "hi").unwrap();
        std::fs::write(base.join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(base.join("secret"), root_dir.join("l")).unwrap();
        let root = validate_root("root", &s(&root_dir), &[base]).unwrap();
        let mut text = String::new();
        root.open(Path::new("f"))
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "hi");
        assert!(matches!(
            root.open(Path::new("../secret")),
            Err(BeneathError::Climbs)
        ));
        assert!(matches!(
            root.open(Path::new("/etc/hosts")),
            Err(BeneathError::Absolute)
        ));
        assert!(matches!(
            root.open(Path::new("l")),
            Err(BeneathError::Symlink)
        ));
        assert!(matches!(
            root.open(Path::new("nope")),
            Err(BeneathError::Io(e)) if e.kind() == io::ErrorKind::NotFound
        ));
    }
}

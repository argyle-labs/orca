//! Crash-safe file primitives — the one audited home for the safe-write and
//! verified-read patterns previously copied across plugin repos. Contents land
//! in an exclusively-created sibling temp file that is fsynced, then `rename`d
//! into place and the directory fsynced, so a concurrent reader sees either the
//! old contents or the new contents, never a half-written file, and a crash
//! never loses the rename.
//!
//! Lives in `utils` (the leaf crate) on purpose: even `utils::state` needs it,
//! and `utils` cannot depend on the `files` crate (which depends on `utils`).
//! Async writers (e.g. `system::autofs`, on `tokio::fs`) keep their own
//! variant; this is the synchronous primitive. Std-only.

use anyhow::{Context, Result, anyhow, bail};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Suffix of the checksum sidecar [`write_sidecar`] places next to an
/// artifact.
pub const SIDECAR_SUFFIX: &str = ".sha256";

/// Write `contents` to `path` atomically: exclusive temp file in the same
/// directory, fsync, rename over `path`, fsync the directory. The file is
/// created 0600 on unix — the historical default of this helper (its temp
/// files were always 0600), which callers writing private state rely on; use
/// [`write_mode`] for anything wider. The parent directory must already exist
/// (use [`write_mkdir`] otherwise).
pub fn write(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = parent_of(path);
    if !parent.exists() {
        bail!("parent directory does not exist: {}", parent.display());
    }
    replace_via_temp(path, contents, Some(0o600))
}

/// Like [`write`], creating any missing parent directories first.
pub fn write_mkdir(path: &Path, contents: &[u8]) -> Result<()> {
    mkdir_parent(path)?;
    write(path, contents)
}

/// Like [`write_mkdir`], but the file carries exactly `mode` (unix permission
/// bits). The temp file is created `O_EXCL` with `mode` already applied — and
/// corrected on the open handle where the umask filtered it — BEFORE any
/// content is written, so there is never a window where the final bytes sit
/// under wider permissions. On non-unix `mode` is ignored.
pub fn write_mode(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    mkdir_parent(path)?;
    replace_via_temp(path, contents, Some(mode))
}

/// Persist a directory's entries: a rename is only durable once its directory
/// has been fsynced.
pub fn fsync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .with_context(|| format!("fsync {}", dir.display()))
}

/// Create `path`, failing if anything is already there — including a symlink,
/// even a dangling one, so a planted link can never redirect the write. On
/// unix the file is created with `mode`, corrected on the handle where the
/// umask filtered it, before the caller writes any bytes.
pub fn open_new(path: &Path, mode: Option<u32>) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(m);
    }
    let f = opts
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        if f.metadata()?.permissions().mode() & 0o7777 != m {
            f.set_permissions(fs::Permissions::from_mode(m))
                .with_context(|| format!("set mode {m:o} on {}", path.display()))?;
        }
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(f)
}

/// A fresh exclusively-created `{prefix}<uuid>` in `dir`. The random name plus
/// `O_EXCL` means a temp path someone else planted (file or symlink) is never
/// reused.
pub fn create_temp(dir: &Path, prefix: &str, mode: Option<u32>) -> Result<(PathBuf, File)> {
    const ATTEMPTS: usize = 8;
    let mut last = None;
    for _ in 0..ATTEMPTS {
        let tmp = dir.join(format!("{prefix}{}", crate::id::new()));
        match open_new(&tmp, mode) {
            Ok(f) => return Ok((tmp, f)),
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists) =>
            {
                last = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("no temp name available in {}", dir.display())))
}

/// Write a checksum sidecar for `artifact`, atomically, at
/// `<artifact>.sha256`. The body is `<hex>  <basename>\n`, so
/// `sha256sum -c <sidecar>` verifies the artifact too. Returns the sidecar
/// path.
///
/// Trust model: the sidecar detects corruption and truncation (bit rot, a
/// short copy, a full disk). It does not authenticate: anyone who can rewrite
/// the artifact can rewrite the sidecar beside it.
pub fn write_sidecar(artifact: &Path, sha256_hex: &str) -> Result<PathBuf> {
    require_sha256_hex(sha256_hex)?;
    let name = artifact
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("{} has no UTF-8 file name", artifact.display()))?;
    // A control character in the basename (a `\n` above all) would plant extra
    // lines in the sidecar that `sha256sum -c` reads as further checksums.
    if name.chars().any(char::is_control) {
        bail!("{name:?}: control characters in an artifact name");
    }
    let mut sidecar = artifact.as_os_str().to_owned();
    sidecar.push(SIDECAR_SUFFIX);
    let sidecar = PathBuf::from(sidecar);
    replace_via_temp(&sidecar, format!("{sha256_hex}  {name}\n").as_bytes(), None)?;
    Ok(sidecar)
}

/// A verified copy of a file in a fresh 0700 temp directory, removed on drop.
/// Callers hash/extract/parse THIS copy, so the bytes checked are the bytes
/// used even if the original is replaced in between.
#[derive(Debug)]
pub struct PrivateCopy {
    dir: PathBuf,
    path: PathBuf,
}

impl PrivateCopy {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateCopy {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).ok();
    }
}

/// Copy `src` into a fresh 0700 directory under the system temp dir, hash the
/// copy, and return it only if its sha256 matches `expected_sha256`
/// (lowercase/uppercase hex both accepted). The source is opened with the
/// symlink guard of [`read_regular_capped`], and it is the private copy that
/// is hashed — not the source — so the verified bytes are exactly what the
/// caller consumes.
pub fn verify_copy_private(src: &Path, expected_sha256: &str) -> Result<PrivateCopy> {
    require_sha256_hex(expected_sha256)?;
    let dir = create_private_dir()?;
    let copy = PrivateCopy {
        path: dir.join("copy"),
        dir,
    };
    let mut from = open_regular(src)?;
    let mut to = open_new(&copy.path, Some(0o600))?;
    std::io::copy(&mut from, &mut to).with_context(|| format!("copy {}", src.display()))?;
    to.sync_all()?;
    let actual = crate::hash::sha256_file(&copy.path)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        bail!(
            "{}: sha256 mismatch: expected {expected_sha256}, got {actual}",
            src.display()
        );
    }
    Ok(copy)
}

/// Read `path`, which must be a regular file of at most `cap` bytes. A symlink
/// at `path` is refused rather than followed, as is any non-regular file (a
/// FIFO, a device, a directory).
pub fn read_regular_capped(path: &Path, cap: u64) -> Result<Vec<u8>> {
    let f = open_regular(path)?;
    let mut bytes = Vec::new();
    f.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {}", path.display()))?;
    if bytes.len() as u64 > cap {
        bail!("{} is over {cap} bytes", path.display());
    }
    Ok(bytes)
}

/// Open `path` only if it is a regular file reached without following a
/// symlink. On unix the open itself carries `O_NOFOLLOW` (a symlink at `path`
/// fails rather than being followed) and `O_NONBLOCK` (a FIFO swapped in
/// cannot block the open; the flag is inert on a regular file's reads), and a
/// dev/ino comparison against the pre-open lstat proves the handle is the
/// file that was checked.
fn open_regular(path: &Path) -> Result<File> {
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

fn replace_via_temp(path: &Path, contents: &[u8], mode: Option<u32>) -> Result<()> {
    let parent = parent_of(path);
    let name = path
        .file_name()
        .ok_or_else(|| anyhow!("{} has no file name", path.display()))?
        .to_string_lossy();
    let (tmp, mut f) = create_temp(parent, &format!(".{name}.tmp-"), mode)?;
    let written = (|| -> Result<()> {
        f.write_all(contents)
            .with_context(|| format!("write temp for {}", path.display()))?;
        f.sync_all()
            .with_context(|| format!("fsync temp for {}", path.display()))?;
        drop(f);
        fs::rename(&tmp, path)
            .with_context(|| format!("rename {} -> {}", tmp.display(), path.display()))?;
        fsync_dir(parent)
    })();
    if written.is_err() {
        fs::remove_file(&tmp).ok();
    }
    written
}

fn parent_of(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

fn mkdir_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("create parent {}", parent.display()))?;
    }
    Ok(())
}

fn require_sha256_hex(hex: &str) -> Result<()> {
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("not a sha256 hex digest: {hex:?}");
    }
    Ok(())
}

fn create_private_dir() -> Result<PathBuf> {
    const ATTEMPTS: usize = 8;
    for _ in 0..ATTEMPTS {
        let dir = std::env::temp_dir().join(format!("orca-private-{}", crate::id::new()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("create {}", dir.display())),
        }
    }
    bail!("no private temp dir name available");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn write_then_read_round_trips() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("a.txt");
        write(&p, b"hello").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"hello");
    }

    #[test]
    fn write_overwrites_existing_atomically() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("a.txt");
        write(&p, b"first").unwrap();
        write(&p, b"second").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"second");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn write_defaults_to_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let p = dir.path().join("private.json");
        write(&p, b"secret").unwrap();
        let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn write_errors_when_parent_missing() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("nope").join("a.txt");
        assert!(write(&p, b"x").is_err());
    }

    #[test]
    fn write_mkdir_creates_parents() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("deep").join("nested").join("a.txt");
        write_mkdir(&p, b"x").unwrap();
        assert!(p.exists());
    }

    #[cfg(unix)]
    #[test]
    fn write_mode_replaces_and_sets_exact_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let p = dir.path().join("d").join("state.json");
        write_mode(&p, b"1", 0o600).unwrap();
        write_mode(&p, b"2", 0o640).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"2");
        let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o640);
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn write_mode_leaves_no_temp_on_failure() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("in-the-way");
        fs::create_dir_all(p.join("child")).unwrap();
        assert!(write_mode(&p, b"x", 0o600).is_err());
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("in-the-way")]);
    }

    #[cfg(unix)]
    #[test]
    fn open_new_refuses_existing_files_and_planted_symlinks() {
        let dir = tempdir().unwrap();
        let existing = dir.path().join("existing");
        fs::write(&existing, b"old").unwrap();
        assert!(open_new(&existing, Some(0o600)).is_err());
        let victim = dir.path().join("victim");
        fs::write(&victim, b"precious").unwrap();
        let planted = dir.path().join("planted");
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        assert!(open_new(&planted, Some(0o600)).is_err());
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("absent"), &dangling).unwrap();
        assert!(open_new(&dangling, Some(0o600)).is_err());
        assert!(!dir.path().join("absent").exists());
        assert_eq!(fs::read(&victim).unwrap(), b"precious");
    }

    #[cfg(unix)]
    #[test]
    fn write_mode_replaces_a_destination_symlink_without_following_it() {
        let dir = tempdir().unwrap();
        let victim = dir.path().join("victim");
        fs::write(&victim, b"precious").unwrap();
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        write_mode(&link, b"new", 0o600).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_file());
        assert_eq!(fs::read(&victim).unwrap(), b"precious");
        assert_eq!(fs::read(&link).unwrap(), b"new");
    }

    #[test]
    fn sidecar_round_trips_and_matches_sha256sum_format() {
        let dir = tempdir().unwrap();
        let artifact = dir.path().join("backup.tar.gz");
        fs::write(&artifact, b"hello").unwrap();
        let sha = crate::hash::sha256_file(&artifact).unwrap();
        let sidecar = write_sidecar(&artifact, &sha).unwrap();
        assert_eq!(
            sidecar,
            dir.path().join(format!("backup.tar.gz{SIDECAR_SUFFIX}"))
        );
        let body = fs::read_to_string(&sidecar).unwrap();
        assert_eq!(body, format!("{sha}  backup.tar.gz\n"));
        assert!(write_sidecar(&artifact, "not-a-digest").is_err());
    }

    #[test]
    fn sidecar_refuses_control_characters_in_the_name() {
        let dir = tempdir().unwrap();
        let sha = crate::hash::sha256_hex(b"hello");
        for name in ["evil\nextra-line", "evil\rline", "evil\tname"] {
            let artifact = dir.path().join(name);
            fs::write(&artifact, b"hello").unwrap();
            assert!(write_sidecar(&artifact, &sha).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn sidecar_refuses_a_non_utf8_name() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = tempdir().unwrap();
        let artifact = dir.path().join(OsStr::from_bytes(b"bad-\xff-name"));
        let sha = crate::hash::sha256_hex(b"hello");
        assert!(write_sidecar(&artifact, &sha).is_err());
    }

    #[test]
    fn verify_copy_accepts_a_matching_hash_and_cleans_up() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        fs::write(&src, b"hello").unwrap();
        let sha = crate::hash::sha256_hex(b"hello");
        let copied;
        {
            let copy = verify_copy_private(&src, &sha).unwrap();
            copied = copy.path().to_path_buf();
            assert_eq!(fs::read(copy.path()).unwrap(), b"hello");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let dir_mode = fs::metadata(copy.path().parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o7777;
                assert_eq!(dir_mode, 0o700);
            }
        }
        assert!(!copied.exists());
    }

    #[test]
    fn verify_copy_refuses_a_wrong_hash() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        fs::write(&src, b"hello").unwrap();
        let wrong = crate::hash::sha256_hex(b"tampered");
        assert!(verify_copy_private(&src, &wrong).is_err());
        assert!(verify_copy_private(&src, "junk").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn verify_copy_refuses_a_symlinked_source() {
        let dir = tempdir().unwrap();
        let real = dir.path().join("real");
        fs::write(&real, b"hello").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let sha = crate::hash::sha256_hex(b"hello");
        assert!(verify_copy_private(&link, &sha).is_err());
    }

    #[test]
    fn read_regular_capped_enforces_the_cap() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("f");
        fs::write(&p, b"12345").unwrap();
        assert_eq!(read_regular_capped(&p, 5).unwrap(), b"12345");
        assert!(read_regular_capped(&p, 4).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn read_regular_capped_refuses_non_regular_files() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("f");
        fs::write(&p, b"12345").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&p, &link).unwrap();
        assert!(read_regular_capped(&link, 5).is_err());
        assert!(read_regular_capped(dir.path(), 5).is_err());
        let fifo = dir.path().join("fifo");
        if std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|s| s.success())
        {
            assert!(read_regular_capped(&fifo, 5).is_err());
        }
    }

    #[test]
    fn fsync_dir_works_on_an_existing_dir() {
        let dir = tempdir().unwrap();
        fsync_dir(dir.path()).unwrap();
    }
}

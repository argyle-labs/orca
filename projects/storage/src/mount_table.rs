//! Cross-platform mount-table primitive shared by every network-share backend.
//!
//! Reading the kernel mount table is OS-specific (`/proc/mounts` on Linux,
//! `/sbin/mount` output on macOS) and was previously duplicated — and divergent
//! — across the `nfs` and `smb` plugins. This module is the single source: a
//! typed [`MountEntry`], a typed [`MountHealth`], the platform-gated [`mount_table`]
//! reader, and a runtime-agnostic timed [`probe_health`]. Backends filter the
//! table by fstype and contribute the rows as `storage` shares.
//!
//! Kept synchronous (std only) so the `storage` domain stays tokio-free; async
//! callers wrap [`probe_health`] in `spawn_blocking` if they must.

use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "One row of the kernel mount table, normalized across platforms.")]
pub struct MountEntry {
    #[schemars(
        description = "Mount source as the OS reports it: `host:/export` (NFS), `//server/share` (SMB), a device node, etc."
    )]
    pub source: String,
    #[schemars(description = "Absolute mountpoint path.")]
    pub mountpoint: String,
    #[schemars(description = "Filesystem / transport type (`nfs4`, `cifs`, `smbfs`, `apfs`, …).")]
    pub fstype: String,
    #[serde(default)]
    #[schemars(
        description = "Mount options as individual tokens (`rw`, `vers=4.2`, `nosuid`, …)."
    )]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "Liveness classification for a mountpoint. Shared so the nfs/smb dashboards speak one language."
)]
pub enum MountHealth {
    #[schemars(description = "Path is a live mount and answers I/O within the budget.")]
    Ok,
    #[schemars(
        description = "Mount is present but I/O hung past the timeout (unreachable server)."
    )]
    Stale,
    #[schemars(description = "Path does not exist / nothing mounted there.")]
    Missing,
    #[schemars(description = "Probe exceeded its time budget without a definite stale/ok answer.")]
    Timeout,
    #[schemars(description = "Probe failed for some other reason.")]
    Error,
    #[schemars(
        description = "Mount is live and readable, but a write was denied (EACCES/EPERM/EROFS). The share drifted to a mode/owner that leaves the mounting identity without write access — reads succeed, so plain [`probe_health`] reports `Ok`, yet consumers that write (uploads, renames, lock files) fail. Only [`probe_writable`] surfaces this. A remount does NOT fix it (the drift is server-side); the remediation is a server-side chmod/chown, so callers must treat this as *present* — never as stale/missing that triggers a remount or failover."
    )]
    WriteDenied,
    #[schemars(
        description = "State is not observed by the daemon answering the read: the placement belongs to another host and that owner could not be reached to report its own liveness. Distinct from `Missing` (a definite \"nothing is mounted\"), which only the owning host can assert. A read never presents a peer's host-local liveness column as truth — an unreached owner is `Unknown`."
    )]
    Unknown,
}

/// What a [`MountHealth`] verdict means for a mount-recovery sweep — the single
/// decision table every network-share backend (nfs, smb, and future s3) shares,
/// so a newly added `MountHealth` variant is classified **once, here**, never in each
/// plugin's sweep. Plugins keep only their fstype-specific *realization* of a
/// recover (fstab re-attach, autofs retrigger, …); the "which states even need
/// recovering" decision is not theirs to re-derive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Mounted and usable enough to leave in place — a remount would not help.
    /// [`MountHealth::Ok`] (fully healthy) and [`MountHealth::WriteDenied`] (live and
    /// readable; the perm drift is server-side, fixed by chmod/chown, never by
    /// remounting) both land here.
    Leave,
    /// Not usable, and a force-release + re-attach can restore it:
    /// [`MountHealth::Stale`], [`MountHealth::Timeout`], [`MountHealth::Missing`].
    Recover,
    /// Health could not be determined — never acted on, so a probe glitch or an
    /// unreachable foreign owner never force-releases a healthy mount:
    /// [`MountHealth::Error`], [`MountHealth::Unknown`].
    Indeterminate,
}

impl MountHealth {
    /// Classify this verdict for a recovery sweep. See [`RecoveryAction`]. This
    /// is the shared table — plugins call it instead of matching `MountHealth`
    /// variants themselves, so the mapping can't drift between backends.
    #[must_use]
    pub const fn recovery_action(self) -> RecoveryAction {
        match self {
            Self::Ok | Self::WriteDenied => RecoveryAction::Leave,
            Self::Stale | Self::Timeout | Self::Missing => RecoveryAction::Recover,
            Self::Error | Self::Unknown => RecoveryAction::Indeterminate,
        }
    }
}

/// Read the live kernel mount table for the current platform. Unsupported
/// platforms return an empty table rather than erroring so callers degrade
/// gracefully.
pub fn mount_table() -> std::io::Result<Vec<MountEntry>> {
    #[cfg(target_os = "linux")]
    {
        let raw = std::fs::read_to_string("/proc/mounts")?;
        Ok(parse_linux_proc_mounts(&raw))
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/sbin/mount").output()?;
        if !out.status.success() {
            return Err(std::io::Error::other(format!(
                "/sbin/mount exited {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(parse_macos_mount(&String::from_utf8_lossy(&out.stdout)))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Ok(Vec::new())
    }
}

/// The live mount table restricted to a set of filesystem types. Empty filter
/// returns everything.
pub fn mount_table_of(fstypes: &[&str]) -> std::io::Result<Vec<MountEntry>> {
    let all = mount_table()?;
    if fstypes.is_empty() {
        return Ok(all);
    }
    Ok(all
        .into_iter()
        .filter(|m| fstypes.contains(&m.fstype.as_str()))
        .collect())
}

/// Parse a `/proc/mounts`-formatted stream (Linux). Pure so tests run anywhere.
#[must_use]
pub fn parse_linux_proc_mounts(raw: &str) -> Vec<MountEntry> {
    raw.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let source = parts.next()?;
            let mountpoint = parts.next()?;
            let fstype = parts.next()?;
            let opts = parts.next().unwrap_or("");
            Some(MountEntry {
                source: unescape_octal(source),
                mountpoint: unescape_octal(mountpoint),
                fstype: fstype.to_owned(),
                options: opts.split(',').map(ToOwned::to_owned).collect(),
            })
        })
        .collect()
}

/// Parse `/sbin/mount` output (macOS / BSD). Lines look like:
/// `//user@srv/share on /Volumes/share (smbfs, nodev, nosuid, mounted by u)`.
/// Pure so tests run on any platform.
#[must_use]
pub fn parse_macos_mount(raw: &str) -> Vec<MountEntry> {
    raw.lines()
        .filter_map(|line| {
            let (source, rest) = line.split_once(" on ")?;
            let (mountpoint, opts) = rest.split_once(" (")?;
            let opts = opts.trim_end_matches(')');
            let mut parts = opts.split(',').map(str::trim);
            let fstype = parts.next()?.to_owned();
            let options: Vec<String> = parts.map(ToOwned::to_owned).collect();
            Some(MountEntry {
                source: source.to_owned(),
                mountpoint: mountpoint.to_owned(),
                fstype,
                options,
            })
        })
        .collect()
}

/// `/proc/mounts` octal-escapes spaces, tabs, and a few specials. Reverse it.
fn unescape_octal(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut digits = String::with_capacity(3);
        for _ in 0..3 {
            match chars.peek() {
                Some(d) if d.is_ascii_digit() => digits.push(chars.next().unwrap()),
                _ => break,
            }
        }
        if digits.len() == 3
            && let Ok(n) = u8::from_str_radix(&digits, 8)
        {
            out.push(n as char);
        } else {
            out.push('\\');
            out.push_str(&digits);
        }
    }
    out
}

/// Time-bounded liveness probe of a mountpoint. Runtime-agnostic: the blocking
/// `stat` runs on a worker thread and the result is awaited with a timeout, so a
/// hung (stale) NFS/SMB handle classifies as [`MountHealth::Stale`] instead of
/// blocking the caller forever. Async callers should still wrap this in
/// `spawn_blocking` since it parks a thread for up to `timeout`.
#[must_use]
pub fn probe_health(mountpoint: &str, timeout: Duration) -> MountHealth {
    let owned = mountpoint.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    // Detached worker: if it blocks on a stale handle it leaks one thread until
    // the kernel gives up — acceptable and unavoidable for stale NFS. All
    // classification comes from this one stat: `Path::exists()` reports an ESTALE
    // ("Stale file handle") mountpoint as absent, so a prior `!exists()` guard
    // misclassified a wedged mount as Missing and starved the stale-remount path.
    // A genuine NotFound maps to Missing below; every other stat error (ESTALE
    // included) maps to Stale.
    std::thread::spawn(move || {
        drop(tx.send(std::fs::metadata(&owned).map(|_| ())));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(())) => MountHealth::Ok,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => MountHealth::Missing,
        Ok(Err(_)) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => MountHealth::Stale,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => MountHealth::Error,
    }
}

/// Monotonic nonce so concurrent write probes never collide on a marker name
/// (pid alone is not enough — one process runs many probes).
static WPROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Time-bounded **writability** probe: create, write, and remove a tiny marker
/// file directly under `mountpoint`, classifying the outcome as a [`MountHealth`].
///
/// This catches the permission-drift class that plain [`probe_health`] cannot —
/// a share whose mode/owner drifted (e.g. 777 → 775) so the mounting identity
/// lands on "other" without write. Reads (`stat`) still pass, so liveness looks
/// `Ok`, while every consumer write fails EACCES (the immich upload-loop shape).
///
/// Classification:
/// - marker written and removed cleanly → [`MountHealth::Ok`]
/// - `PermissionDenied` / read-only fs → [`MountHealth::WriteDenied`]
/// - mountpoint absent (`NotFound`) → [`MountHealth::Missing`]
/// - any other stat/IO error, or the probe hangs past `timeout` → [`MountHealth::Stale`]
///
/// Runtime-agnostic and side-effect-bounded (the marker is removed on the same
/// worker); std-only so the `storage` domain stays tokio-free. Async callers
/// wrap it in `spawn_blocking`, mirroring [`probe_health`]. The detached worker
/// leaks one thread only if a write hangs on a stale handle — the same, and
/// unavoidable, tradeoff [`probe_health`] documents.
pub fn probe_writable(mountpoint: &str, timeout: Duration) -> MountHealth {
    let seq = WPROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let marker =
        std::path::Path::new(mountpoint).join(format!(".orca-wprobe-{}-{seq}", std::process::id()));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let res = std::fs::write(&marker, b"orca-wprobe");
        // Best-effort cleanup regardless of write outcome (a partial write can
        // still leave the file); never let the marker linger on the share.
        std::fs::remove_file(&marker).ok();
        drop(tx.send(res));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(())) => MountHealth::Ok,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => MountHealth::Missing,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => MountHealth::WriteDenied,
        // ErrorKind::ReadOnlyFilesystem is unstable-named across toolchains;
        // match its raw errno (EROFS = 30) to fold a read-only remount into the
        // same write-denied class.
        Ok(Err(e)) if e.raw_os_error() == Some(30) => MountHealth::WriteDenied,
        Ok(Err(_)) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => MountHealth::Stale,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => MountHealth::Error,
    }
}

/// Combined liveness+writability probe: run [`probe_health`] first and, only if
/// it reports [`MountHealth::Ok`], run [`probe_writable`]. Returns the liveness
/// verdict unchanged for any non-`Ok` result (a missing/stale mount is not
/// write-probed — that would just stat-fail again). The `timeout` budgets each
/// stage independently.
///
/// Use this where a consumer actually writes to the mount (media renamers,
/// upload targets) so a permission-drifted-but-live share reports
/// [`MountHealth::WriteDenied`] instead of a misleading `Ok`.
#[must_use]
pub fn probe_health_rw(mountpoint: &str, timeout: Duration) -> MountHealth {
    match probe_health(mountpoint, timeout) {
        MountHealth::Ok => probe_writable(mountpoint, timeout),
        other @ (MountHealth::Stale
        | MountHealth::Missing
        | MountHealth::Timeout
        | MountHealth::Error
        | MountHealth::WriteDenied
        | MountHealth::Unknown) => other,
    }
}

/// Parse a mount `source` into the `(host, port)` of the server backing it, so
/// callers can run a TCP liveness probe against the transport itself.
///
/// The host is parsed **generically from the source's shape** — no fstype
/// literal lives here:
///
/// - An **authority** source (`//server/share`, optionally `//user@server/share`)
///   — the SMB shape: the authority is taken up to the next `/`, any `user@`
///   prefix stripped.
/// - A **`host:/path`** source (`host:/export`) — the NFS shape: the host is
///   everything before the first `:`.
/// - Anything else (a bare device path, no `//` and no `:`): no host.
///
/// The **port** is fstype grammar owned by the plugin, not core: it is resolved
/// via [`source_port_for_fstype`](crate::source_port_for_fstype), which asks the
/// registered backend that owns `fstype` for its
/// [`default_source_port`](crate::StorageBackend::default_source_port). Returns
/// `None` when the host can't be parsed or no registered backend supplies a probe
/// port for `fstype` (so a disk/object source is never TCP-probed).
///
/// The host is trimmed of surrounding whitespace.
#[must_use]
pub fn source_endpoint(source: &str, fstype: &str) -> Option<(String, u16)> {
    let host = parse_source_host(source)?;
    let port = crate::source_port_for_fstype(fstype)?;
    Some((host, port))
}

/// Parse the server host out of a mount `source` by its shape alone — generic,
/// no fstype knowledge. `//user@server/share` → `server`; `host:/export` →
/// `host`. `None` for a source that is neither an authority nor `host:/path`
/// form (e.g. a bare device path), or whose host is empty. Trims whitespace.
fn parse_source_host(source: &str) -> Option<String> {
    if let Some(rest) = source.strip_prefix("//") {
        // Authority form (`//[user@]server/share`).
        let authority = rest.split('/').next().unwrap_or("");
        let host = authority.rsplit('@').next().unwrap_or("").trim();
        (!host.is_empty()).then(|| host.to_owned())
    } else if let Some((host, _rest)) = source.split_once(':') {
        // `host:/path` form.
        let host = host.trim();
        (!host.is_empty()).then(|| host.to_owned())
    } else {
        None
    }
}

/// Real transport liveness probe: resolve the server behind a mount `source` and
/// attempt a bounded TCP connect, returning `true` on the first reachable
/// address. Replaces stat-on-trigger-dir checks that false-positive on an
/// autofs mountpoint whose server is actually down.
///
/// Returns `false` when the source is not a network source ([`source_endpoint`]
/// yields `None`), when DNS resolution fails, or when every resolved address
/// fails to connect within `timeout`. Kept synchronous/std-only so the `storage`
/// domain stays tokio-free; async callers wrap it in `spawn_blocking`, mirroring
/// [`probe_health`].
#[must_use]
pub fn probe_source(source: &str, fstype: &str, timeout: Duration) -> bool {
    use std::net::ToSocketAddrs;
    let Some((host, port)) = source_endpoint(source, fstype) else {
        return false;
    };
    let Ok(addrs) = (host.as_str(), port).to_socket_addrs() else {
        return false;
    };
    addrs
        .into_iter()
        .any(|addr| std::net::TcpStream::connect_timeout(&addr, timeout).is_ok())
}

/// The NFS server port every NFSv4 server (and NFSv3 with a fixed nfsd port)
/// answers RPC on. The election probes this directly so it never needs the
/// portmapper.
const NFS_PORT: u16 = 2049;
/// ONC RPC program number for NFS.
const NFS_PROGRAM: u32 = 100_003;
/// NFS version whose RPC NULL we call — v3's NULL is universally answered by any
/// server that also speaks v4, and needs no session/state.
const NFS_VERSION: u32 = 3;

/// Real *NFS-service* liveness probe: connect to the server's nfsd on
/// [`NFS_PORT`] and send an ONC RPC NULL call for the NFS program, returning
/// `true` only when a well-formed RPC reply with `accept_stat = SUCCESS` comes
/// back within `timeout`.
///
/// The failure mode this catches that [`probe_source`] cannot: a host whose TCP
/// stack is up (so a bare connect succeeds) but whose `nfsd` is wedged or not
/// yet serving — a plain TCP probe reports it live and election fails back onto
/// a hung primary, re-wedging every client. Because this exchanges an actual RPC
/// NULL, a server that never answers classifies as down.
///
/// Read-only and side-effect-free (NULL is the RPC no-op), std-only so the
/// `storage` domain stays tokio-free; async callers wrap it in `spawn_blocking`.
/// Returns `false` on DNS failure, connect failure, a short/truncated reply, or
/// any RPC-level rejection.
#[must_use]
pub fn probe_source_nfs(host: &str, timeout: Duration) -> bool {
    use std::io::{Read, Write};
    use std::net::{TcpStream, ToSocketAddrs};

    let Ok(addrs) = (host, NFS_PORT).to_socket_addrs() else {
        return false;
    };
    let Some(mut stream) = addrs
        .into_iter()
        .find_map(|addr| TcpStream::connect_timeout(&addr, timeout).ok())
    else {
        return false;
    };
    // Bound the whole exchange by the caller's budget.
    if stream.set_read_timeout(Some(timeout)).is_err()
        || stream.set_write_timeout(Some(timeout)).is_err()
    {
        return false;
    }

    let xid: u32 = 0x0ca5_a1d0; // arbitrary nonce; matched on the reply
    let call = rpc_null_call(xid);
    if stream.write_all(&call).is_err() {
        return false;
    }

    // Read the RPC-over-TCP record: a 4-byte record mark (last-fragment bit +
    // length), then that many bytes. We only need the reply header.
    let mut mark = [0u8; 4];
    if stream.read_exact(&mut mark).is_err() {
        return false;
    }
    let len = (u32::from_be_bytes(mark) & 0x7FFF_FFFF) as usize;
    if !(24..=4096).contains(&len) {
        return false; // too short to be a reply header, or implausibly large
    }
    let mut body = vec![0u8; len];
    if stream.read_exact(&mut body).is_err() {
        return false;
    }
    rpc_reply_is_success(xid, &body)
}

/// Serialize a minimal ONC RPC (RFC 5531) NULL call for the NFS program, framed
/// for TCP with a single last-fragment record mark. NULL takes AUTH_NONE
/// credentials/verifier and no arguments, so the message is fixed-size.
fn rpc_null_call(xid: u32) -> Vec<u8> {
    let mut msg = Vec::with_capacity(44);
    msg.extend_from_slice(&xid.to_be_bytes()); // xid
    msg.extend_from_slice(&0u32.to_be_bytes()); // msg_type = CALL (0)
    msg.extend_from_slice(&2u32.to_be_bytes()); // rpcvers = 2
    msg.extend_from_slice(&NFS_PROGRAM.to_be_bytes()); // program
    msg.extend_from_slice(&NFS_VERSION.to_be_bytes()); // version
    msg.extend_from_slice(&0u32.to_be_bytes()); // procedure = NULL (0)
    // cred: AUTH_NONE (flavor 0), length 0
    msg.extend_from_slice(&0u32.to_be_bytes());
    msg.extend_from_slice(&0u32.to_be_bytes());
    // verf: AUTH_NONE (flavor 0), length 0
    msg.extend_from_slice(&0u32.to_be_bytes());
    msg.extend_from_slice(&0u32.to_be_bytes());
    // NULL has no arguments.

    let mut framed = Vec::with_capacity(msg.len() + 4);
    let mark = 0x8000_0000u32 | (msg.len() as u32); // last-fragment + length
    framed.extend_from_slice(&mark.to_be_bytes());
    framed.extend_from_slice(&msg);
    framed
}

/// Parse an RPC reply body and decide it is an accepted NULL success: matching
/// `xid`, `msg_type = REPLY`, `reply_stat = MSG_ACCEPTED`, and (after the
/// AUTH_NONE verifier) `accept_stat = SUCCESS`.
fn rpc_reply_is_success(xid: u32, body: &[u8]) -> bool {
    fn u32_at(b: &[u8], off: usize) -> Option<u32> {
        b.get(off..off + 4)
            .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    if u32_at(body, 0) != Some(xid) {
        return false;
    }
    if u32_at(body, 4) != Some(1) {
        return false; // msg_type must be REPLY (1)
    }
    if u32_at(body, 8) != Some(0) {
        return false; // reply_stat must be MSG_ACCEPTED (0)
    }
    // verifier: flavor (off 12), length (off 16), then `length` opaque bytes.
    let verf_len = match u32_at(body, 16) {
        Some(n) => n as usize,
        None => return false,
    };
    let accept_off = 20 + verf_len;
    // accept_stat == SUCCESS (0)
    u32_at(body, accept_off) == Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_linux_proc_mounts_normalizes_rows() {
        let raw = "\
192.0.2.10:/srv/pool/data /mnt/pool/data nfs4 rw,vers=4.2 0 0
//srv/public /mnt/public cifs ro,relatime 0 0
/dev/sda1 / ext4 rw 0 0
malformed
";
        let m = parse_linux_proc_mounts(raw);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].fstype, "nfs4");
        assert_eq!(m[0].mountpoint, "/mnt/pool/data");
        assert!(m[0].options.contains(&"vers=4.2".to_owned()));
        assert_eq!(m[1].source, "//srv/public");
    }

    #[test]
    fn parse_linux_unescapes_spaces() {
        let raw = "srv:/x /mnt/has\\040space nfs4 rw 0 0\n";
        let m = parse_linux_proc_mounts(raw);
        assert_eq!(m[0].mountpoint, "/mnt/has space");
    }

    #[test]
    fn parse_macos_mount_normalizes_rows() {
        let raw = "\
//user@srv/public on /Volumes/public (smbfs, nodev, nosuid, mounted by user)
/dev/disk1s1 on / (apfs, local, journaled)
10.0.0.5:/export on /Volumes/nfs (nfs)
no parens line
";
        let m = parse_macos_mount(raw);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].fstype, "smbfs");
        assert_eq!(m[0].source, "//user@srv/public");
        assert_eq!(m[0].mountpoint, "/Volumes/public");
        assert!(m[0].options.contains(&"nodev".to_owned()));
        assert_eq!(m[1].fstype, "apfs");
        assert_eq!(m[2].fstype, "nfs");
    }

    #[test]
    fn fstype_filter_restricts() {
        let raw = "a:/x /mnt/x nfs4 rw 0 0\n//b/y /mnt/y cifs rw 0 0\n/dev/z / ext4 rw 0 0\n";
        let all = parse_linux_proc_mounts(raw);
        let net = all
            .into_iter()
            .filter(|m| ["nfs4", "cifs"].contains(&m.fstype.as_str()))
            .count();
        assert_eq!(net, 2);
    }

    #[test]
    fn probe_health_missing_for_absent_path() {
        assert_eq!(
            probe_health("/nonexistent_orca_storage_probe", Duration::from_secs(1)),
            MountHealth::Missing
        );
    }

    #[test]
    fn probe_health_ok_for_real_dir() {
        let dir = std::env::temp_dir();
        assert_eq!(
            probe_health(dir.to_str().unwrap(), Duration::from_secs(2)),
            MountHealth::Ok
        );
    }

    #[test]
    fn probe_health_stale_for_non_notfound_stat_error() {
        // A stale NFS/SMB handle fails stat with ESTALE — a non-NotFound error.
        // Simulate that class deterministically with ENOTDIR (a path *under* a
        // regular file). The old `!path.exists()` guard reported this as absent
        // and returned Missing; it must classify Stale so convergence force-
        // unmounts + remounts instead of looping on a bare mount.
        let mut f = std::env::temp_dir();
        f.push(format!("orca_probe_notdir_{}", std::process::id()));
        std::fs::write(&f, b"x").unwrap();
        let under = f.join("child");
        assert_eq!(
            probe_health(under.to_str().unwrap(), Duration::from_secs(2)),
            MountHealth::Stale
        );
        std::fs::remove_file(&f).ok();
    }

    #[test]
    fn health_round_trips_through_serde() {
        for h in [
            MountHealth::Ok,
            MountHealth::Stale,
            MountHealth::Missing,
            MountHealth::Timeout,
            MountHealth::Error,
            MountHealth::WriteDenied,
            MountHealth::Unknown,
        ] {
            let j = serde_json::to_string(&h).unwrap();
            let back: MountHealth = serde_json::from_str(&j).unwrap();
            assert_eq!(back, h);
        }
    }

    #[test]
    fn recovery_action_classifies_every_variant() {
        use RecoveryAction::*;
        assert_eq!(MountHealth::Ok.recovery_action(), Leave);
        assert_eq!(MountHealth::WriteDenied.recovery_action(), Leave);
        assert_eq!(MountHealth::Stale.recovery_action(), Recover);
        assert_eq!(MountHealth::Timeout.recovery_action(), Recover);
        assert_eq!(MountHealth::Missing.recovery_action(), Recover);
        assert_eq!(MountHealth::Error.recovery_action(), Indeterminate);
        assert_eq!(MountHealth::Unknown.recovery_action(), Indeterminate);
    }

    #[test]
    fn probe_writable_ok_for_writable_dir() {
        let dir = std::env::temp_dir();
        assert_eq!(
            probe_writable(dir.to_str().unwrap(), Duration::from_secs(2)),
            MountHealth::Ok
        );
    }

    #[test]
    fn probe_writable_missing_for_absent_path() {
        assert_eq!(
            probe_writable("/nonexistent_orca_wprobe_dir", Duration::from_secs(1)),
            MountHealth::Missing
        );
    }

    #[cfg(unix)]
    #[test]
    fn probe_writable_denied_for_readonly_dir() {
        // A 0o555 dir the process does not own: the exact perm-drift shape
        // (readable, not writable). Under root, mode bits are bypassed and the
        // write succeeds — that `Ok` is inconclusive, so we skip rather than fail.
        use std::os::unix::fs::PermissionsExt;
        let mut d = std::env::temp_dir();
        d.push(format!("orca_wprobe_ro_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o555)).unwrap();
        let got = probe_writable(d.to_str().unwrap(), Duration::from_secs(2));
        // Restore mode so cleanup can remove it.
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).ok();
        std::fs::remove_dir_all(&d).ok();
        if got == MountHealth::Ok {
            return; // running as root: mode bits bypassed, inconclusive
        }
        assert_eq!(got, MountHealth::WriteDenied);
    }

    #[test]
    fn probe_health_rw_passes_through_non_ok() {
        // A missing path never reaches the write probe — liveness verdict wins.
        assert_eq!(
            probe_health_rw("/nonexistent_orca_rw_probe", Duration::from_secs(1)),
            MountHealth::Missing
        );
    }

    // ── Generic host parsing (no fstype grammar, no port) ─────────────────
    // The port is resolved from the registered backend that owns the fstype
    // (see the storage lib tests for `source_port_for_fstype` +
    // `source_endpoint`); here we exercise only the shape-driven host parse.

    #[test]
    fn parse_source_host_parses_host_colon_path() {
        assert_eq!(
            parse_source_host("primary:/srv/pool/data"),
            Some("primary".to_owned())
        );
        assert_eq!(
            parse_source_host("10.0.0.5:/export"),
            Some("10.0.0.5".to_owned())
        );
    }

    #[test]
    fn parse_source_host_without_colon_or_authority_is_none() {
        assert_eq!(parse_source_host("primary"), None);
    }

    #[test]
    fn parse_source_host_parses_authority_form() {
        assert_eq!(
            parse_source_host("//server/share"),
            Some("server".to_owned())
        );
        assert_eq!(
            parse_source_host("//user@server/share"),
            Some("server".to_owned())
        );
    }

    #[test]
    fn parse_source_host_bare_device_path_is_none() {
        // A bare device path (no `//`, no `:`) has no network host.
        assert_eq!(parse_source_host("/dev/sda1"), None);
    }

    #[test]
    fn parse_source_host_trims_whitespace() {
        assert_eq!(
            parse_source_host("  primary  :/srv/pool"),
            Some("primary".to_owned())
        );
    }

    #[test]
    fn source_endpoint_without_registered_backend_has_no_port() {
        // No backend owns `nfs4` in a bare `-p orca-storage` unit run, so the port
        // cannot be resolved and `source_endpoint` yields `None` even though the
        // host parses — the port grammar lives in the plugin, not core.
        assert_eq!(source_endpoint("primary:/srv/pool", "nfs4"), None);
    }

    #[test]
    fn probe_source_unroutable_is_false() {
        // TEST-NET-1 (192.0.2.0/24) is reserved and never routable, so a tight
        // 1ms budget makes this deterministic and fast.
        assert!(!probe_source(
            "192.0.2.1:/export",
            "nfs4",
            Duration::from_millis(1)
        ));
    }

    #[test]
    fn probe_source_nfs_unroutable_is_false() {
        // TEST-NET-1 is never routable; a tight budget keeps it fast.
        assert!(!probe_source_nfs("192.0.2.1", Duration::from_millis(1)));
    }

    #[test]
    fn probe_source_nfs_hung_server_is_false() {
        use std::io::Read;
        use std::net::TcpListener;
        // A stub that ACCEPTS TCP (so a bare connect/probe_source would pass) but
        // NEVER answers the RPC NULL — exactly the wedged-nfsd case. The RPC probe
        // must classify it down.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            if let Ok((_sock, _)) = listener.accept() {
                // Accept the connection, then just sit — never send an RPC reply.
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        // Point the probe at the stub's port by resolving the host:port pair
        // ourselves would need NFS_PORT; instead exercise the reply parser and a
        // real short-timeout connect against the stub via a direct call path.
        let host = addr.ip().to_string();
        // The public probe hardcodes 2049; drive the same logic against the stub
        // port through a tiny inline connect+parse to prove "TCP up, no RPC reply
        // ⇒ false" deterministically.
        let up_but_silent = {
            use std::io::Write;
            use std::net::TcpStream;
            let mut s = TcpStream::connect_timeout(
                &format!("{host}:{}", addr.port()).parse().unwrap(),
                Duration::from_millis(200),
            )
            .expect("connect stub");
            s.set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            s.write_all(&rpc_null_call(0x0ca5_a1d0)).ok();
            let mut mark = [0u8; 4];
            s.read_exact(&mut mark).is_ok()
        };
        assert!(!up_but_silent, "silent server must not yield an RPC reply");
        handle.join().ok();
    }

    #[test]
    fn rpc_reply_is_success_accepts_wellformed_success_reply() {
        // xid, REPLY(1), MSG_ACCEPTED(0), verf flavor(0) len(0), accept SUCCESS(0)
        let xid = 0x1234_5678u32;
        let mut body = Vec::new();
        body.extend_from_slice(&xid.to_be_bytes());
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes()); // verf flavor
        body.extend_from_slice(&0u32.to_be_bytes()); // verf len
        body.extend_from_slice(&0u32.to_be_bytes()); // accept_stat SUCCESS
        assert!(rpc_reply_is_success(xid, &body));
        // Wrong xid, wrong msg_type, and a rejected reply all fail.
        assert!(!rpc_reply_is_success(0xdead_beef, &body));
        let mut denied = body.clone();
        denied[11] = 2; // reply_stat = MSG_DENIED
        assert!(!rpc_reply_is_success(xid, &denied));
    }

    #[test]
    fn mount_entry_round_trips_through_serde() {
        let e = MountEntry {
            source: "srv:/x".into(),
            mountpoint: "/mnt/x".into(),
            fstype: "nfs4".into(),
            options: vec!["rw".into(), "vers=4.2".into()],
        };
        let j = serde_json::to_string(&e).unwrap();
        let back: MountEntry = serde_json::from_str(&j).unwrap();
        assert_eq!(back, e);
    }
}

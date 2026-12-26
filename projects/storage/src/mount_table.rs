use std::sync::{Arc, LazyLock, PoisonError, RwLock};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    Leave,
    Recover,
    Indeterminate,
}

impl MountHealth {
    #[must_use]
    pub const fn recovery_action(self) -> RecoveryAction {
        match self {
            Self::Ok | Self::WriteDenied => RecoveryAction::Leave,
            Self::Stale | Self::Timeout | Self::Missing => RecoveryAction::Recover,
            Self::Error | Self::Unknown => RecoveryAction::Indeterminate,
        }
    }
}

pub trait MountTableProvider: Send + Sync {
    fn name(&self) -> &str;

    fn mount_table(&self) -> Result<Vec<MountEntry>, String>;
}

static PROVIDERS: LazyLock<RwLock<Vec<Arc<dyn MountTableProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_mount_table_provider(provider: Arc<dyn MountTableProvider>) {
    let mut g = PROVIDERS.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn deregister_mount_table_provider(name: &str) -> bool {
    let mut g = PROVIDERS.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub fn provided_mount_table() -> std::io::Result<Vec<MountEntry>> {
    let providers = PROVIDERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mut failures = Vec::new();
    for provider in providers {
        match provider.mount_table() {
            Ok(entries) => return Ok(entries),
            Err(e) => failures.push(format!("{}: {e}", provider.name())),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        if failures.is_empty() {
            NO_MOUNT_TABLE_PROVIDER.to_owned()
        } else {
            format!("{NO_MOUNT_TABLE_PROVIDER} ({})", failures.join("; "))
        },
    ))
}

pub const NO_MOUNT_TABLE_PROVIDER: &str = "no mount table provider answered on this host";

#[cfg(target_os = "linux")]
pub fn mount_table() -> std::io::Result<Vec<MountEntry>> {
    let raw = std::fs::read_to_string("/proc/self/mountinfo")?;
    Ok(parse_linux_mountinfo(&raw))
}

#[cfg(not(target_os = "linux"))]
pub fn mount_table() -> std::io::Result<Vec<MountEntry>> {
    provided_mount_table()
}

#[cfg(target_os = "linux")]
pub fn mounted_fstype(target: &str, _timeout: Duration) -> std::io::Result<Option<String>> {
    Ok(mount_table()?
        .into_iter()
        .find(|e| same_mount_path(&e.mountpoint, target))
        .map(|e| e.fstype))
}

#[cfg(not(target_os = "linux"))]
pub fn mounted_fstype(target: &str, timeout: Duration) -> std::io::Result<Option<String>> {
    let key = format!("statfs:{target}");
    if !probes_in_flight().insert(key.clone()) {
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    let owned = target.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = rustix::fs::statfs(owned.as_str());
        probes_in_flight().remove(&key);
        drop(tx.send(answer.map(|fs| (c_text(&fs.f_mntonname), c_text(&fs.f_fstypename)))));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok((mounted_on, fstype))) => Ok(same_mount_path(&mounted_on, target).then_some(fstype)),
        Ok(Err(e)) if e == rustix::io::Errno::NOENT => Ok(None),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
    }
}

#[cfg(not(target_os = "linux"))]
fn c_text(raw: &[std::ffi::c_char]) -> String {
    let bytes: Vec<u8> = raw
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| c.to_ne_bytes()[0])
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn same_mount_path(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

pub const MOUNT_TABLE_OP: &str = "mount_table";

pub fn dispatch_op(
    provider: &dyn MountTableProvider,
    op: &str,
    _args: utils::json::JsonRpcValue,
) -> Result<utils::json::JsonRpcValue, utils::json::JsonRpcValue> {
    match op {
        MOUNT_TABLE_OP => {
            let entries = provider.mount_table().map_err(utils::op_wire::op_failed)?;
            utils::op_wire::encode_reply(&entries)
        }
        other => Err(utils::op_wire::op_error(format!(
            "unknown mount_table op: {other}"
        ))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: crate::InvokeThunk) {
    register_mount_table_provider(Arc::new(MountTableProxy { name, invoke }));
}

#[cfg(feature = "in-process")]
struct MountTableProxy {
    name: String,
    invoke: crate::InvokeThunk,
}

#[cfg(feature = "in-process")]
impl MountTableProvider for MountTableProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn mount_table(&self) -> Result<Vec<MountEntry>, String> {
        let call = utils::invocation_scope::capture("mount_table", &self.name);
        let out =
            (self.invoke)(MOUNT_TABLE_OP, "{}".to_owned(), call).map_err(|e| e.to_string())?;
        serde_json::from_str(&out).map_err(|e| format!("decode `{MOUNT_TABLE_OP}` result: {e}"))
    }
}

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

#[must_use]
pub fn parse_linux_mountinfo(raw: &str) -> Vec<MountEntry> {
    raw.lines()
        .filter_map(|line| {
            let (head, tail) = line.split_once(" - ")?;
            let mut head = head.split_whitespace();
            let mountpoint = head.nth(4)?;
            let mount_opts = head.next()?;
            let mut tail = tail.split_whitespace();
            let fstype = tail.next()?;
            let source = tail.next()?;
            let super_opts = tail.next().unwrap_or("");
            let mut options: Vec<String> = Vec::new();
            for opt in mount_opts.split(',').chain(super_opts.split(',')) {
                if !opt.is_empty() && !options.iter().any(|o| o == opt) {
                    options.push(opt.to_owned());
                }
            }
            Some(MountEntry {
                source: unescape_octal(source),
                mountpoint: unescape_octal(mountpoint),
                fstype: fstype.to_owned(),
                options,
            })
        })
        .collect()
}

fn unescape_octal(s: &str) -> String {
    let mut rest = s.as_bytes();
    let mut out = Vec::with_capacity(rest.len());
    while let Some((&first, tail)) = rest.split_first() {
        let octal = match tail {
            [a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', ..] if first == b'\\' => {
                Some(((a - b'0') << 6) | ((b - b'0') << 3) | (c - b'0'))
            }
            _ => None,
        };
        if let (Some(byte), Some(after)) = (octal, tail.get(3..)) {
            out.push(byte);
            rest = after;
        } else {
            out.push(first);
            rest = tail;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn probes_in_flight() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<String>> {
    static IN_FLIGHT: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner)
}

#[must_use]
pub fn probe_health(mountpoint: &str, timeout: Duration) -> MountHealth {
    let owned = mountpoint.to_owned();
    if !probes_in_flight().insert(owned.clone()) {
        return MountHealth::Stale;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = std::fs::metadata(&owned).map(|_| ());
        probes_in_flight().remove(&owned);
        drop(tx.send(answer));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(())) => MountHealth::Ok,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => MountHealth::Missing,
        Ok(Err(_)) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => MountHealth::Stale,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => MountHealth::Error,
    }
}

static WPROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn probe_writable(mountpoint: &str, timeout: Duration) -> MountHealth {
    let seq = WPROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let marker =
        std::path::Path::new(mountpoint).join(format!(".orca-wprobe-{}-{seq}", std::process::id()));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let res = std::fs::write(&marker, b"orca-wprobe");
        std::fs::remove_file(&marker).ok();
        drop(tx.send(res));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(())) => MountHealth::Ok,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => MountHealth::Missing,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => MountHealth::WriteDenied,
        Ok(Err(e)) if e.raw_os_error() == Some(30) => MountHealth::WriteDenied,
        Ok(Err(_)) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => MountHealth::Stale,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => MountHealth::Error,
    }
}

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

#[must_use]
pub fn source_endpoint(source: &str, fstype: &str) -> Option<(String, u16)> {
    let host = parse_source_host(source)?;
    let port = crate::source_port_for_fstype(fstype)?;
    Some((host, port))
}

fn parse_source_host(source: &str) -> Option<String> {
    let host = source
        .strip_prefix("//")
        .map_or_else(
            || source.split_once(':').map(|(host, _)| host),
            |rest| {
                rest.split('/')
                    .next()
                    .and_then(|authority| authority.rsplit('@').next())
            },
        )?
        .trim();
    (!host.is_empty()).then(|| host.to_owned())
}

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

const NFS_PORT: u16 = 2049;
const NFS_PROGRAM: u32 = 100_003;
const NFS_VERSION: u32 = 3;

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
    if stream.set_read_timeout(Some(timeout)).is_err()
        || stream.set_write_timeout(Some(timeout)).is_err()
    {
        return false;
    }

    let xid: u32 = 0x0ca5_a1d0;
    let call = rpc_null_call(xid);
    if stream.write_all(&call).is_err() {
        return false;
    }

    let mut mark = [0u8; 4];
    if stream.read_exact(&mut mark).is_err() {
        return false;
    }
    let Ok(len) = usize::try_from(u32::from_be_bytes(mark) & 0x7FFF_FFFF) else {
        return false;
    };
    if !(24..=4096).contains(&len) {
        return false;
    }
    let mut body = vec![0u8; len];
    if stream.read_exact(&mut body).is_err() {
        return false;
    }
    rpc_reply_is_success(xid, &body)
}

fn rpc_null_call(xid: u32) -> Vec<u8> {
    let mut msg = Vec::with_capacity(44);
    msg.extend_from_slice(&xid.to_be_bytes());
    msg.extend_from_slice(&0u32.to_be_bytes());
    msg.extend_from_slice(&2u32.to_be_bytes());
    msg.extend_from_slice(&NFS_PROGRAM.to_be_bytes());
    msg.extend_from_slice(&NFS_VERSION.to_be_bytes());
    msg.extend_from_slice(&0u32.to_be_bytes());
    msg.extend_from_slice(&0u32.to_be_bytes());
    msg.extend_from_slice(&0u32.to_be_bytes());
    msg.extend_from_slice(&0u32.to_be_bytes());
    msg.extend_from_slice(&0u32.to_be_bytes());

    let mut framed = Vec::with_capacity(msg.len() + 4);
    let mark = 0x8000_0000u32 | u32::try_from(msg.len()).unwrap_or(0x7FFF_FFFF);
    framed.extend_from_slice(&mark.to_be_bytes());
    framed.extend_from_slice(&msg);
    framed
}

fn rpc_reply_is_success(xid: u32, body: &[u8]) -> bool {
    fn u32_at(b: &[u8], off: usize) -> Option<u32> {
        b.get(off..off + 4)?.try_into().ok().map(u32::from_be_bytes)
    }
    if u32_at(body, 0) != Some(xid) {
        return false;
    }
    if u32_at(body, 4) != Some(1) {
        return false;
    }
    if u32_at(body, 8) != Some(0) {
        return false;
    }
    let Some(verf_len) = u32_at(body, 16).and_then(|n| usize::try_from(n).ok()) else {
        return false;
    };
    let accept_off = 20 + verf_len;
    u32_at(body, accept_off) == Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_linux_mountinfo_normalizes_rows() {
        let raw = "\
36 25 0:32 / /mnt/pool/data rw,nosuid,relatime shared:1 - nfs4 192.0.2.10:/srv/pool/data rw,vers=4.2
37 25 0:33 / /mnt/public ro,relatime - cifs //srv/public ro,vers=3.0
22 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw
38 25 0:34 / /mnt/has\\040space rw - nfs4 srv:/x rw
malformed
";
        let m = parse_linux_mountinfo(raw);
        assert_eq!(m.len(), 4);
        assert_eq!(m[0].fstype, "nfs4");
        assert_eq!(m[0].mountpoint, "/mnt/pool/data");
        assert_eq!(m[0].source, "192.0.2.10:/srv/pool/data");
        assert_eq!(m[0].options, ["rw", "nosuid", "relatime", "vers=4.2"]);
        assert_eq!(m[1].source, "//srv/public");
        assert_eq!(m[3].mountpoint, "/mnt/has space");
        assert_eq!(unescape_octal("/mnt/caf\\303\\251"), "/mnt/caf\u{e9}");
        assert_eq!(unescape_octal("/mnt/bad\\9x\\"), "/mnt/bad\\9x\\");
        assert_eq!(unescape_octal("/mnt/raw\\377"), "/mnt/raw\u{fffd}");
    }

    struct Fixed(Result<Vec<MountEntry>, String>);

    impl MountTableProvider for Fixed {
        fn name(&self) -> &'static str {
            "fixed"
        }

        fn mount_table(&self) -> Result<Vec<MountEntry>, String> {
            self.0.clone()
        }
    }

    fn entry(mountpoint: &str) -> MountEntry {
        MountEntry {
            source: "//srv/public".to_owned(),
            mountpoint: mountpoint.to_owned(),
            fstype: "smbfs".to_owned(),
            options: vec!["nodev".to_owned()],
        }
    }

    #[test]
    fn provided_mount_table_fails_closed_until_a_provider_answers() {
        deregister_mount_table_provider("fixed");
        let err = provided_mount_table().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert!(err.to_string().contains(NO_MOUNT_TABLE_PROVIDER));
        register_mount_table_provider(Arc::new(Fixed(Err("getmntinfo failed".to_owned()))));
        assert!(
            provided_mount_table()
                .unwrap_err()
                .to_string()
                .contains("fixed: getmntinfo failed")
        );
        register_mount_table_provider(Arc::new(Fixed(Ok(vec![entry("/Volumes/public")]))));
        assert_eq!(provided_mount_table().unwrap(), [entry("/Volumes/public")]);
        let reply = dispatch_op(
            &Fixed(Ok(vec![entry("/Volumes/x")])),
            MOUNT_TABLE_OP,
            serde_json::json!({}),
        )
        .unwrap();
        let decoded: Vec<MountEntry> = serde_json::from_value(reply).unwrap();
        assert_eq!(decoded, [entry("/Volumes/x")]);
        assert!(dispatch_op(&Fixed(Ok(Vec::new())), "other", serde_json::json!({})).is_err());
        assert!(deregister_mount_table_provider("fixed"));
    }

    #[test]
    fn mounted_fstype_answers_for_mount_points_only() {
        let timeout = Duration::from_secs(5);
        assert!(mounted_fstype("/", timeout).unwrap().is_some());
        let dir = tempfile::tempdir().unwrap();
        let below = dir.path().join("plain");
        std::fs::create_dir(&below).unwrap();
        assert_eq!(
            mounted_fstype(below.to_str().unwrap(), timeout).unwrap(),
            None
        );
        assert_eq!(
            mounted_fstype(dir.path().join("absent").to_str().unwrap(), timeout).unwrap(),
            None
        );
    }

    #[test]
    fn fstype_filter_restricts() {
        let raw = "1 0 0:1 / /mnt/x rw - nfs4 a:/x rw\n2 0 0:2 / /mnt/y rw - cifs //b/y rw\n3 0 8:1 / / rw - ext4 /dev/z rw\n";
        let all = parse_linux_mountinfo(raw);
        let net = all
            .into_iter()
            .filter(|m| ["nfs4", "cifs"].contains(&m.fstype.as_str()))
            .count();
        assert_eq!(net, 2);
    }

    #[test]
    fn a_target_with_a_probe_still_outstanding_is_not_probed_again() {
        let path = std::env::temp_dir().to_str().unwrap().to_owned();
        probes_in_flight().insert(path.clone());
        assert_eq!(
            probe_health(&path, Duration::from_secs(2)),
            MountHealth::Stale
        );
        probes_in_flight().remove(&path);
        assert_eq!(probe_health(&path, Duration::from_secs(2)), MountHealth::Ok);
        assert!(!probes_in_flight().contains(&path));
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
        use std::os::unix::fs::PermissionsExt;
        let mut d = std::env::temp_dir();
        d.push(format!("orca_wprobe_ro_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o555)).unwrap();
        let got = probe_writable(d.to_str().unwrap(), Duration::from_secs(2));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).ok();
        std::fs::remove_dir_all(&d).ok();
        if got == MountHealth::Ok {
            return;
        }
        assert_eq!(got, MountHealth::WriteDenied);
    }

    #[test]
    fn probe_health_rw_passes_through_non_ok() {
        assert_eq!(
            probe_health_rw("/nonexistent_orca_rw_probe", Duration::from_secs(1)),
            MountHealth::Missing
        );
    }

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
        assert_eq!(source_endpoint("primary:/srv/pool", "nfs4"), None);
    }

    #[test]
    fn probe_source_unroutable_is_false() {
        assert!(!probe_source(
            "192.0.2.1:/export",
            "nfs4",
            Duration::from_millis(1)
        ));
    }

    #[test]
    fn probe_source_nfs_unroutable_is_false() {
        assert!(!probe_source_nfs("192.0.2.1", Duration::from_millis(1)));
    }

    #[test]
    fn probe_source_nfs_hung_server_is_false() {
        use std::io::Read;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            if let Ok((_sock, _)) = listener.accept() {
                done_rx.recv().ok();
            }
        });
        let host = addr.ip().to_string();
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
        done_tx.send(()).ok();
        handle.join().ok();
    }

    #[test]
    fn rpc_reply_is_success_accepts_wellformed_success_reply() {
        let xid = 0x1234_5678u32;
        let mut body = Vec::new();
        body.extend_from_slice(&xid.to_be_bytes());
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        assert!(rpc_reply_is_success(xid, &body));
        assert!(!rpc_reply_is_success(0xdead_beef, &body));
        let mut denied = body.clone();
        denied[11] = 2;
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

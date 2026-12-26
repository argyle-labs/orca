use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPlatform {
    Linux,
    Macos,
}

impl HostPlatform {
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MountProgram {
    LinuxMount,
    LinuxUmount,
    MacosMount,
    MacosUmount,
    MacosMountSmbfs,
    MacosMountNfs,
    MacosDiskutil,
    LinuxRclone,
    MacosRclone,
}

impl MountProgram {
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::LinuxMount => "/usr/bin/mount",
            Self::LinuxUmount => "/usr/bin/umount",
            Self::MacosMount => "/sbin/mount",
            Self::MacosUmount => "/sbin/umount",
            Self::MacosMountSmbfs => "/sbin/mount_smbfs",
            Self::MacosMountNfs => "/sbin/mount_nfs",
            Self::MacosDiskutil => "/usr/sbin/diskutil",
            Self::LinuxRclone => "/usr/bin/rclone",
            Self::MacosRclone => "/usr/local/bin/rclone",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramCall {
    pub program: MountProgram,
    pub argv: Vec<String>,
}

impl ProgramCall {
    #[must_use]
    pub fn shown(&self) -> String {
        let mut words = vec![self.program.path().to_owned()];
        words.extend(self.argv.iter().cloned());
        words.join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MountInvocation {
    OneShot(ProgramCall),
    Daemon(ProgramCall),
}

impl MountInvocation {
    #[must_use]
    pub const fn call(&self) -> &ProgramCall {
        match self {
            Self::OneShot(call) | Self::Daemon(call) => call,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CredentialDelivery {
    None,
    SealedFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountCapabilities {
    pub features: &'static [MountFeature],
    pub credentials: CredentialDelivery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MountFeature {
    ReadOnly,
    LazyUnmount,
    IdMapping,
    CacheModes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageLocation {
    pub provider: String,
    pub resource: String,
    pub path: String,
    pub protocol: String,
    pub address: String,
    pub credential_file: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetContext {
    Host,
    Guest { id: uuid::Uuid },
    Container { id: uuid::Uuid },
    CiRunner { id: uuid::Uuid },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountTarget {
    pub context: TargetContext,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRequest {
    pub location: StorageLocation,
    pub target: MountTarget,
    pub options: Vec<String>,
}

pub trait MountDriver: Send + Sync {
    fn fstypes(&self) -> &'static [&'static str];

    fn mounted_as(&self, table_fstype: &str) -> bool {
        self.fstypes().contains(&table_fstype)
    }

    fn capabilities(&self, platform: HostPlatform) -> MountCapabilities;

    fn mount(&self, spec: &MountRequest, platform: HostPlatform)
    -> Result<MountInvocation, String>;

    fn post_mount(&self, _target: &str, _platform: HostPlatform) -> Option<ProgramCall> {
        None
    }

    fn unmount(&self, target: &str, platform: HostPlatform) -> ProgramCall {
        kernel_unmount(target, platform)
    }

    fn not_mounted(&self, stderr: &str, platform: HostPlatform) -> bool {
        kernel_not_mounted(stderr, platform)
    }

    fn helper_names(&self) -> &'static [&'static str];

    fn mount_granted(
        &self,
        spec: &MountRequest,
        platform: HostPlatform,
        _grants: &RootGrants<'_>,
    ) -> Result<MountInvocation, String> {
        self.mount(spec, platform)
    }

    fn unmount_helper_names(&self) -> &'static [&'static str] {
        KERNEL_UNMOUNT_HELPERS
    }
}

pub const KERNEL_UNMOUNT_HELPERS: &[&str] = &["umount"];

#[derive(Clone, Default)]
pub struct MountDrivers(Vec<Arc<dyn MountDriver>>);

impl std::fmt::Debug for MountDrivers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|d| d.fstypes()))
            .finish()
    }
}

impl MountDrivers {
    #[must_use]
    pub fn reference() -> Self {
        Self(vec![
            Arc::new(CifsDriver),
            Arc::new(NfsDriver),
            Arc::new(RcloneS3Driver),
        ])
    }

    #[must_use]
    pub fn installed() -> Self {
        Self(
            DRIVERS
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
    }

    #[must_use]
    pub fn driver(&self, fstype: &str) -> Option<Arc<dyn MountDriver>> {
        self.0
            .iter()
            .find(|d| d.fstypes().contains(&fstype))
            .cloned()
    }

    #[must_use]
    pub fn mounted_as(&self, table_fstype: &str) -> Option<Arc<dyn MountDriver>> {
        self.0.iter().find(|d| d.mounted_as(table_fstype)).cloned()
    }
}

static DRIVERS: LazyLock<RwLock<Vec<Arc<dyn MountDriver>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn install_reference_drivers() {
    *DRIVERS.write().unwrap_or_else(PoisonError::into_inner) = MountDrivers::reference().0;
}

pub fn validate_invocation(spec: &MountRequest, call: &ProgramCall) -> Result<(), String> {
    for path in [&spec.location.address, &spec.target.path] {
        if path.starts_with('-') {
            return Err(format!("refused option-like mount path {path:?}"));
        }
    }
    if call.argv.iter().any(|a| a.contains('\0')) {
        return Err("refused mount argument containing NUL".to_owned());
    }
    if call.argv.last() != Some(&spec.target.path) {
        return Err("mount invocation must end with the target".to_owned());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceOwner {
    pub uid: u32,
    pub gid: u32,
}

impl ServiceOwner {
    pub fn parse(text: &str) -> Result<Self, String> {
        let refused =
            || format!("refused service owner {text:?}: it must be uid:gid, both non-zero");
        let (uid, gid) = text.trim().split_once(':').ok_or_else(refused)?;
        let id = |v: &str| {
            v.parse::<u32>()
                .ok()
                .filter(|n| *n > 0 && v.bytes().all(|b| b.is_ascii_digit()))
        };
        match (id(uid), id(gid)) {
            (Some(uid), Some(gid)) => Ok(Self { uid, gid }),
            _ => Err(refused()),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RootGrants<'a> {
    pub credential: Option<&'a str>,
    pub service_owner: Option<ServiceOwner>,
}

pub const S3_OWNER_MISSING: &str = "refused an s3 mount: root has no s3 service owner configured";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountPlan {
    pub mount: MountInvocation,
    pub post_mount: Option<ProgramCall>,
    pub helpers: Vec<String>,
}

impl MountPlan {
    pub fn resolve(
        spec: &MountRequest,
        platform: HostPlatform,
        drivers: &MountDrivers,
        grants: &RootGrants<'_>,
    ) -> Result<Self, String> {
        let driver = drivers.driver(&spec.location.protocol).ok_or_else(|| {
            format!(
                "no mount driver is registered for {}",
                spec.location.protocol
            )
        })?;
        if spec.location.credential_file.is_some()
            && driver.capabilities(platform).credentials != CredentialDelivery::SealedFile
        {
            return Err(format!(
                "{} on this platform cannot take a sealed credential file",
                spec.location.protocol
            ));
        }
        let mount = driver.mount_granted(spec, platform, grants)?;
        validate_invocation(spec, mount.call())?;
        Ok(Self {
            mount,
            post_mount: driver.post_mount(&spec.target.path, platform),
            helpers: owned(driver.helper_names()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmountPlan {
    pub call: ProgramCall,
    pub helpers: Vec<String>,
}

impl UnmountPlan {
    #[must_use]
    pub fn resolve(
        target: &str,
        table_fstype: Option<&str>,
        platform: HostPlatform,
        drivers: &MountDrivers,
    ) -> (Self, Option<Arc<dyn MountDriver>>) {
        let driver = table_fstype.and_then(|f| drivers.mounted_as(f));
        let plan = driver.as_ref().map_or_else(
            || Self {
                call: kernel_unmount(target, platform),
                helpers: owned(KERNEL_UNMOUNT_HELPERS),
            },
            |d| Self {
                call: d.unmount(target, platform),
                helpers: owned(d.unmount_helper_names()),
            },
        );
        (plan, driver)
    }
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

#[derive(Debug, Clone, Copy)]
enum OptValue {
    Flag,
    Number,
    NonRoot,
    Octal,
    Duration,
    Token,
    OneOf(&'static [&'static str]),
}

impl OptValue {
    fn accepts(self, value: Option<&str>) -> bool {
        let Some(v) = value else {
            return matches!(self, Self::Flag);
        };
        if v.is_empty() || v.contains([',', '=']) {
            return false;
        }
        match self {
            Self::Flag => false,
            Self::Number => v.bytes().all(|b| b.is_ascii_digit()),
            Self::NonRoot => {
                v.bytes().all(|b| b.is_ascii_digit()) && v.parse::<u32>().is_ok_and(|n| n > 0)
            }
            Self::Octal => v.bytes().all(|b| (b'0'..=b'7').contains(&b)),
            Self::Duration => {
                let digits = v.trim_end_matches(|c: char| "smhd".contains(c));
                !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
            }
            Self::Token => v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b)),
            Self::OneOf(allowed) => allowed.contains(&v),
        }
    }
}

const CREDENTIAL_KEYS: [&str; 6] = [
    "credentials",
    "cred",
    "password",
    "pass",
    "username",
    "user",
];

const ALWAYS_KERNEL: [&str; 2] = ["nosuid", "nodev"];

fn checked_options(
    options: &[String],
    allowed: &[(&str, OptValue)],
) -> Result<Vec<String>, String> {
    let mut kept = Vec::new();
    for opt in options.iter().map(|o| o.trim()).filter(|o| !o.is_empty()) {
        let (key, value) = opt
            .split_once('=')
            .map_or((opt, None), |(k, v)| (k, Some(v)));
        if CREDENTIAL_KEYS.contains(&key) {
            continue;
        }
        let rule = allowed
            .iter()
            .find(|(k, _)| *k == key)
            .ok_or_else(|| format!("refused mount option {key:?}"))?;
        if !rule.1.accepts(value) {
            return Err(format!("refused value for mount option {key:?}"));
        }
        kept.push(opt.to_owned());
    }
    Ok(kept)
}

fn hardened(mut options: Vec<String>) -> Vec<String> {
    for flag in ALWAYS_KERNEL {
        if !options.iter().any(|o| o == flag) {
            options.push(flag.to_owned());
        }
    }
    options
}

fn sealed_credential(spec: &MountRequest) -> Result<Option<&str>, String> {
    spec.location
        .credential_file
        .as_deref()
        .map(|f| {
            if crate::is_valid_secret_file_path(f) {
                Ok(f)
            } else {
                Err(format!("refused non-allowlisted credential file {f:?}"))
            }
        })
        .transpose()
}

fn with_options(mut argv: Vec<String>, options: &[String]) -> Vec<String> {
    if !options.is_empty() {
        argv.push("-o".to_owned());
        argv.push(options.join(","));
    }
    argv
}

fn kernel_mount(fstype: &str, spec: &MountRequest, options: &[String]) -> ProgramCall {
    let mut argv = with_options(vec!["-t".to_owned(), fstype.to_owned()], options);
    argv.extend([
        "--".to_owned(),
        spec.location.address.clone(),
        spec.target.path.clone(),
    ]);
    ProgramCall {
        program: MountProgram::LinuxMount,
        argv,
    }
}

#[must_use]
pub fn kernel_unmount(target: &str, platform: HostPlatform) -> ProgramCall {
    match platform {
        HostPlatform::Linux => ProgramCall {
            program: MountProgram::LinuxUmount,
            argv: ["--no-canonicalize", "-l", "-f", "--", target]
                .map(str::to_owned)
                .to_vec(),
        },
        HostPlatform::Macos => ProgramCall {
            program: MountProgram::MacosUmount,
            argv: vec!["-f".to_owned(), target.to_owned()],
        },
    }
}

#[must_use]
pub fn kernel_lazy_unmount(target: &str, platform: HostPlatform) -> ProgramCall {
    match platform {
        HostPlatform::Linux => ProgramCall {
            program: MountProgram::LinuxUmount,
            argv: ["--no-canonicalize", "-i", "-l", "--", target]
                .map(str::to_owned)
                .to_vec(),
        },
        HostPlatform::Macos => ProgramCall {
            program: MountProgram::MacosDiskutil,
            argv: ["unmount", "force", target].map(str::to_owned).to_vec(),
        },
    }
}

#[must_use]
pub fn kernel_not_mounted(stderr: &str, platform: HostPlatform) -> bool {
    match platform {
        HostPlatform::Linux => stderr.contains(": not mounted"),
        HostPlatform::Macos => stderr.contains("not currently mounted"),
    }
}

fn rshared(target: &str, platform: HostPlatform) -> Option<ProgramCall> {
    (platform == HostPlatform::Linux).then(|| ProgramCall {
        program: MountProgram::LinuxMount,
        argv: vec!["--make-rshared".to_owned(), target.to_owned()],
    })
}

const MACOS_MOUNT_FLAGS: [&str; 10] = [
    "rdonly",
    "rw",
    "nobrowse",
    "nodev",
    "nosuid",
    "noexec",
    "noowners",
    "automounted",
    "quarantine",
    "soft",
];

const SHARED_KERNEL_OPTIONS: [(&str, OptValue); 21] = [
    ("ro", OptValue::Flag),
    ("rw", OptValue::Flag),
    ("rdonly", OptValue::Flag),
    ("vers", OptValue::Token),
    ("soft", OptValue::Flag),
    ("hard", OptValue::Flag),
    ("sec", OptValue::Token),
    ("rsize", OptValue::Number),
    ("wsize", OptValue::Number),
    ("actimeo", OptValue::Number),
    ("noexec", OptValue::Flag),
    ("nosuid", OptValue::Flag),
    ("nodev", OptValue::Flag),
    ("noatime", OptValue::Flag),
    ("relatime", OptValue::Flag),
    ("_netdev", OptValue::Flag),
    ("nobrowse", OptValue::Flag),
    ("noowners", OptValue::Flag),
    ("automounted", OptValue::Flag),
    ("quarantine", OptValue::Flag),
    ("nodiratime", OptValue::Flag),
];

const CIFS_OPTIONS: [(&str, OptValue); 19] = [
    ("uid", OptValue::NonRoot),
    ("gid", OptValue::NonRoot),
    ("forceuid", OptValue::Flag),
    ("forcegid", OptValue::Flag),
    ("file_mode", OptValue::Octal),
    ("dir_mode", OptValue::Octal),
    ("noperm", OptValue::Flag),
    (
        "cache",
        OptValue::OneOf(&["strict", "loose", "none", "ro", "singleclient"]),
    ),
    ("iocharset", OptValue::Token),
    ("nobrl", OptValue::Flag),
    ("serverino", OptValue::Flag),
    ("noserverino", OptValue::Flag),
    ("mfsymlinks", OptValue::Flag),
    ("nounix", OptValue::Flag),
    ("echo_interval", OptValue::Number),
    ("domain", OptValue::Token),
    ("seal", OptValue::Flag),
    ("closetimeo", OptValue::Number),
    ("handletimeout", OptValue::Number),
];

const NFS_OPTIONS: [(&str, OptValue); 21] = [
    ("nfsvers", OptValue::Token),
    ("softreval", OptValue::Flag),
    ("timeo", OptValue::Number),
    ("retrans", OptValue::Number),
    (
        "proto",
        OptValue::OneOf(&["tcp", "tcp6", "udp", "udp6", "rdma"]),
    ),
    ("port", OptValue::Number),
    ("noac", OptValue::Flag),
    ("nolock", OptValue::Flag),
    ("lock", OptValue::Flag),
    ("intr", OptValue::Flag),
    ("nointr", OptValue::Flag),
    ("resvport", OptValue::Flag),
    ("noresvport", OptValue::Flag),
    ("nconnect", OptValue::Number),
    (
        "lookupcache",
        OptValue::OneOf(&["all", "none", "pos", "positive"]),
    ),
    (
        "local_lock",
        OptValue::OneOf(&["none", "all", "flock", "posix"]),
    ),
    ("clientaddr", OptValue::Token),
    ("acregmin", OptValue::Number),
    ("acregmax", OptValue::Number),
    ("acdirmin", OptValue::Number),
    ("acdirmax", OptValue::Number),
];

fn kernel_options(
    spec: &MountRequest,
    specific: &[(&str, OptValue)],
) -> Result<Vec<String>, String> {
    let allowed: Vec<(&str, OptValue)> = SHARED_KERNEL_OPTIONS
        .iter()
        .chain(specific)
        .copied()
        .collect();
    checked_options(&spec.options, &allowed).map(hardened)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CifsDriver;

impl CifsDriver {
    fn macos_args(spec: &MountRequest, options: Vec<String>) -> Vec<String> {
        let mut modes = Vec::new();
        let mut kept = Vec::new();
        for opt in options {
            match opt.split_once('=') {
                Some(("file_mode", mode)) => modes.extend(["-f".to_owned(), mode.to_owned()]),
                Some(("dir_mode", mode)) => modes.extend(["-d".to_owned(), mode.to_owned()]),
                None if opt == "ro" => kept.push("rdonly".to_owned()),
                None if MACOS_MOUNT_FLAGS.contains(&opt.as_str()) => kept.push(opt),
                _ => {}
            }
        }
        let mut argv = with_options(Vec::new(), &kept);
        argv.extend(modes);
        argv.extend([spec.location.address.clone(), spec.target.path.clone()]);
        argv
    }
}

impl MountDriver for CifsDriver {
    fn fstypes(&self) -> &'static [&'static str] {
        &["cifs", "smb3", "smbfs", "smb"]
    }

    fn capabilities(&self, platform: HostPlatform) -> MountCapabilities {
        match platform {
            HostPlatform::Linux => MountCapabilities {
                features: &[
                    MountFeature::ReadOnly,
                    MountFeature::LazyUnmount,
                    MountFeature::IdMapping,
                    MountFeature::CacheModes,
                ],
                credentials: CredentialDelivery::SealedFile,
            },
            HostPlatform::Macos => MountCapabilities {
                features: &[
                    MountFeature::ReadOnly,
                    MountFeature::LazyUnmount,
                    MountFeature::IdMapping,
                ],
                credentials: CredentialDelivery::None,
            },
        }
    }

    fn mount(
        &self,
        spec: &MountRequest,
        platform: HostPlatform,
    ) -> Result<MountInvocation, String> {
        let options = kernel_options(spec, &CIFS_OPTIONS)?;
        Ok(MountInvocation::OneShot(match platform {
            HostPlatform::Linux => {
                let mut options = options;
                options.extend(sealed_credential(spec)?.map(|f| format!("credentials={f}")));
                kernel_mount("cifs", spec, &options)
            }
            HostPlatform::Macos => ProgramCall {
                program: MountProgram::MacosMountSmbfs,
                argv: Self::macos_args(spec, options),
            },
        }))
    }

    fn post_mount(&self, target: &str, platform: HostPlatform) -> Option<ProgramCall> {
        rshared(target, platform)
    }

    fn helper_names(&self) -> &'static [&'static str] {
        &["mount", "umount", "mount.cifs", "mount.smb3", "mount_smbfs"]
    }

    fn unmount_helper_names(&self) -> &'static [&'static str] {
        &["umount", "umount.cifs", "umount.smb3"]
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NfsDriver;

impl MountDriver for NfsDriver {
    fn fstypes(&self) -> &'static [&'static str] {
        &["nfs", "nfs4"]
    }

    fn capabilities(&self, _platform: HostPlatform) -> MountCapabilities {
        MountCapabilities {
            features: &[
                MountFeature::ReadOnly,
                MountFeature::LazyUnmount,
                MountFeature::CacheModes,
            ],
            credentials: CredentialDelivery::None,
        }
    }

    fn mount(
        &self,
        spec: &MountRequest,
        platform: HostPlatform,
    ) -> Result<MountInvocation, String> {
        let options = kernel_options(spec, &NFS_OPTIONS)?;
        Ok(MountInvocation::OneShot(match platform {
            HostPlatform::Linux => {
                let mut options = options;
                options.push("fg".to_owned());
                kernel_mount("nfs4", spec, &options)
            }
            HostPlatform::Macos => {
                let mut argv = with_options(Vec::new(), &options);
                argv.extend([spec.location.address.clone(), spec.target.path.clone()]);
                ProgramCall {
                    program: MountProgram::MacosMountNfs,
                    argv,
                }
            }
        }))
    }

    fn post_mount(&self, target: &str, platform: HostPlatform) -> Option<ProgramCall> {
        rshared(target, platform)
    }

    fn helper_names(&self) -> &'static [&'static str] {
        &[
            "mount",
            "umount",
            "mount.nfs",
            "mount.nfs4",
            "umount.nfs",
            "mount_nfs",
        ]
    }

    fn unmount_helper_names(&self) -> &'static [&'static str] {
        &["umount", "umount.nfs", "umount.nfs4"]
    }
}

const RCLONE_OPTIONS: [(&str, OptValue); 13] = [
    ("read-only", OptValue::Flag),
    (
        "vfs-cache-mode",
        OptValue::OneOf(&["off", "minimal", "writes", "full"]),
    ),
    ("umask", OptValue::Octal),
    ("dir-cache-time", OptValue::Duration),
    ("attr-timeout", OptValue::Duration),
    ("poll-interval", OptValue::Duration),
    ("vfs-cache-max-age", OptValue::Duration),
    ("vfs-cache-max-size", OptValue::Token),
    ("vfs-read-chunk-size", OptValue::Token),
    ("buffer-size", OptValue::Token),
    ("transfers", OptValue::Number),
    ("checkers", OptValue::Number),
    ("no-modtime", OptValue::Flag),
];

const RCLONE_MIN_UMASK: u32 = 0o027;

const RCLONE_S3_KEYS: [&str; 20] = [
    "type",
    "provider",
    "endpoint",
    "access_key_id",
    "secret_access_key",
    "session_token",
    "region",
    "location_constraint",
    "acl",
    "bucket_acl",
    "force_path_style",
    "server_side_encryption",
    "sse_kms_key_id",
    "storage_class",
    "upload_cutoff",
    "chunk_size",
    "no_check_bucket",
    "v2_auth",
    "list_version",
    "use_multipart_etag",
];

fn rclone_remote(source: &str) -> Result<&str, String> {
    let refused = || format!("refused rclone source {source:?}: it must name a configured remote");
    let (name, rest) = source.split_once(':').ok_or_else(refused)?;
    let named = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !named || rest.contains('\0') {
        return Err(refused());
    }
    Ok(name)
}

fn rclone_remote_type<'a>(config: &'a str, remote: &str) -> Result<&'a str, String> {
    let refused = |why: &str| format!("refused the sealed rclone config: {why}");
    let mut section: Option<&str> = None;
    let mut keys = std::collections::BTreeMap::new();
    for line in config.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if section.is_some() {
                return Err(refused("it must define exactly one remote"));
            }
            section = Some(name);
            continue;
        }
        let (Some(_), Some((key, value))) = (section, line.split_once('=')) else {
            return Err(refused(
                "every line must be `key = value` inside the remote",
            ));
        };
        let key = key.trim();
        if key.contains(':') || !RCLONE_S3_KEYS.contains(&key) {
            return Err(refused(&format!("key {key:?} is not allowed")));
        }
        if keys.insert(key, value.trim()).is_some() {
            return Err(refused("it repeats a key"));
        }
    }
    match section {
        Some(name) if name == remote => {}
        _ => {
            return Err(format!(
                "refused rclone remote {remote:?}: the sealed config does not define it"
            ));
        }
    }
    if let Some(endpoint) = keys.get("endpoint") {
        rclone_endpoint(endpoint)?;
    }
    keys.get("type")
        .copied()
        .ok_or_else(|| refused("the remote has no type"))
}

fn rclone_endpoint(endpoint: &str) -> Result<(), String> {
    use std::net::IpAddr;
    let refused = || {
        format!("refused s3 endpoint {endpoint:?}: it points at this host or a metadata service")
    };
    let rest = endpoint
        .split_once("://")
        .map_or(endpoint, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split_once(']').map_or(v6, |(ip, _)| ip),
        None if host.matches(':').count() == 1 => host.split_once(':').map_or(host, |(h, _)| h),
        None => host,
    };
    let host = host.split('%').next().unwrap_or_default();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let named_internal = host == "localhost"
        || host.ends_with(".localhost")
        || host == "metadata"
        || host == "metadata.google.internal";
    let parsed = host.parse::<IpAddr>();
    let numeric = host.rsplit('.').next().is_some_and(|label| {
        !label.is_empty()
            && (label.bytes().all(|b| b.is_ascii_digit())
                || label.starts_with("0x")
                || label.starts_with("0X"))
    });
    if numeric && parsed.is_err() {
        return Err(refused());
    }
    let internal_ip = parsed.is_ok_and(|ip| match ip {
        IpAddr::V4(v4) => {
            v4.octets().first() == Some(&0)
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.octets() == [100, 100, 100, 200]
        }
        IpAddr::V6(v6) => {
            let mapped = v6
                .to_ipv4_mapped()
                .is_some_and(|v4| v4.is_loopback() || v4.is_link_local());
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.segments() == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]
                || mapped
        }
    });
    if host.is_empty() || named_internal || internal_ip {
        return Err(refused());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RcloneS3Driver;

impl MountDriver for RcloneS3Driver {
    fn fstypes(&self) -> &'static [&'static str] {
        &["s3"]
    }

    fn mounted_as(&self, table_fstype: &str) -> bool {
        table_fstype == "fuse.rclone"
    }

    fn capabilities(&self, _platform: HostPlatform) -> MountCapabilities {
        MountCapabilities {
            features: &[
                MountFeature::ReadOnly,
                MountFeature::LazyUnmount,
                MountFeature::IdMapping,
                MountFeature::CacheModes,
            ],
            credentials: CredentialDelivery::SealedFile,
        }
    }

    fn mount(
        &self,
        spec: &MountRequest,
        platform: HostPlatform,
    ) -> Result<MountInvocation, String> {
        self.mount_granted(spec, platform, &RootGrants::default())
    }

    fn mount_granted(
        &self,
        spec: &MountRequest,
        platform: HostPlatform,
        grants: &RootGrants<'_>,
    ) -> Result<MountInvocation, String> {
        let remote = rclone_remote(&spec.location.address)?;
        let config = sealed_credential(spec)?
            .ok_or_else(|| "refused an s3 mount without a sealed rclone config".to_owned())?;
        let contents = grants
            .credential
            .ok_or_else(|| "refused an s3 mount without a sealed rclone config".to_owned())?;
        match rclone_remote_type(contents, remote)? {
            "s3" => {}
            other => {
                return Err(format!(
                    "refused rclone remote {remote:?}: its type is {other:?}, not s3"
                ));
            }
        }
        let owner = grants
            .service_owner
            .ok_or_else(|| S3_OWNER_MISSING.to_owned())?;
        let flags: Vec<String> = spec
            .options
            .iter()
            .map(|o| o.trim().trim_start_matches('-').to_owned())
            .collect();
        let (umask, flags): (Vec<String>, Vec<String>) = checked_options(&flags, &RCLONE_OPTIONS)?
            .into_iter()
            .partition(|f| f.starts_with("umask="));
        let requested = umask
            .iter()
            .filter_map(|f| f.strip_prefix("umask="))
            .filter_map(|v| u32::from_str_radix(v, 8).ok())
            .fold(0, |acc, m| acc | m);
        let mut argv = vec![
            "mount".to_owned(),
            format!("--uid={}", owner.uid),
            format!("--gid={}", owner.gid),
            "--allow-other".to_owned(),
            "--default-permissions".to_owned(),
            format!("--umask={:04o}", requested | RCLONE_MIN_UMASK),
        ];
        argv.extend(flags.into_iter().map(|o| format!("--{o}")));
        argv.extend(["-o", "nosuid", "-o", "nodev"].map(str::to_owned));
        argv.extend(["--config".to_owned(), config.to_owned()]);
        argv.extend([spec.location.address.clone(), spec.target.path.clone()]);
        Ok(MountInvocation::Daemon(ProgramCall {
            program: match platform {
                HostPlatform::Linux => MountProgram::LinuxRclone,
                HostPlatform::Macos => MountProgram::MacosRclone,
            },
            argv,
        }))
    }

    fn helper_names(&self) -> &'static [&'static str] {
        &["rclone", "umount", "fusermount", "fusermount3"]
    }

    fn unmount_helper_names(&self) -> &'static [&'static str] {
        &["umount", "fusermount", "fusermount3"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEALED: &str = "/etc/orca/secret-files/mnt_data.secret";

    fn spec(address: &str, options: &[&str]) -> MountRequest {
        MountRequest {
            location: StorageLocation {
                provider: "willow".to_owned(),
                resource: "backups".to_owned(),
                path: String::new(),
                protocol: "cifs".to_owned(),
                address: address.to_owned(),
                credential_file: None,
            },
            target: MountTarget {
                context: TargetContext::Host,
                path: "/mnt/data".to_owned(),
            },
            options: options.iter().map(ToString::to_string).collect(),
        }
    }

    const OWNER: ServiceOwner = ServiceOwner {
        uid: 1000,
        gid: 1000,
    };

    fn granted(s: &MountRequest) -> Result<MountInvocation, String> {
        RcloneS3Driver.mount_granted(
            s,
            HostPlatform::Linux,
            &RootGrants {
                credential: Some("[garage]\ntype = s3\n"),
                service_owner: Some(OWNER),
            },
        )
    }

    fn sealed(mut s: MountRequest) -> MountRequest {
        s.location.credential_file = Some(SEALED.to_owned());
        s
    }

    fn argv(inv: &MountInvocation) -> Vec<&str> {
        inv.call().argv.iter().map(String::as_str).collect()
    }

    #[test]
    fn cifs_linux_and_macos_invocations() {
        let s = sealed(spec("//willow/backups", &["vers=3.0", "soft"]));
        let linux = CifsDriver.mount(&s, HostPlatform::Linux).unwrap();
        assert_eq!(linux.call().program, MountProgram::LinuxMount);
        assert_eq!(
            argv(&linux),
            [
                "-t",
                "cifs",
                "-o",
                "vers=3.0,soft,nosuid,nodev,credentials=/etc/orca/secret-files/mnt_data.secret",
                "--",
                "//willow/backups",
                "/mnt/data"
            ]
        );
        let mac = CifsDriver
            .mount(
                &spec(
                    "//willow/backups",
                    &[
                        "vers=3.0",
                        "ro",
                        "nobrowse",
                        "file_mode=0644",
                        "dir_mode=0755",
                    ],
                ),
                HostPlatform::Macos,
            )
            .unwrap();
        assert_eq!(mac.call().program, MountProgram::MacosMountSmbfs);
        assert_eq!(
            argv(&mac),
            [
                "-o",
                "rdonly,nobrowse,nosuid,nodev",
                "-f",
                "0644",
                "-d",
                "0755",
                "//willow/backups",
                "/mnt/data"
            ]
        );
        assert_eq!(
            CifsDriver.capabilities(HostPlatform::Macos).credentials,
            CredentialDelivery::None
        );
    }

    #[test]
    fn kernel_options_strip_user_credentials_and_refuse_injection() {
        let s = sealed(spec(
            "//willow/backups",
            &[
                "credentials=/etc/shadow",
                "username=root",
                "password=x",
                "rw",
            ],
        ));
        let linux = CifsDriver.mount(&s, HostPlatform::Linux).unwrap();
        assert_eq!(
            argv(&linux)[3],
            "rw,nosuid,nodev,credentials=/etc/orca/secret-files/mnt_data.secret"
        );
        for hostile in [
            "exec",
            "suid",
            "vers=3.0,suid",
            "uid=0=1",
            "file_mode=0644,dev",
            "x-mount.mkdir",
        ] {
            let err = CifsDriver
                .mount(&spec("//w/b", &[hostile]), HostPlatform::Linux)
                .unwrap_err();
            assert!(err.starts_with("refused"), "{hostile}: {err}");
        }
        assert!(
            NfsDriver
                .mount(&spec("maple:/d", &["sec=sys", "exec"]), HostPlatform::Macos)
                .is_err()
        );
        let mut bad = spec("//w/b", &[]);
        bad.location.credential_file = Some("/etc/shadow".to_owned());
        assert!(
            CifsDriver
                .mount(&bad, HostPlatform::Linux)
                .unwrap_err()
                .contains("non-allowlisted credential file")
        );
    }

    #[test]
    fn nfs_invocations_per_platform() {
        let s = spec("maple:/data", &["vers=4.2"]);
        assert_eq!(
            argv(&NfsDriver.mount(&s, HostPlatform::Linux).unwrap()),
            [
                "-t",
                "nfs4",
                "-o",
                "vers=4.2,nosuid,nodev,fg",
                "--",
                "maple:/data",
                "/mnt/data"
            ]
        );
        let mac = NfsDriver.mount(&s, HostPlatform::Macos).unwrap();
        assert_eq!(mac.call().program, MountProgram::MacosMountNfs);
        assert_eq!(
            argv(&mac),
            ["-o", "vers=4.2,nosuid,nodev", "maple:/data", "/mnt/data"]
        );
    }

    #[test]
    fn rclone_s3_is_a_supervised_daemon_with_a_sealed_config_last() {
        let s = sealed(spec("garage:media", &["read-only", "vfs-cache-mode=full"]));
        let inv = granted(&s).unwrap();
        assert!(matches!(inv, MountInvocation::Daemon(_)));
        assert_eq!(inv.call().program.path(), "/usr/bin/rclone");
        assert_eq!(
            argv(&inv),
            [
                "mount",
                "--uid=1000",
                "--gid=1000",
                "--allow-other",
                "--default-permissions",
                "--umask=0027",
                "--read-only",
                "--vfs-cache-mode=full",
                "-o",
                "nosuid",
                "-o",
                "nodev",
                "--config",
                SEALED,
                "garage:media",
                "/mnt/data"
            ]
        );
        for chosen_by_root in ["uid=1000", "gid=1000", "allow-other", "default-permissions"] {
            let s = sealed(spec("garage:media", &[chosen_by_root]));
            assert!(granted(&s).is_err(), "{chosen_by_root}");
        }
        for (asked, applied) in [("umask=000", "--umask=0027"), ("umask=077", "--umask=0077")] {
            let inv = granted(&sealed(spec("garage:media", &[asked]))).unwrap();
            assert!(argv(&inv).contains(&applied), "{asked}");
        }
        let err = RcloneS3Driver
            .mount_granted(
                &s,
                HostPlatform::Linux,
                &RootGrants {
                    credential: Some("[garage]\ntype = s3\n"),
                    service_owner: None,
                },
            )
            .unwrap_err();
        assert_eq!(err, S3_OWNER_MISSING);
        assert!(ServiceOwner::parse("0:1000").is_err());
        assert!(ServiceOwner::parse("1000").is_err());
        assert_eq!(ServiceOwner::parse("1000:1000\n"), Ok(OWNER));
    }

    #[test]
    fn rclone_refuses_every_flag_outside_its_allowlist() {
        for hostile in [
            "daemon",
            "--daemon",
            "config=/etc/passwd",
            "rc",
            "rc-addr=:5572",
            "log-file=/etc/cron.d/x",
            "vfs-cache-mode=everything",
            "uid=0,daemon",
            "uid=0",
            "gid=0",
            "allow-other",
            "umask=9",
        ] {
            let err = granted(&sealed(spec("garage:media", &[hostile]))).unwrap_err();
            assert!(err.starts_with("refused"), "{hostile}: {err}");
            assert_ne!(err, S3_OWNER_MISSING, "{hostile}");
        }
    }

    #[test]
    fn rclone_refuses_any_source_that_is_not_a_named_remote() {
        for source in [
            "/",
            ":local:/",
            ":s3,env_auth=true:",
            "a,b:x",
            "noremote",
            "r:\0",
        ] {
            let err = granted(&sealed(spec(source, &[]))).unwrap_err();
            assert!(
                err.contains("named remote") || err.starts_with("refused"),
                "{source}: {err}"
            );
        }
        let err = granted(&spec("garage:media", &[])).unwrap_err();
        assert!(err.contains("without a sealed rclone config"), "{err}");
    }

    #[test]
    fn rclone_remote_must_be_an_s3_remote_in_the_sealed_config() {
        let mut s = sealed(spec("garage:media", &[]));
        s.location.protocol = "s3".to_owned();
        let drivers = MountDrivers::reference();
        let resolve = |config: &str| {
            let grants = RootGrants {
                credential: Some(config),
                service_owner: Some(OWNER),
            };
            MountPlan::resolve(&s, HostPlatform::Linux, &drivers, &grants)
        };
        assert!(resolve("[garage]\ntype = s3\nprovider = Other\n").is_ok());
        assert!(
            resolve("[other]\ntype = s3\n")
                .unwrap_err()
                .contains("does not define it")
        );
        assert!(
            resolve("[garage]\ntype = local\n")
                .unwrap_err()
                .contains("not s3")
        );
        assert!(resolve("[garage]\n[x]\ntype = s3\n").is_err());
        for hostile in [
            "[garage]\ntype = s3\ntype = local\n",
            "[garage]\ntype = s3\n[garage]\ntype = local\n",
            "[garage]\ntype: local\ntype = s3\n",
            "[garage]\ntype = s3\n[other]\ntype = local\n",
            "type = s3\n[garage]\ntype = s3\n",
            "[garage]\nprovider = Other\n",
            "[garage]\ntype = s3\nenv_auth = true\n",
            "[garage]\ntype = s3\nshared_credentials_file = /root/.aws/credentials\n",
            "[garage]\ntype = s3\nprofile = default\n",
            "[garage]\ntype = s3\nendpoint:x = y\n",
        ] {
            let err = resolve(hostile).unwrap_err();
            assert!(err.starts_with("refused"), "{hostile:?}: {err}");
        }
    }

    #[test]
    fn s3_endpoints_on_this_host_or_metadata_services_are_refused() {
        for hostile in [
            "http://127.0.0.1:3900",
            "localhost:3900",
            "https://LOCALHOST./",
            "http://[::1]:9000",
            "http://[fe80::1%25eth0]:9000",
            "http://[fd00:ec2::254]",
            "http://[::ffff:127.0.0.1]",
            "http://0.0.0.0",
            "http://0.1.2.3",
            "http://2130706433",
            "http://0x7f000001",
            "http://127.1",
            "http://0177.0.0.1",
            "http://10.0.0.0x1",
            "http://metadata.google.internal",
            "http://user@127.0.0.1",
            "",
        ] {
            assert!(rclone_endpoint(hostile).is_err(), "{hostile}");
        }
        for metadata in [
            std::net::Ipv4Addr::new(169, 254, 169, 254),
            std::net::Ipv4Addr::new(100, 100, 100, 200),
        ] {
            assert!(rclone_endpoint(&format!("http://{metadata}/latest")).is_err());
        }
        for fine in [
            "https://s3.example.com",
            "http://garage.lan:3900",
            "http://[2001:db8::1]:9000",
        ] {
            assert_eq!(rclone_endpoint(fine), Ok(()), "{fine}");
        }
    }

    #[test]
    fn cifs_refuses_root_ids() {
        for hostile in ["uid=0", "gid=0", "uid=00"] {
            assert!(
                CifsDriver
                    .mount(&sealed(spec("//w/b", &[hostile])), HostPlatform::Linux)
                    .is_err(),
                "{hostile}"
            );
        }
        assert!(
            CifsDriver
                .mount(&sealed(spec("//w/b", &["uid=1000"])), HostPlatform::Linux)
                .is_ok()
        );
    }

    #[test]
    fn nfs_on_linux_always_mounts_in_the_foreground() {
        for opt in ["bg", "fg"] {
            assert!(
                NfsDriver
                    .mount(&spec("maple:/d", &[opt]), HostPlatform::Linux)
                    .is_err()
            );
        }
        let inv = NfsDriver
            .mount(&spec("maple:/d", &[]), HostPlatform::Linux)
            .unwrap();
        assert_eq!(argv(&inv)[3], "nosuid,nodev,fg");
    }

    #[test]
    fn every_program_is_an_absolute_path() {
        for program in [
            MountProgram::LinuxMount,
            MountProgram::LinuxUmount,
            MountProgram::MacosMount,
            MountProgram::MacosUmount,
            MountProgram::MacosMountSmbfs,
            MountProgram::MacosMountNfs,
            MountProgram::MacosDiskutil,
            MountProgram::LinuxRclone,
            MountProgram::MacosRclone,
        ] {
            assert!(program.path().starts_with('/'), "{program:?}");
        }
    }

    #[test]
    fn lazy_and_forced_unmounts_per_platform() {
        assert_eq!(
            kernel_lazy_unmount("/Volumes/d", HostPlatform::Macos).shown(),
            "/usr/sbin/diskutil unmount force /Volumes/d"
        );
        assert_eq!(
            kernel_lazy_unmount("/mnt/d", HostPlatform::Linux).shown(),
            "/usr/bin/umount --no-canonicalize -i -l -- /mnt/d"
        );
        assert_eq!(
            kernel_unmount("/mnt/d", HostPlatform::Linux).argv,
            ["--no-canonicalize", "-l", "-f", "--", "/mnt/d"]
        );
        assert!(kernel_not_mounted(
            "umount: /mnt/d: not mounted.",
            HostPlatform::Linux
        ));
        assert!(kernel_not_mounted(
            "umount: /V: not currently mounted",
            HostPlatform::Macos
        ));
        assert!(!kernel_not_mounted(
            "mount.cifs: not found",
            HostPlatform::Linux
        ));
    }

    #[test]
    fn unmounts_dispatch_through_the_driver_for_the_table_fstype() {
        let drivers = MountDrivers::reference();
        let (plan, driver) = UnmountPlan::resolve(
            "/mnt/s3",
            Some("fuse.rclone"),
            HostPlatform::Linux,
            &drivers,
        );
        assert!(driver.is_some());
        assert_eq!(plan.helpers, ["umount", "fusermount", "fusermount3"]);
        let (plan, _) = UnmountPlan::resolve("/mnt/d", Some("nfs4"), HostPlatform::Linux, &drivers);
        assert_eq!(plan.helpers, ["umount", "umount.nfs", "umount.nfs4"]);
        let (plan, _) = UnmountPlan::resolve("/mnt/d", Some("cifs"), HostPlatform::Linux, &drivers);
        assert!(plan.helpers.contains(&"umount.cifs".to_owned()));
        let (plan, driver) = UnmountPlan::resolve("/mnt/d", None, HostPlatform::Linux, &drivers);
        assert!(driver.is_none());
        assert_eq!(plan.call, kernel_unmount("/mnt/d", HostPlatform::Linux));
        assert_eq!(plan.helpers, ["umount"]);
    }

    #[test]
    fn every_desired_mount_fstype_resolves_after_install() {
        install_reference_drivers();
        let installed = MountDrivers::installed();
        for fstype in ["cifs", "smb3", "smbfs", "smb", "nfs", "nfs4", "s3"] {
            assert!(installed.driver(fstype).is_some(), "{fstype}");
            let mut s = spec(if fstype == "s3" { "garage:m" } else { "//w/b" }, &[]);
            s.location.protocol = fstype.to_owned();
            if fstype == "s3" {
                s = sealed(s);
            }
            let grants = RootGrants {
                credential: Some("[garage]\ntype = s3\n"),
                service_owner: Some(OWNER),
            };
            assert!(
                MountPlan::resolve(&s, HostPlatform::Linux, &installed, &grants).is_ok(),
                "{fstype}"
            );
        }
    }

    #[test]
    fn validation_fails_closed() {
        let drivers = MountDrivers::reference();
        assert!(drivers.driver("nfs4").is_some());
        assert!(drivers.driver("ceph").is_none());
        assert!(MountDrivers::default().driver("nfs4").is_none());
        let s = spec("-oexec", &[]);
        let call = NfsDriver.mount(&s, HostPlatform::Linux).unwrap();
        assert!(validate_invocation(&s, call.call()).is_err());
        let good = spec("maple:/d", &[]);
        let call = NfsDriver.mount(&good, HostPlatform::Linux).unwrap();
        assert!(validate_invocation(&good, call.call()).is_ok());
        let truncated = ProgramCall {
            program: MountProgram::LinuxMount,
            argv: vec!["maple:/d".to_owned()],
        };
        assert!(validate_invocation(&good, &truncated).is_err());
        let mut nfs = good;
        nfs.location.protocol = "nfs4".to_owned();
        assert!(
            MountPlan::resolve(&nfs, HostPlatform::Linux, &drivers, &RootGrants::default()).is_ok()
        );
        nfs.location.credential_file = Some("/etc/orca/secret-files/x.secret".to_owned());
        assert!(
            MountPlan::resolve(&nfs, HostPlatform::Linux, &drivers, &RootGrants::default())
                .unwrap_err()
                .contains("sealed")
        );
        nfs.location.protocol = "ceph".to_owned();
        assert!(
            MountPlan::resolve(&nfs, HostPlatform::Linux, &drivers, &RootGrants::default())
                .unwrap_err()
                .contains("no mount driver")
        );
    }
}

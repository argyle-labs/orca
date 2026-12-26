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
    Rclone,
}

impl MountProgram {
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::LinuxMount => "mount",
            Self::LinuxUmount => "umount",
            Self::MacosMount => "/sbin/mount",
            Self::MacosUmount => "/sbin/umount",
            Self::MacosMountSmbfs => "/sbin/mount_smbfs",
            Self::MacosMountNfs => "/sbin/mount_nfs",
            Self::MacosDiskutil => "/usr/sbin/diskutil",
            Self::Rclone => "rclone",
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

    fn capabilities(&self, platform: HostPlatform) -> MountCapabilities;

    fn mount(&self, spec: &MountRequest, platform: HostPlatform)
    -> Result<MountInvocation, String>;

    fn post_mount(&self, _target: &str, _platform: HostPlatform) -> Option<ProgramCall> {
        None
    }

    fn unmount(&self, target: &str, platform: HostPlatform) -> ProgramCall {
        kernel_unmount(target, platform)
    }

    fn lazy_unmount(&self, target: &str, platform: HostPlatform) -> ProgramCall {
        kernel_lazy_unmount(target, platform)
    }

    fn not_mounted(&self, stderr: &str, platform: HostPlatform) -> bool {
        kernel_not_mounted(stderr, platform)
    }

    fn helper_names(&self) -> &'static [&'static str];
}

static DRIVERS: LazyLock<RwLock<Vec<Arc<dyn MountDriver>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_mount_driver(protocol: Arc<dyn MountDriver>) {
    let mut g = DRIVERS.write().unwrap_or_else(PoisonError::into_inner);
    g.retain(|p| !p.fstypes().iter().any(|f| protocol.fstypes().contains(f)));
    g.push(protocol);
}

#[must_use]
pub fn mount_driver(fstype: &str) -> Option<Arc<dyn MountDriver>> {
    DRIVERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|p| p.fstypes().contains(&fstype))
        .cloned()
}

#[must_use]
pub fn mount_helper_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = DRIVERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .flat_map(|p| p.helper_names().iter().copied())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountPlan {
    pub mount: MountInvocation,
    pub post_mount: Option<ProgramCall>,
    pub helpers: Vec<String>,
}

impl MountPlan {
    pub fn resolve(spec: &MountRequest, platform: HostPlatform) -> Result<Self, String> {
        let protocol = mount_driver(&spec.location.protocol).ok_or_else(|| {
            format!(
                "no mount driver is registered for {}",
                spec.location.protocol
            )
        })?;
        if spec.location.credential_file.is_some()
            && protocol.capabilities(platform).credentials != CredentialDelivery::SealedFile
        {
            return Err(format!(
                "{} on this platform cannot take a sealed credential file",
                spec.location.protocol
            ));
        }
        let mount = protocol.mount(spec, platform)?;
        validate_invocation(spec, mount.call())?;
        Ok(Self {
            mount,
            post_mount: protocol.post_mount(&spec.target.path, platform),
            helpers: protocol
                .helper_names()
                .iter()
                .map(ToString::to_string)
                .collect(),
        })
    }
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
            argv: ["-l", "-f", "--", target].map(str::to_owned).to_vec(),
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
            argv: ["-l", "--", target].map(str::to_owned).to_vec(),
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

#[derive(Debug, Clone, Copy, Default)]
pub struct CifsDriver;

impl CifsDriver {
    fn macos_args(spec: &MountRequest) -> Vec<String> {
        let mut modes = Vec::new();
        let mut kept = Vec::new();
        for opt in spec
            .options
            .iter()
            .map(|o| o.trim())
            .filter(|o| !o.is_empty())
        {
            match opt.split_once('=') {
                Some(("file_mode", mode)) => modes.extend(["-f".to_owned(), mode.to_owned()]),
                Some(("dir_mode", mode)) => modes.extend(["-d".to_owned(), mode.to_owned()]),
                None if opt == "ro" => kept.push("rdonly".to_owned()),
                None if MACOS_MOUNT_FLAGS.contains(&opt) => kept.push(opt.to_owned()),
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
        Ok(MountInvocation::OneShot(match platform {
            HostPlatform::Linux => {
                let mut options = spec.options.clone();
                options.extend(
                    spec.location
                        .credential_file
                        .iter()
                        .map(|f| format!("credentials={f}")),
                );
                kernel_mount("cifs", spec, &options)
            }
            HostPlatform::Macos => ProgramCall {
                program: MountProgram::MacosMountSmbfs,
                argv: Self::macos_args(spec),
            },
        }))
    }

    fn post_mount(&self, target: &str, platform: HostPlatform) -> Option<ProgramCall> {
        rshared(target, platform)
    }

    fn helper_names(&self) -> &'static [&'static str] {
        &["mount", "umount", "mount.cifs", "mount.smb3", "mount_smbfs"]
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
        Ok(MountInvocation::OneShot(match platform {
            HostPlatform::Linux => kernel_mount("nfs4", spec, &spec.options),
            HostPlatform::Macos => {
                let mut argv = with_options(Vec::new(), &spec.options);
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
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RcloneS3Driver;

impl MountDriver for RcloneS3Driver {
    fn fstypes(&self) -> &'static [&'static str] {
        &["s3"]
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
        _platform: HostPlatform,
    ) -> Result<MountInvocation, String> {
        let mut argv = vec!["mount".to_owned()];
        if let Some(config) = &spec.location.credential_file {
            argv.extend(["--config".to_owned(), config.clone()]);
        }
        for opt in &spec.options {
            argv.push(format!("--{}", opt.trim_start_matches('-')));
        }
        argv.extend([spec.location.address.clone(), spec.target.path.clone()]);
        Ok(MountInvocation::Daemon(ProgramCall {
            program: MountProgram::Rclone,
            argv,
        }))
    }

    fn helper_names(&self) -> &'static [&'static str] {
        &["rclone", "umount", "fusermount", "fusermount3"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn sealed(mut s: MountRequest) -> MountRequest {
        s.location.credential_file = Some("/etc/orca/secret-files/mnt_data.secret".to_owned());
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
                "vers=3.0,soft,credentials=/etc/orca/secret-files/mnt_data.secret",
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
                "rdonly,nobrowse",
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
    fn nfs_invocations_per_platform() {
        let s = spec("maple:/data", &["vers=4.2"]);
        assert_eq!(
            argv(&NfsDriver.mount(&s, HostPlatform::Linux).unwrap()),
            [
                "-t",
                "nfs4",
                "-o",
                "vers=4.2",
                "--",
                "maple:/data",
                "/mnt/data"
            ]
        );
        let mac = NfsDriver.mount(&s, HostPlatform::Macos).unwrap();
        assert_eq!(mac.call().program, MountProgram::MacosMountNfs);
        assert_eq!(argv(&mac), ["-o", "vers=4.2", "maple:/data", "/mnt/data"]);
    }

    #[test]
    fn rclone_s3_is_a_supervised_daemon_with_a_sealed_config() {
        let s = sealed(spec("garage:media", &["read-only", "vfs-cache-mode=full"]));
        let inv = RcloneS3Driver.mount(&s, HostPlatform::Linux).unwrap();
        assert!(matches!(inv, MountInvocation::Daemon(_)));
        assert_eq!(
            argv(&inv),
            [
                "mount",
                "--config",
                "/etc/orca/secret-files/mnt_data.secret",
                "--read-only",
                "--vfs-cache-mode=full",
                "garage:media",
                "/mnt/data"
            ]
        );
    }

    #[test]
    fn lazy_and_forced_unmounts_per_platform() {
        assert_eq!(
            kernel_lazy_unmount("/Volumes/d", HostPlatform::Macos).shown(),
            "/usr/sbin/diskutil unmount force /Volumes/d"
        );
        assert_eq!(
            kernel_lazy_unmount("/mnt/d", HostPlatform::Linux).shown(),
            "umount -l -- /mnt/d"
        );
        assert_eq!(
            kernel_unmount("/mnt/d", HostPlatform::Linux).argv,
            ["-l", "-f", "--", "/mnt/d"]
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
    fn registry_routes_by_fstype_and_validation_fails_closed() {
        register_mount_driver(Arc::new(NfsDriver));
        assert!(mount_driver("nfs4").is_some());
        assert!(mount_driver("ceph").is_none());
        assert!(mount_helper_names().contains(&"mount.nfs"));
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
        assert!(MountPlan::resolve(&nfs, HostPlatform::Linux).is_ok());
        nfs.location.credential_file = Some("/etc/orca/secret-files/x.secret".to_owned());
        assert!(
            MountPlan::resolve(&nfs, HostPlatform::Linux)
                .unwrap_err()
                .contains("sealed")
        );
        nfs.location.protocol = "ceph".to_owned();
        assert!(
            MountPlan::resolve(&nfs, HostPlatform::Linux)
                .unwrap_err()
                .contains("no mount driver")
        );
    }
}

use std::path::Path;

pub trait HostFs {
    fn exists(&self, path: &Path) -> bool;
    fn os_name(&self) -> Option<String>;
    fn os_long(&self) -> Option<String>;
    fn which(&self, name: &str) -> bool;
}

#[derive(Clone, Copy, Debug)]
pub struct RealHostFs;

fn on_path(name: &str, path: Option<&std::ffi::OsStr>) -> bool {
    path.is_some_and(|path| std::env::split_paths(path).any(|dir| dir.join(name).is_file()))
}

impl HostFs for RealHostFs {
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
    fn os_name(&self) -> Option<String> {
        sysinfo::System::name()
    }
    fn os_long(&self) -> Option<String> {
        sysinfo::System::long_os_version().filter(|s| !s.is_empty())
    }
    fn which(&self, name: &str) -> bool {
        on_path(name, utils::env::var_os("PATH").as_deref())
    }
}

pub mod tag {
    pub const UNRAID: &str = "unraid";
    pub const PROXMOX_VE: &str = "proxmox-ve";
    pub const PROXMOX_BACKUP_SERVER: &str = "proxmox-backup-server";
    pub const MACOS: &str = "macos";
    pub const TRUENAS_SCALE: &str = "truenas-scale";
    pub const TRUENAS_CORE: &str = "truenas-core";
    pub const NIXOS: &str = "nixos";
    pub const DEBIAN: &str = "debian";
    pub const ALPINE: &str = "alpine";
    pub const LINUX: &str = "linux";
}

pub mod cap {
    pub const DOCKER: &str = "docker";
    pub const VM_HOST: &str = "vm-host";
    pub const LXC_HOST: &str = "lxc-host";
    pub const SMB_HOST: &str = "smb-host";
    pub const NFS_HOST: &str = "nfs-host";
    pub const ARRAY_STORAGE: &str = "array-storage";
    pub const BACKUP_TARGET: &str = "backup-target";
    pub const LAUNCHD_SERVICES: &str = "launchd-services";
    pub const CLUSTER_MEMBER: &str = "cluster-member";
}

pub fn detect<F: HostFs>(fs: &F) -> String {
    if fs.exists(Path::new("/etc/unraid-version")) || fs.os_name().as_deref() == Some("Unraid OS") {
        return tag::UNRAID.to_owned();
    }

    if fs.exists(Path::new("/etc/proxmox-backup/proxy.cfg")) {
        return tag::PROXMOX_BACKUP_SERVER.to_owned();
    }

    if fs.exists(Path::new("/etc/pve/local/pve-ssl.pem"))
        || fs.exists(Path::new("/etc/pve"))
        || fs.which("pveversion")
    {
        return tag::PROXMOX_VE.to_owned();
    }

    if fs.os_name().as_deref() == Some("Darwin") {
        return tag::MACOS.to_owned();
    }

    if let Some(long) = fs.os_long() {
        if long.starts_with("TrueNAS-SCALE") {
            return tag::TRUENAS_SCALE.to_owned();
        }
        if long.starts_with("TrueNAS-CORE") {
            return tag::TRUENAS_CORE.to_owned();
        }
    }

    if fs.exists(Path::new("/etc/NIXOS")) {
        return tag::NIXOS.to_owned();
    }

    match fs.os_name().as_deref() {
        Some("Debian GNU/Linux" | "Debian") => return tag::DEBIAN.to_owned(),
        Some("Alpine Linux" | "Alpine") => return tag::ALPINE.to_owned(),
        _ => {}
    }

    tag::LINUX.to_owned()
}

#[must_use]
pub fn expected_capabilities(system_type: &str) -> &'static [&'static str] {
    match system_type {
        tag::UNRAID => &[cap::DOCKER, cap::VM_HOST, cap::SMB_HOST, cap::ARRAY_STORAGE],
        tag::PROXMOX_VE => &[cap::VM_HOST, cap::LXC_HOST, cap::CLUSTER_MEMBER],
        tag::PROXMOX_BACKUP_SERVER => &[cap::BACKUP_TARGET],
        tag::MACOS => &[cap::LAUNCHD_SERVICES],
        _ => &[],
    }
}

pub fn detect_capabilities<F: HostFs>(fs: &F) -> Vec<String> {
    let mut caps = Vec::new();

    if fs.which("docker") {
        caps.push(cap::DOCKER.to_owned());
    }
    if fs.exists(Path::new("/etc/pve")) || fs.which("pveversion") {
        caps.push(cap::VM_HOST.to_owned());
        caps.push(cap::LXC_HOST.to_owned());
    } else {
        if fs.which("virsh") || fs.which("qemu-system-x86_64") {
            caps.push(cap::VM_HOST.to_owned());
        }
        if fs.which("lxc") {
            caps.push(cap::LXC_HOST.to_owned());
        }
    }
    if fs.which("smbd") {
        caps.push(cap::SMB_HOST.to_owned());
    }
    if fs.which("nfsd") || fs.exists(Path::new("/etc/exports")) {
        caps.push(cap::NFS_HOST.to_owned());
    }
    if fs.exists(Path::new("/etc/proxmox-backup/proxy.cfg")) {
        caps.push(cap::BACKUP_TARGET.to_owned());
    }
    if fs.exists(Path::new("/etc/unraid-version")) {
        if !caps.iter().any(|c| c == cap::ARRAY_STORAGE) {
            caps.push(cap::ARRAY_STORAGE.to_owned());
        }
        if !caps.iter().any(|c| c == cap::SMB_HOST) {
            caps.push(cap::SMB_HOST.to_owned());
        }
    }
    if fs.os_name().as_deref() == Some("Darwin") {
        caps.push(cap::LAUNCHD_SERVICES.to_owned());
    }

    caps
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::PathBuf;

    #[derive(Default)]
    struct FakeHostFs {
        files: HashSet<PathBuf>,
        os_name: Option<String>,
        os_long: Option<String>,
        on_path: HashSet<String>,
    }

    impl FakeHostFs {
        fn with_file(mut self, p: &str) -> Self {
            self.files.insert(PathBuf::from(p));
            self
        }
        fn with_os_name(mut self, n: &str) -> Self {
            self.os_name = Some(n.to_owned());
            self
        }
        fn with_os_long(mut self, n: &str) -> Self {
            self.os_long = Some(n.to_owned());
            self
        }
        fn with_bin(mut self, b: &str) -> Self {
            self.on_path.insert(b.to_owned());
            self
        }
    }

    impl HostFs for FakeHostFs {
        fn exists(&self, path: &Path) -> bool {
            self.files.contains(path)
        }
        fn os_name(&self) -> Option<String> {
            self.os_name.clone()
        }
        fn os_long(&self) -> Option<String> {
            self.os_long.clone()
        }
        fn which(&self, name: &str) -> bool {
            self.on_path.contains(name)
        }
    }

    #[test]
    fn detect_unraid_by_ident_file() {
        let fs = FakeHostFs::default().with_file("/etc/unraid-version");
        assert_eq!(detect(&fs), tag::UNRAID);
    }

    #[test]
    fn detect_unraid_by_os_name() {
        let fs = FakeHostFs::default().with_os_name("Unraid OS");
        assert_eq!(detect(&fs), tag::UNRAID);
    }

    #[test]
    fn detect_pbs_by_proxy_cfg() {
        let fs = FakeHostFs::default().with_file("/etc/proxmox-backup/proxy.cfg");
        assert_eq!(detect(&fs), tag::PROXMOX_BACKUP_SERVER);
    }

    #[test]
    fn detect_pve_by_ssl_pem() {
        let fs = FakeHostFs::default().with_file("/etc/pve/local/pve-ssl.pem");
        assert_eq!(detect(&fs), tag::PROXMOX_VE);
    }

    #[test]
    fn detect_pve_by_etc_pve_dir() {
        let fs = FakeHostFs::default().with_file("/etc/pve");
        assert_eq!(detect(&fs), tag::PROXMOX_VE);
    }

    #[test]
    fn detect_pve_by_pveversion_binary() {
        let fs = FakeHostFs::default().with_bin("pveversion");
        assert_eq!(detect(&fs), tag::PROXMOX_VE);
    }

    #[test]
    fn detect_pve_wins_over_debian_os_name() {
        let fs = FakeHostFs::default()
            .with_file("/etc/pve")
            .with_os_name("Debian GNU/Linux");
        assert_eq!(detect(&fs), tag::PROXMOX_VE);
    }

    #[test]
    fn detect_macos() {
        let fs = FakeHostFs::default().with_os_name("Darwin");
        assert_eq!(detect(&fs), tag::MACOS);
    }

    #[test]
    fn detect_truenas_scale() {
        let fs = FakeHostFs::default().with_os_long("TrueNAS-SCALE-24.10.0");
        assert_eq!(detect(&fs), tag::TRUENAS_SCALE);
    }

    #[test]
    fn detect_truenas_core() {
        let fs = FakeHostFs::default().with_os_long("TrueNAS-CORE-13.0");
        assert_eq!(detect(&fs), tag::TRUENAS_CORE);
    }

    #[test]
    fn detect_nixos() {
        let fs = FakeHostFs::default().with_file("/etc/NIXOS");
        assert_eq!(detect(&fs), tag::NIXOS);
    }

    #[test]
    fn detect_debian() {
        let fs = FakeHostFs::default().with_os_name("Debian GNU/Linux");
        assert_eq!(detect(&fs), tag::DEBIAN);
    }

    #[test]
    fn detect_debian_short_name() {
        let fs = FakeHostFs::default().with_os_name("Debian");
        assert_eq!(detect(&fs), tag::DEBIAN);
    }

    #[test]
    fn detect_alpine() {
        let fs = FakeHostFs::default().with_os_name("Alpine Linux");
        assert_eq!(detect(&fs), tag::ALPINE);
    }

    #[test]
    fn detect_alpine_short_name() {
        let fs = FakeHostFs::default().with_os_name("Alpine");
        assert_eq!(detect(&fs), tag::ALPINE);
    }

    #[test]
    fn detect_falls_through_to_linux() {
        let fs = FakeHostFs::default().with_os_name("Some Weird Distro");
        assert_eq!(detect(&fs), tag::LINUX);
    }

    #[test]
    fn detect_unknown_with_no_os_name_is_linux() {
        let fs = FakeHostFs::default();
        assert_eq!(detect(&fs), tag::LINUX);
    }

    #[test]
    fn detect_pbs_wins_over_pve_when_both_markers_present() {
        let fs = FakeHostFs::default()
            .with_file("/etc/proxmox-backup/proxy.cfg")
            .with_file("/etc/pve");
        assert_eq!(detect(&fs), tag::PROXMOX_BACKUP_SERVER);
    }

    #[test]
    fn expected_caps_unraid_includes_docker_and_smb() {
        let caps = expected_capabilities(tag::UNRAID);
        assert!(caps.contains(&cap::DOCKER));
        assert!(caps.contains(&cap::SMB_HOST));
        assert!(caps.contains(&cap::ARRAY_STORAGE));
    }

    #[test]
    fn expected_caps_pve_is_vm_lxc_cluster() {
        let caps = expected_capabilities(tag::PROXMOX_VE);
        assert!(caps.contains(&cap::VM_HOST));
        assert!(caps.contains(&cap::LXC_HOST));
        assert!(caps.contains(&cap::CLUSTER_MEMBER));
        assert!(!caps.contains(&cap::DOCKER), "PVE expected has no docker");
    }

    #[test]
    fn expected_caps_pbs_is_backup_target_only() {
        let caps = expected_capabilities(tag::PROXMOX_BACKUP_SERVER);
        assert_eq!(caps, &[cap::BACKUP_TARGET]);
    }

    #[test]
    fn expected_caps_macos_is_launchd() {
        let caps = expected_capabilities(tag::MACOS);
        assert_eq!(caps, &[cap::LAUNCHD_SERVICES]);
    }

    #[test]
    fn expected_caps_generic_distros_are_empty() {
        for t in [tag::DEBIAN, tag::ALPINE, tag::NIXOS, tag::LINUX] {
            assert!(
                expected_capabilities(t).is_empty(),
                "{t} should have no expected capabilities"
            );
        }
    }

    #[test]
    fn expected_caps_truenas_are_empty() {
        assert!(expected_capabilities(tag::TRUENAS_SCALE).is_empty());
        assert!(expected_capabilities(tag::TRUENAS_CORE).is_empty());
    }

    #[test]
    fn expected_caps_unknown_type_is_empty() {
        assert!(expected_capabilities("alien-os").is_empty());
    }

    #[test]
    fn detect_caps_docker_when_binary_on_path() {
        let fs = FakeHostFs::default().with_bin("docker");
        assert!(detect_capabilities(&fs).contains(&cap::DOCKER.to_owned()));
    }

    #[test]
    fn detect_caps_pve_implies_vm_and_lxc_host() {
        let fs = FakeHostFs::default().with_file("/etc/pve");
        let caps = detect_capabilities(&fs);
        assert!(caps.contains(&cap::VM_HOST.to_owned()));
        assert!(caps.contains(&cap::LXC_HOST.to_owned()));
    }

    #[test]
    fn detect_caps_libvirt_without_pve_gives_vm_host() {
        let fs = FakeHostFs::default().with_bin("virsh");
        let caps = detect_capabilities(&fs);
        assert!(caps.contains(&cap::VM_HOST.to_owned()));
        assert!(
            !caps.contains(&cap::LXC_HOST.to_owned()),
            "libvirt alone shouldn't imply lxc-host"
        );
    }

    #[test]
    fn detect_caps_qemu_gives_vm_host() {
        let fs = FakeHostFs::default().with_bin("qemu-system-x86_64");
        assert!(detect_capabilities(&fs).contains(&cap::VM_HOST.to_owned()));
    }

    #[test]
    fn detect_caps_lxc_alone_gives_lxc_host() {
        let fs = FakeHostFs::default().with_bin("lxc");
        assert!(detect_capabilities(&fs).contains(&cap::LXC_HOST.to_owned()));
    }

    #[test]
    fn detect_caps_smbd_gives_smb_host() {
        let fs = FakeHostFs::default().with_bin("smbd");
        assert!(detect_capabilities(&fs).contains(&cap::SMB_HOST.to_owned()));
    }

    #[test]
    fn detect_caps_nfsd_gives_nfs_host() {
        let fs = FakeHostFs::default().with_bin("nfsd");
        assert!(detect_capabilities(&fs).contains(&cap::NFS_HOST.to_owned()));
    }

    #[test]
    fn detect_caps_exports_file_gives_nfs_host() {
        let fs = FakeHostFs::default().with_file("/etc/exports");
        assert!(detect_capabilities(&fs).contains(&cap::NFS_HOST.to_owned()));
    }

    #[test]
    fn detect_caps_pbs_proxy_gives_backup_target() {
        let fs = FakeHostFs::default().with_file("/etc/proxmox-backup/proxy.cfg");
        assert!(detect_capabilities(&fs).contains(&cap::BACKUP_TARGET.to_owned()));
    }

    #[test]
    fn detect_caps_unraid_gives_array_and_smb() {
        let fs = FakeHostFs::default().with_file("/etc/unraid-version");
        let caps = detect_capabilities(&fs);
        assert!(caps.contains(&cap::ARRAY_STORAGE.to_owned()));
        assert!(caps.contains(&cap::SMB_HOST.to_owned()));
    }

    #[test]
    fn detect_caps_unraid_does_not_duplicate_smb_when_smbd_also_present() {
        let fs = FakeHostFs::default()
            .with_file("/etc/unraid-version")
            .with_bin("smbd");
        let caps = detect_capabilities(&fs);
        let smb_count = caps.iter().filter(|c| **c == cap::SMB_HOST).count();
        assert_eq!(smb_count, 1, "smb-host must appear exactly once");
    }

    #[test]
    fn detect_caps_darwin_gives_launchd() {
        let fs = FakeHostFs::default().with_os_name("Darwin");
        assert!(detect_capabilities(&fs).contains(&cap::LAUNCHD_SERVICES.to_owned()));
    }

    #[test]
    fn detect_caps_bare_linux_is_empty() {
        let fs = FakeHostFs::default().with_os_name("Linux");
        assert!(detect_capabilities(&fs).is_empty());
    }

    #[test]
    fn real_host_fs_exists_for_etc() {
        let real = RealHostFs;
        assert!(real.exists(Path::new("/etc")));
    }

    #[test]
    fn which_finds_a_file_on_the_given_path_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("orca-fake-bin"), b"").expect("write fake bin");
        let path = Some(dir.path().as_os_str());
        assert!(on_path("orca-fake-bin", path));
        assert!(!on_path("orca-absent-bin", path));
        assert!(!on_path("orca-fake-bin", None));
    }

    #[test]
    fn real_host_fs_which_misses_made_up_binary() {
        let real = RealHostFs;
        assert!(!real.which("orca-this-binary-does-not-exist-9d24f"));
    }

    #[test]
    fn real_host_fs_os_name_present() {
        let real = RealHostFs;
        assert!(real.os_name().is_some());
    }

    #[test]
    fn real_host_fs_os_long_is_some_or_none() {
        let real = RealHostFs;
        drop(real.os_long());
    }
}

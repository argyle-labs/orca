use crate::mount_guard::{Attempt, AttemptLedger, AttemptOp, HostPlatform, observe, unix_now};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use utils::procs::Process;

const MOUNT_EXEC_TIMEOUT: Duration = Duration::from_secs(25);
const KILL_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretFile {
    pub path: String,
    pub contents: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountReq {
    pub source: String,
    pub target: String,
    pub fstype: String,
    pub options: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_file: Option<SecretFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCommand {
    pub program: &'static str,
    pub argv: Vec<String>,
}

fn with_options(mut argv: Vec<String>, options: &str) -> Vec<String> {
    if !options.is_empty() {
        argv.push("-o".to_owned());
        argv.push(options.to_owned());
    }
    argv
}

#[must_use]
pub fn mount_command(req: &MountReq, platform: HostPlatform) -> HostCommand {
    let (program, mut argv) = match (platform, req.fstype.as_str()) {
        (HostPlatform::Linux, fstype) => (
            "mount",
            with_options(vec!["-t".to_owned(), fstype.to_owned()], &req.options),
        ),
        (HostPlatform::Macos, "cifs" | "smb3" | "smbfs" | "smb") => {
            ("/sbin/mount_smbfs", with_options(Vec::new(), &req.options))
        }
        (HostPlatform::Macos, "nfs" | "nfs4") => {
            ("/sbin/mount_nfs", with_options(Vec::new(), &req.options))
        }
        (HostPlatform::Macos, fstype) => (
            "/sbin/mount",
            with_options(vec!["-t".to_owned(), fstype.to_owned()], &req.options),
        ),
    };
    if platform == HostPlatform::Linux {
        argv.push("--".to_owned());
    }
    argv.push(req.source.clone());
    argv.push(req.target.clone());
    HostCommand { program, argv }
}

#[must_use]
pub fn make_rshared_command(target: &str, platform: HostPlatform) -> Option<HostCommand> {
    (platform == HostPlatform::Linux).then(|| HostCommand {
        program: "mount",
        argv: vec!["--make-rshared".to_owned(), target.to_owned()],
    })
}

#[must_use]
pub fn umount_command(target: &str, platform: HostPlatform) -> HostCommand {
    match platform {
        HostPlatform::Linux => HostCommand {
            program: "umount",
            argv: vec![
                "-l".to_owned(),
                "-f".to_owned(),
                "--".to_owned(),
                target.to_owned(),
            ],
        },
        HostPlatform::Macos => HostCommand {
            program: "/sbin/umount",
            argv: vec!["-f".to_owned(), target.to_owned()],
        },
    }
}

impl MountReq {
    pub fn check_secret_file(&self) -> Result<(), String> {
        self.secret_file
            .as_ref()
            .map_or(Ok(()), SecretFile::check_path)
    }
}

impl SecretFile {
    pub fn check_path(&self) -> Result<(), String> {
        if plugin_toolkit::storage::is_valid_secret_file_path(&self.path) {
            Ok(())
        } else {
            Err(format!(
                "refused non-allowlisted secret-file path: {}",
                self.path
            ))
        }
    }
}

pub(crate) async fn materialize_secret_file(sf: &SecretFile) -> Result<(), String> {
    sf.check_path()?;
    crate::autofs::write_atomic(&sf.path, &sf.contents, Some(0o600))
        .await
        .map_err(|e| format!("write secret-file {}: {e}", sf.path))
}

#[derive(Debug)]
pub struct MountRunner {
    pub platform: HostPlatform,
    pub bin_dir: Option<PathBuf>,
    pub timeout: Duration,
    pub kill_grace: Duration,
    pub ledger_path: PathBuf,
    pub members: fn(&Attempt) -> Vec<Process>,
}

impl MountRunner {
    pub fn host() -> std::io::Result<Self> {
        utils::privileged::refuse_host_mutation("mount")?;
        adopt_orphaned_descendants();
        Ok(Self {
            platform: HostPlatform::current(),
            bin_dir: None,
            timeout: MOUNT_EXEC_TIMEOUT,
            kill_grace: KILL_GRACE,
            ledger_path: crate::mount_guard::host_ledger_path(),
            members: crate::mount_guard::group_of,
        })
    }

    fn program(&self, program: &str) -> PathBuf {
        let name = Path::new(program)
            .file_name()
            .unwrap_or_else(|| program.as_ref());
        self.bin_dir
            .as_ref()
            .map_or_else(|| PathBuf::from(program), |dir| dir.join(name))
    }

    pub async fn mount(&self, req: &MountReq) -> Result<(), String> {
        req.check_secret_file()?;
        let _lock = self.lock()?;
        self.admit(&req.target).await?;
        if let Err(e) = tokio::fs::create_dir_all(&req.target).await {
            let _released = self.umount_admitted(&req.target).await;
            if let Err(e2) = tokio::fs::create_dir_all(&req.target).await {
                return Err(format!(
                    "create mountpoint {}: {e2} (stale-release retry after: {e})",
                    req.target
                ));
            }
        }
        if let Some(sf) = &req.secret_file {
            materialize_secret_file(sf).await?;
        }
        self.run(
            &req.target,
            AttemptOp::Mount,
            &mount_command(req, self.platform),
        )
        .await?;
        if let Some(rshared) = make_rshared_command(&req.target, self.platform) {
            match self.run(&req.target, AttemptOp::Mount, &rshared).await {
                Ok(()) => tracing::debug!(target = %req.target, "mountpoint set rshared"),
                Err(e) => tracing::warn!(
                    target = %req.target,
                    error = %e,
                    "make-rshared failed; mount succeeded but stale-bind-after-remount protection (#402) not set"
                ),
            }
        }
        Ok(())
    }

    pub async fn umount(&self, target: &str) -> Result<(), String> {
        let _lock = self.lock()?;
        self.admit(target).await?;
        self.umount_admitted(target).await
    }

    async fn umount_admitted(&self, target: &str) -> Result<(), String> {
        match self
            .run(
                target,
                AttemptOp::Unmount,
                &umount_command(target, self.platform),
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(e) if e.contains("not mounted") || e.contains("not found") => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn lock(&self) -> Result<std::fs::File, String> {
        let path = self.ledger_path.with_extension("lock");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)
            .map_err(|e| format!("another mount operation holds {}: {e}", path.display()))?;
        Ok(file)
    }

    async fn admit(&self, target: &str) -> Result<(), String> {
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        let mut view = observe(&mut ledger, unix_now(), self.members);
        if !view.wedged.is_empty() {
            for attempt in &ledger.attempts {
                if view.wedged.contains_key(&attempt.target) {
                    kill_group(attempt.pgid);
                }
            }
            tokio::time::sleep(self.kill_grace).await;
            view = observe(&mut ledger, unix_now(), self.members);
        }
        self.save(&ledger)?;
        view.admits(target).map_err(|r| r.to_string())
    }

    fn save(&self, ledger: &AttemptLedger) -> Result<(), String> {
        ledger
            .save(&self.ledger_path)
            .map_err(|e| format!("record mount attempts: {e}"))
    }

    async fn run(&self, target: &str, op: AttemptOp, cmd: &HostCommand) -> Result<(), String> {
        let program = self.program(cmd.program);
        let shown = program.display().to_string();
        let child = Command::from(utils::command::new(&program))
            .args(&cmd.argv)
            .process_group(0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn {shown}: {e}"))?;
        let pgid = child
            .id()
            .ok_or_else(|| format!("{shown} exited before it could be tracked"))?;
        let deadline = unix_now().saturating_add(self.timeout.as_secs().max(1));
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        let id = ledger.record(target, op, pgid, deadline);
        self.save(&ledger)?;
        let waited = tokio::time::timeout(self.timeout, child.wait_with_output()).await;
        if waited.is_err() {
            kill_group(pgid);
            let grace = self.kill_grace;
            let _exited =
                tokio::task::spawn_blocking(move || utils::procs::wait_exit(pgid, grace)).await;
        }
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        let lingering = ledger
            .attempts
            .iter()
            .find(|a| a.id == id)
            .is_some_and(|a| (self.members)(a).iter().any(|p| !p.has_exited()));
        if !lingering {
            ledger.forget(id);
        }
        self.save(&ledger)?;
        let out = match waited {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => return Err(format!("wait {shown}: {e}")),
            Err(_) => {
                return Err(format!(
                    "{shown} timed out after {}s (source unreachable); killed its process group{}",
                    self.timeout.as_secs(),
                    if lingering {
                        ", which survived and is tracked as stuck"
                    } else {
                        ""
                    }
                ));
            }
        };
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }
}

fn kill_group(pgid: u32) {
    let Some(leader) = i32::try_from(pgid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return;
    };
    if let Err(e) = rustix::process::kill_process_group(leader, rustix::process::Signal::KILL) {
        tracing::debug!(pgid, error = %e, "kill mount process group");
    }
}

#[cfg(target_os = "linux")]
fn adopt_orphaned_descendants() {
    if let Err(e) = rustix::process::set_child_subreaper(Some(rustix::process::getpid())) {
        tracing::warn!(error = %e, "could not become child subreaper for mount helpers");
    }
}

#[cfg(not(target_os = "linux"))]
const fn adopt_orphaned_descendants() {}

pub fn reap_exited_children() {
    while let Ok(Some(_)) = rustix::process::wait(rustix::process::WaitOptions::NOHANG) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn req(source: &str, fstype: &str, opts: &str) -> MountReq {
        MountReq {
            source: source.to_owned(),
            target: "/mnt/data".to_owned(),
            fstype: fstype.to_owned(),
            options: opts.to_owned(),
            secret_file: None,
        }
    }

    #[test]
    fn linux_mount_command_full_spec() {
        let cmd = mount_command(
            &req("10.0.0.10:/mnt/user/data", "nfs4", "vers=4.2,soft"),
            HostPlatform::Linux,
        );
        assert_eq!(cmd.program, "mount");
        assert_eq!(
            cmd.argv,
            [
                "-t",
                "nfs4",
                "-o",
                "vers=4.2,soft",
                "--",
                "10.0.0.10:/mnt/user/data",
                "/mnt/data"
            ]
        );
    }

    #[test]
    fn linux_mount_command_omits_dash_o_when_no_options() {
        let cmd = mount_command(&req("10.0.0.10:/x", "nfs4", ""), HostPlatform::Linux);
        assert_eq!(cmd.argv, ["-t", "nfs4", "--", "10.0.0.10:/x", "/mnt/data"]);
    }

    #[test]
    fn macos_smb_uses_mount_smbfs() {
        let cmd = mount_command(
            &req("//willow/backups", "smbfs", "nobrowse"),
            HostPlatform::Macos,
        );
        assert_eq!(cmd.program, "/sbin/mount_smbfs");
        assert_eq!(
            cmd.argv,
            ["-o", "nobrowse", "//willow/backups", "/mnt/data"]
        );
        assert_eq!(
            mount_command(&req("//willow/backups", "cifs", ""), HostPlatform::Macos).program,
            "/sbin/mount_smbfs"
        );
    }

    #[test]
    fn macos_nfs_uses_mount_nfs() {
        let cmd = mount_command(&req("maple:/data", "nfs4", "vers=4"), HostPlatform::Macos);
        assert_eq!(cmd.program, "/sbin/mount_nfs");
        assert_eq!(cmd.argv, ["-o", "vers=4", "maple:/data", "/mnt/data"]);
    }

    #[test]
    fn rshared_is_linux_only() {
        assert_eq!(
            make_rshared_command("/mnt/data", HostPlatform::Linux)
                .unwrap()
                .argv,
            ["--make-rshared", "/mnt/data"]
        );
        assert!(make_rshared_command("/mnt/data", HostPlatform::Macos).is_none());
    }

    #[test]
    fn umount_commands_per_platform() {
        assert_eq!(
            umount_command("/mnt/data", HostPlatform::Linux).argv,
            ["-l", "-f", "--", "/mnt/data"]
        );
        let mac = umount_command("/Volumes/data", HostPlatform::Macos);
        assert_eq!(mac.program, "/sbin/umount");
        assert_eq!(mac.argv, ["-f", "/Volumes/data"]);
    }

    struct Rig {
        dir: tempfile::TempDir,
        runner: MountRunner,
    }

    impl Rig {
        fn new(mount_script: &str, members: fn(&Attempt) -> Vec<Process>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let bin = dir.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let calls = dir.path().join("calls");
            for name in ["mount", "umount", "mount_smbfs", "mount_nfs"] {
                let path = bin.join(name);
                std::fs::write(
                    &path,
                    format!(
                        "#!/bin/sh\necho {name} >> '{}'\n{mount_script}\n",
                        calls.display()
                    ),
                )
                .unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let runner = MountRunner {
                platform: HostPlatform::current(),
                bin_dir: Some(bin),
                timeout: Duration::from_secs(1),
                kill_grace: Duration::from_millis(200),
                ledger_path: dir.path().join("run").join("mount-attempts.json"),
                members,
            };
            Self { dir, runner }
        }

        fn target(&self) -> String {
            self.dir.path().join("mnt").display().to_string()
        }

        fn calls(&self) -> usize {
            std::fs::read_to_string(self.dir.path().join("calls"))
                .unwrap_or_default()
                .lines()
                .count()
        }

        fn req(&self) -> MountReq {
            MountReq {
                source: "//willow/backups".to_owned(),
                target: self.target(),
                fstype: "cifs".to_owned(),
                options: String::new(),
                secret_file: None,
            }
        }
    }

    fn unkillable(attempt: &Attempt) -> Vec<Process> {
        vec![Process {
            pid: attempt.pgid,
            ppid: 1,
            uid: 0,
            name: "mount.cifs".to_owned(),
            args: Vec::new(),
            cpu_time: None,
            state: Some('D'),
        }]
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_second_attempt_while_the_first_is_alive() {
        let rig = Rig::new("sleep 30", crate::mount_guard::group_of);
        let req = rig.req();
        let first = rig.runner.mount(&req);
        let second = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            rig.runner.mount(&rig.req()).await
        };
        let (first, second) = tokio::join!(first, second);
        assert!(first.unwrap_err().contains("timed out"));
        assert!(second.is_err());
        assert_eq!(rig.calls(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_live_recorded_attempt_refuses_a_new_one() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let mut sleeper = Command::from(utils::command::new("sleep"))
            .arg("30")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut ledger = AttemptLedger::default();
        ledger.record(
            &rig.target(),
            AttemptOp::Mount,
            sleeper.id().unwrap(),
            unix_now() + 60,
        );
        ledger.save(&rig.runner.ledger_path).unwrap();
        let err = rig.runner.mount(&rig.req()).await.unwrap_err();
        assert!(err.contains("still running"), "{err}");
        assert_eq!(rig.calls(), 0);
        sleeper.kill().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn timed_out_group_is_killed_and_reaped() {
        let rig = Rig::new("sleep 30 & sleep 30", crate::mount_guard::group_of);
        let err = rig.runner.mount(&rig.req()).await.unwrap_err();
        assert!(err.contains("killed its process group"), "{err}");
        assert!(!err.contains("survived"), "{err}");
        assert!(
            AttemptLedger::load(&rig.runner.ledger_path)
                .attempts
                .is_empty()
        );
        assert!(rig.runner.mount(&rig.req()).await.is_err());
        assert_eq!(rig.calls(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unkillable_helper_wedges_the_target_and_nothing_under_it_is_touched() {
        let rig = Rig::new("sleep 30", unkillable);
        let err = rig.runner.mount(&rig.req()).await.unwrap_err();
        assert!(err.contains("survived and is tracked as stuck"), "{err}");
        std::fs::remove_dir_all(rig.target()).unwrap();
        let again = rig.runner.mount(&rig.req()).await.unwrap_err();
        assert!(again.starts_with("wedged:"), "{again}");
        let release = rig.runner.umount(&rig.target()).await.unwrap_err();
        assert!(release.starts_with("wedged:"), "{release}");
        assert_eq!(rig.calls(), 1);
        assert!(
            !Path::new(&rig.target()).exists(),
            "a wedged mountpoint must not be recreated"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ceiling_of_stuck_children_pauses_every_target() {
        let rig = Rig::new("exit 0", unkillable);
        let mut ledger = AttemptLedger::default();
        for (i, t) in ["/mnt/a", "/mnt/b", "/mnt/c"].iter().enumerate() {
            ledger.record(
                t,
                AttemptOp::Mount,
                3_000_000_000 + u32::try_from(i).unwrap(),
                0,
            );
        }
        ledger.save(&rig.runner.ledger_path).unwrap();
        let err = rig.runner.mount(&rig.req()).await.unwrap_err();
        assert!(err.contains("paused"), "{err}");
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn successful_mount_leaves_no_tracked_attempt() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        rig.runner.mount(&rig.req()).await.unwrap();
        assert!(
            AttemptLedger::load(&rig.runner.ledger_path)
                .attempts
                .is_empty()
        );
        assert!(rig.calls() >= 1);
    }

    #[test]
    fn host_runner_is_refused_under_test() {
        let err = MountRunner::host().err().unwrap().to_string();
        assert!(
            err.contains("refusing to run host-mutating `mount`"),
            "{err}"
        );
    }
}

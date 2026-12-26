use crate::mount_guard::{
    Attempt, AttemptLedger, AttemptOp, HostPlatform, Leader, is_mount_helper_group, observe,
    unix_now,
};
use plugin_toolkit::storage::{
    MountEntry, MountInvocation, MountPlan, MountRequest, MountTarget, ProgramCall,
    StorageLocation, TargetContext, kernel_not_mounted, kernel_unmount, validate_invocation,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use utils::procs::Process;

const MOUNT_EXEC_TIMEOUT: Duration = Duration::from_secs(25);
const KILL_GRACE: Duration = Duration::from_secs(2);
const DAEMON_POLL: Duration = Duration::from_millis(100);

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Result<MountPlan, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountError {
    Busy(String),
    Failed(String),
}

impl fmt::Display for MountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy(why) | Self::Failed(why) => f.write_str(why),
        }
    }
}

impl From<String> for MountError {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

impl MountReq {
    pub fn check_secret_file(&self) -> Result<(), String> {
        self.secret_file
            .as_ref()
            .map_or(Ok(()), SecretFile::check_path)
    }

    #[must_use]
    pub fn spec(&self) -> MountRequest {
        MountRequest {
            location: StorageLocation {
                provider: String::new(),
                resource: String::new(),
                path: String::new(),
                protocol: self.fstype.clone(),
                address: self.source.clone(),
                credential_file: self.secret_file.as_ref().map(|sf| sf.path.clone()),
            },
            target: MountTarget {
                context: TargetContext::Host,
                path: self.target.clone(),
            },
            options: self
                .options
                .split(',')
                .map(str::trim)
                .filter(|o| !o.is_empty())
                .map(ToOwned::to_owned)
                .collect(),
        }
    }

    #[must_use]
    pub fn planned(mut self, platform: HostPlatform) -> Self {
        self.plan = Some(MountPlan::resolve(&self.spec(), platform));
        self
    }

    fn checked_plan(&self) -> Result<&MountPlan, String> {
        let plan = self
            .plan
            .as_ref()
            .ok_or_else(|| format!("no mount plan was resolved for {}", self.target))?
            .as_ref()
            .map_err(|e| format!("refusing to mount {}: {e}", self.target))?;
        validate_invocation(&self.spec(), plan.mount.call())?;
        Ok(plan)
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

fn unmount_helpers() -> Vec<String> {
    vec!["umount".to_owned()]
}

#[derive(Debug)]
pub struct MountRunner {
    pub platform: HostPlatform,
    pub bin_dir: Option<PathBuf>,
    pub timeout: Duration,
    pub kill_grace: Duration,
    pub ledger_path: PathBuf,
    pub boot_id: String,
    pub members: fn(&Attempt) -> Vec<Process>,
    pub mount_table: fn() -> std::io::Result<Vec<MountEntry>>,
}

impl MountRunner {
    pub fn host() -> std::io::Result<Self> {
        utils::privileged::refuse_host_mutation("mount")?;
        Ok(Self {
            platform: HostPlatform::current(),
            bin_dir: None,
            timeout: MOUNT_EXEC_TIMEOUT,
            kill_grace: KILL_GRACE,
            ledger_path: crate::mount_guard::host_ledger_path(),
            boot_id: utils::procs::boot_id(),
            members: crate::mount_guard::group_of,
            mount_table: plugin_toolkit::storage::mount_table,
        })
    }

    #[must_use]
    pub fn worst_case_mount(&self) -> Duration {
        self.timeout * 5 + self.kill_grace * 4
    }

    fn program(&self, call: &ProgramCall) -> PathBuf {
        let program = call.program.path();
        let name = Path::new(program)
            .file_name()
            .unwrap_or_else(|| program.as_ref());
        self.bin_dir
            .as_ref()
            .map_or_else(|| PathBuf::from(program), |dir| dir.join(name))
    }

    pub async fn mount(&self, req: &MountReq) -> Result<(), MountError> {
        req.check_secret_file()?;
        let plan = req.checked_plan()?;
        let _lock = self.lock()?;
        self.admit(&req.target).await?;
        let table = (self.mount_table)().unwrap_or_default();
        self.ensure_mountpoint(&req.target, &table).await?;
        if let Some(sf) = &req.secret_file {
            materialize_secret_file(sf).await?;
        }
        match &plan.mount {
            MountInvocation::OneShot(call) => {
                self.run(&req.target, AttemptOp::Mount, call, &plan.helpers)
                    .await?;
            }
            MountInvocation::Daemon(call) => {
                self.supervise(&req.target, call, &plan.helpers).await?;
            }
        }
        if let Some(post) = &plan.post_mount {
            match self
                .run(&req.target, AttemptOp::Mount, post, &plan.helpers)
                .await
            {
                Ok(()) => tracing::debug!(target = %req.target, "post-mount step done"),
                Err(e) => tracing::warn!(
                    target = %req.target,
                    error = %e,
                    "post-mount step failed; the mount itself succeeded"
                ),
            }
        }
        Ok(())
    }

    async fn ensure_mountpoint(&self, target: &str, table: &[MountEntry]) -> Result<(), String> {
        if !crate::autofs::target_absent_from_table(table, target) {
            return Ok(());
        }
        if let Err(e) = self.create_mountpoint(target).await {
            let _released = self.umount_admitted(target).await;
            self.create_mountpoint(target).await.map_err(|e2| {
                format!("create mountpoint {target}: {e2} (stale-release retry after: {e})")
            })?;
        }
        Ok(())
    }

    async fn create_mountpoint(&self, target: &str) -> Result<(), String> {
        tokio::time::timeout(self.timeout, tokio::fs::create_dir_all(target))
            .await
            .map_err(|_| format!("timed out after {}s", self.timeout.as_secs()))?
            .map_err(|e| e.to_string())
    }

    pub async fn umount(&self, target: &str) -> Result<(), MountError> {
        let _lock = self.lock()?;
        self.admit(target).await?;
        self.umount_admitted(target).await
    }

    async fn umount_admitted(&self, target: &str) -> Result<(), MountError> {
        match self
            .run(
                target,
                AttemptOp::Unmount,
                &kernel_unmount(target, self.platform),
                &unmount_helpers(),
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(e) if kernel_not_mounted(&e, self.platform) => Ok(()),
            Err(e) => Err(MountError::Failed(e)),
        }
    }

    fn lock(&self) -> Result<std::fs::File, MountError> {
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
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(file),
            Err(rustix::io::Errno::WOULDBLOCK) => Err(MountError::Busy(format!(
                "another mount operation holds {}",
                path.display()
            ))),
            Err(e) => Err(MountError::Failed(format!("lock {}: {e}", path.display()))),
        }
    }

    async fn admit(&self, target: &str) -> Result<(), String> {
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        let mut view = observe(&mut ledger, unix_now(), &self.boot_id, self.members);
        let restarting = view
            .supervised
            .contains_key(&crate::mount_guard::norm_path(target));
        if !view.wedged.is_empty() || restarting {
            for attempt in &ledger.attempts {
                let group = (self.members)(attempt);
                let stale = view.wedged.contains_key(&attempt.target)
                    || (attempt.op == AttemptOp::Daemon
                        && attempt.target == crate::mount_guard::norm_path(target));
                if stale
                    && attempt.leader.owns(&self.boot_id, &group)
                    && is_mount_helper_group(&group, &attempt.leader.helpers)
                {
                    kill_group(attempt.leader.pgid);
                }
            }
            tokio::time::sleep(self.kill_grace).await;
            view = observe(&mut ledger, unix_now(), &self.boot_id, self.members);
        }
        if ledger.corrupt.is_none() {
            self.save(&ledger)?;
        }
        view.admits(target).map_err(|r| r.to_string())
    }

    fn save(&self, ledger: &AttemptLedger) -> Result<(), String> {
        ledger
            .save(&self.ledger_path)
            .map_err(|e| format!("record mount attempts: {e}"))
    }

    fn spawn_tracked(
        &self,
        target: &str,
        op: AttemptOp,
        call: &ProgramCall,
        helpers: &[String],
    ) -> Result<(tokio::process::Child, u32, uuid::Uuid), String> {
        let output = op != AttemptOp::Daemon;
        let program = self.program(call);
        let shown = program.display().to_string();
        let piped = || {
            if output {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            }
        };
        let child = Command::from(utils::command::new(&program))
            .args(&call.argv)
            .process_group(0)
            .stdin(std::process::Stdio::null())
            .stdout(piped())
            .stderr(piped())
            .spawn()
            .map_err(|e| format!("spawn {shown}: {e}"))?;
        let pgid = child
            .id()
            .ok_or_else(|| format!("{shown} exited before it could be tracked"))?;
        let deadline = match op {
            AttemptOp::Daemon => u64::MAX,
            AttemptOp::Mount | AttemptOp::Unmount => {
                unix_now().saturating_add(self.timeout.as_secs().max(1))
            }
        };
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        let id = ledger.record(
            target,
            op,
            Leader::on_host(pgid, &self.boot_id, helpers),
            deadline,
        );
        if let Err(e) = self.save(&ledger) {
            kill_group(pgid);
            return Err(format!("{e}; killed {shown} before it could run untracked"));
        }
        Ok((child, pgid, id))
    }

    async fn supervise(
        &self,
        target: &str,
        call: &ProgramCall,
        helpers: &[String],
    ) -> Result<(), String> {
        let (mut child, pgid, id) = self.spawn_tracked(target, AttemptOp::Daemon, call, helpers)?;
        let started = std::time::Instant::now();
        while started.elapsed() < self.timeout {
            if !crate::autofs::target_absent_from_table(
                &(self.mount_table)().unwrap_or_default(),
                target,
            ) {
                return Ok(());
            }
            if let Ok(Some(status)) = child.try_wait() {
                self.forget(id);
                return Err(format!(
                    "mount daemon for {target} exited {status} before mounting"
                ));
            }
            tokio::time::sleep(DAEMON_POLL).await;
        }
        kill_group(pgid);
        let _reaped = child.wait().await;
        self.forget(id);
        Err(format!(
            "mount daemon for {target} did not mount within {}s; killed it",
            self.timeout.as_secs()
        ))
    }

    fn forget(&self, id: uuid::Uuid) {
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        ledger.forget(id);
        if let Err(e) = self.save(&ledger) {
            tracing::warn!(error = %e, "could not update the mount attempt ledger");
        }
    }

    async fn run(
        &self,
        target: &str,
        op: AttemptOp,
        call: &ProgramCall,
        helpers: &[String],
    ) -> Result<(), String> {
        let shown = self.program(call).display().to_string();
        let (child, pgid, id) = self.spawn_tracked(target, op, call, helpers)?;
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
        if let Err(e) = self.save(&ledger) {
            tracing::warn!(target, error = %e, "could not update the mount attempt ledger after {shown}");
        }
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

    pub fn reap_exited_children(&self) {
        for attempt in AttemptLedger::load(&self.ledger_path).attempts {
            reap_group(attempt.leader.pgid);
        }
    }
}

fn group_id(pgid: u32) -> Option<rustix::process::Pid> {
    i32::try_from(pgid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
}

fn kill_group(pgid: u32) {
    let Some(leader) = group_id(pgid) else {
        return;
    };
    if let Err(e) = rustix::process::kill_process_group(leader, rustix::process::Signal::KILL) {
        tracing::debug!(pgid, error = %e, "kill mount process group");
    }
}

fn reap_group(pgid: u32) {
    let Some(group) = group_id(pgid) else {
        return;
    };
    let exited = rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOHANG;
    while let Ok(Some(_)) =
        rustix::process::waitid(rustix::process::WaitId::Pgid(Some(group)), exited)
    {}
}

#[cfg(target_os = "linux")]
pub fn adopt_orphaned_descendants() {
    if let Err(e) = rustix::process::set_child_subreaper(Some(rustix::process::getpid())) {
        tracing::warn!(error = %e, "could not become child subreaper for mount helpers");
    }
}

#[cfg(not(target_os = "linux"))]
pub const fn adopt_orphaned_descendants() {}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::storage::{CifsDriver, MountProgram, RcloneS3Driver};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, OnceLock};

    static TABLE_FILE: OnceLock<PathBuf> = OnceLock::new();

    fn rig_table() -> std::io::Result<Vec<MountEntry>> {
        let Some(path) = TABLE_FILE.get() else {
            return Ok(Vec::new());
        };
        let listed = match std::fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            listed => listed?,
        };
        Ok(listed
            .lines()
            .map(|mountpoint| MountEntry {
                source: "rig".to_owned(),
                mountpoint: mountpoint.to_owned(),
                fstype: "fuse".to_owned(),
                options: Vec::new(),
            })
            .collect())
    }

    fn mount_call(target: &str) -> ProgramCall {
        ProgramCall {
            program: MountProgram::LinuxMount,
            argv: vec![target.to_owned()],
        }
    }

    struct Rig {
        dir: tempfile::TempDir,
        runner: MountRunner,
    }

    impl Rig {
        fn new(mount_script: &str, members: fn(&Attempt) -> Vec<Process>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mount_script = mount_script.replace("@DIR@", &dir.path().display().to_string());
            let bin = dir.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let calls = dir.path().join("calls");
            plugin_toolkit::storage::register_mount_driver(Arc::new(CifsDriver));
            plugin_toolkit::storage::register_mount_driver(Arc::new(RcloneS3Driver));
            for name in [
                "mount",
                "umount",
                "mount_smbfs",
                "mount_nfs",
                "rclone",
                "diskutil",
            ] {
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
                boot_id: RIG_BOOT.to_owned(),
                members,
                mount_table: rig_table,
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
                plan: None,
            }
            .planned(self.runner.platform)
        }
    }

    const RIG_BOOT: &str = "rig-boot";

    fn unkillable(attempt: &Attempt) -> Vec<Process> {
        vec![Process {
            pid: attempt.leader.pgid,
            ppid: 1,
            uid: 0,
            name: "mount.cifs".to_owned(),
            args: Vec::new(),
            cpu_time: None,
            state: Some('D'),
            start_time: attempt.leader.start_time,
        }]
    }

    fn rig_leader(pgid: u32) -> Leader {
        Leader::on_host(pgid, RIG_BOOT, &["mount.cifs".to_owned()])
    }

    fn sleep_named(rig: &Rig, name: &str) -> PathBuf {
        let dir = rig.dir.path().join("named");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::os::unix::fs::symlink("/bin/sleep", &path).unwrap();
        path
    }

    fn stuck_mount_helper(rig: &Rig) -> tokio::process::Child {
        Command::from(utils::command::new(sleep_named(rig, "mount.cifs")))
            .arg("30")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    fn record_past_deadline(rig: &Rig, leader: Leader) {
        let mut ledger = AttemptLedger::default();
        ledger.record(&rig.target(), AttemptOp::Mount, leader, 0);
        ledger.save(&rig.runner.ledger_path).unwrap();
    }

    async fn helper_is_named(child: &tokio::process::Child) {
        let pid = child.id().unwrap();
        for _ in 0..200 {
            if utils::procs::get(pid)
                .unwrap()
                .is_some_and(|p| p.name == "mount.cifs")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("stuck helper never showed up as mount.cifs");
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
        assert!(first.unwrap_err().to_string().contains("timed out"));
        let second = second.unwrap_err();
        assert!(matches!(second, MountError::Busy(_)), "{second:?}");
        assert!(
            second.to_string().contains("another mount operation holds"),
            "{second}"
        );
        assert_eq!(rig.calls(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_surviving_attempt_from_a_dead_helper_refuses_a_new_one() {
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
            rig_leader(sleeper.id().unwrap()),
            unix_now() + 60,
        );
        ledger.save(&rig.runner.ledger_path).unwrap();
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(err.contains("still running"), "{err}");
        assert_eq!(rig.calls(), 0);
        sleeper.kill().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn timed_out_group_is_killed_and_reaped() {
        let rig = Rig::new("sleep 30 & sleep 30", crate::mount_guard::group_of);
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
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
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(err.contains("survived and is tracked as stuck"), "{err}");
        std::fs::remove_dir_all(rig.target()).unwrap();
        let again = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(again.starts_with("wedged:"), "{again}");
        let release = rig
            .runner
            .umount(&rig.target())
            .await
            .unwrap_err()
            .to_string();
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
                Leader {
                    pgid: 3_000_000_000 + u32::try_from(i).unwrap(),
                    start_time: None,
                    boot_id: RIG_BOOT.to_owned(),
                    helpers: Vec::new(),
                },
                0,
            );
        }
        ledger.save(&rig.runner.ledger_path).unwrap();
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_wedged_attempt_that_is_ours_is_killed() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let mut stuck = stuck_mount_helper(&rig);
        helper_is_named(&stuck).await;
        record_past_deadline(&rig, rig_leader(stuck.id().unwrap()));
        rig.runner.mount(&rig.req()).await.unwrap();
        assert!(
            stuck.try_wait().unwrap().is_some(),
            "our wedged helper is killed"
        );
        assert!(rig.calls() >= 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_mismatched_entry_never_kills() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let mut stuck = stuck_mount_helper(&rig);
        helper_is_named(&stuck).await;
        let pgid = stuck.id().unwrap();
        let ours = rig_leader(pgid);
        assert!(ours.start_time.is_some());
        for stranger in [
            Leader {
                start_time: ours.start_time.map(|t| t + 1),
                ..ours.clone()
            },
            Leader {
                boot_id: "an-earlier-boot".to_owned(),
                ..ours.clone()
            },
        ] {
            record_past_deadline(&rig, stranger);
            rig.runner.mount(&rig.req()).await.unwrap();
            assert!(
                stuck.try_wait().unwrap().is_none(),
                "a stranger is never killed"
            );
        }
        stuck.kill().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_wedged_group_that_is_not_a_mount_helper_is_never_killed() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let mut sleeper = Command::from(utils::command::new("sleep"))
            .arg("30")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        record_past_deadline(&rig, rig_leader(sleeper.id().unwrap()));
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(err.starts_with("wedged:"), "{err}");
        assert!(sleeper.try_wait().unwrap().is_none());
        sleeper.kill().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_ledger_that_cannot_be_written_kills_the_child_before_it_runs_untracked() {
        let rig = Rig::new(
            "sleep 30 & echo $! > '@DIR@/grandchild'; wait",
            crate::mount_guard::group_of,
        );
        std::fs::create_dir_all(rig.runner.ledger_path.join("blocker")).unwrap();
        let started = std::time::Instant::now();
        let err = rig
            .runner
            .run(
                &rig.target(),
                AttemptOp::Mount,
                &mount_call(&rig.target()),
                &[],
            )
            .await
            .unwrap_err();
        assert!(err.contains("record mount attempts"), "{err}");
        assert!(err.contains("before it could run untracked"), "{err}");
        assert!(started.elapsed() < rig.runner.timeout);
        if let Ok(pid) = std::fs::read_to_string(rig.dir.path().join("grandchild")) {
            let pid: u32 = pid.trim().parse().unwrap();
            assert!(utils::procs::wait_exit(pid, Duration::from_secs(2)).unwrap());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_ledger_update_after_the_wait_keeps_the_real_outcome() {
        let rig = Rig::new(
            "rm -f '@DIR@/run/mount-attempts.json'; mkdir -p '@DIR@/run/mount-attempts.json/blocker'; exit 0",
            crate::mount_guard::group_of,
        );
        rig.runner
            .run(
                &rig.target(),
                AttemptOp::Mount,
                &mount_call(&rig.target()),
                &[],
            )
            .await
            .unwrap();
        assert!(rig.runner.ledger_path.is_dir());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_active_mountpoint_is_not_recreated() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let table = [MountEntry {
            source: "//willow/backups".to_owned(),
            mountpoint: format!("{}/", rig.target()),
            fstype: "cifs".to_owned(),
            options: Vec::new(),
        }];
        rig.runner
            .ensure_mountpoint(&rig.target(), &table)
            .await
            .unwrap();
        assert!(!Path::new(&rig.target()).exists());
        rig.runner
            .ensure_mountpoint(&rig.target(), &[])
            .await
            .unwrap();
        assert!(Path::new(&rig.target()).is_dir());
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn macos_refuses_credential_files() {
        let mut rig = Rig::new("exit 0", crate::mount_guard::group_of);
        rig.runner.platform = HostPlatform::Macos;
        let req = MountReq {
            secret_file: Some(SecretFile {
                path: plugin_toolkit::storage::secret_file_path("/mnt/data"),
                contents: "username=u".to_owned(),
            }),
            ..rig.req()
        }
        .planned(HostPlatform::Macos);
        let err = rig.runner.mount(&req).await.unwrap_err().to_string();
        assert!(err.contains("sealed credential file"), "{err}");
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unregistered_protocol_fails_closed() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let req = MountReq {
            fstype: "ceph".to_owned(),
            plan: None,
            ..rig.req()
        };
        let unplanned = rig.runner.mount(&req).await.unwrap_err().to_string();
        assert!(unplanned.contains("no mount plan"), "{unplanned}");
        let err = rig
            .runner
            .mount(&req.planned(rig.runner.platform))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("no mount driver is registered for ceph"),
            "{err}"
        );
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_mount_daemon_is_supervised_and_restarted() {
        let rig = Rig::new(
            "for a; do t=$a; done; echo \"$t\" > '@DIR@/table'; '@DIR@/named/rclone' 30",
            crate::mount_guard::group_of,
        );
        sleep_named(&rig, "rclone");
        TABLE_FILE.set(rig.dir.path().join("table")).unwrap();
        let req = MountReq {
            source: "garage:media".to_owned(),
            fstype: "s3".to_owned(),
            plan: None,
            ..rig.req()
        }
        .planned(rig.runner.platform);
        rig.runner.mount(&req).await.unwrap();
        let first = AttemptLedger::load(&rig.runner.ledger_path).attempts;
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].op, AttemptOp::Daemon);
        let first_pid = first[0].leader.pgid;
        assert!(!utils::procs::wait_exit(first_pid, Duration::from_millis(50)).unwrap());
        std::fs::write(rig.dir.path().join("table"), "").unwrap();
        rig.runner.mount(&req).await.unwrap();
        assert!(utils::procs::wait_exit(first_pid, Duration::from_secs(2)).unwrap());
        let second = AttemptLedger::load(&rig.runner.ledger_path).attempts;
        assert_eq!(second.len(), 1);
        kill_group(second[0].leader.pgid);
    }

    #[test]
    fn reaping_waits_only_on_recorded_groups() {
        let dir = tempfile::tempdir().unwrap();
        let runner = MountRunner {
            platform: HostPlatform::current(),
            bin_dir: None,
            timeout: Duration::from_secs(1),
            kill_grace: Duration::from_millis(100),
            ledger_path: dir.path().join("mount-attempts.json"),
            boot_id: RIG_BOOT.to_owned(),
            members: crate::mount_guard::group_of,
            mount_table: rig_table,
        };
        let spawn_exited = || {
            let child = std::os::unix::process::CommandExt::process_group(
                &mut utils::command::new("true"),
                0,
            )
            .spawn()
            .unwrap();
            assert!(utils::procs::wait_exit(child.id(), Duration::from_secs(5)).unwrap());
            child
        };
        let mut recorded = spawn_exited();
        let mut unrelated = spawn_exited();
        let mut ledger = AttemptLedger::default();
        ledger.record("/mnt/a", AttemptOp::Mount, rig_leader(recorded.id()), 0);
        ledger.save(&runner.ledger_path).unwrap();
        runner.reap_exited_children();
        assert!(
            recorded.try_wait().is_err(),
            "the recorded group was reaped"
        );
        assert!(
            unrelated.try_wait().unwrap().is_some(),
            "an unrelated child is left for its owner"
        );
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

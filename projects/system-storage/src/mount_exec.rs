use crate::mount_guard::{
    Attempt, AttemptLedger, AttemptOp, HostPlatform, Leader, is_mount_helper_group, norm_path,
    observe, unix_now,
};
use plugin_toolkit::storage::{
    MountDrivers, MountHealth, MountInvocation, MountPlan, MountRequest, MountTarget, ProgramCall,
    RootGrants, ServiceOwner, StorageLocation, TargetContext, UnmountPlan, kernel_not_mounted,
};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use utils::procs::Process;

const MOUNT_EXEC_TIMEOUT: Duration = Duration::from_secs(25);
const KILL_GRACE: Duration = Duration::from_secs(2);
const DAEMON_POLL: Duration = Duration::from_millis(100);
const HELPER_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const HOLD_SHELL: &str = "/bin/sh";
const HOLD_UNTIL_RECORDED: &str = r#"read -r _ || exit 125; exec "$0" "$@""#;
#[cfg(target_os = "macos")]
pub const DEFAULT_MOUNT_ROOT: &str = "/Volumes/orca";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_MOUNT_ROOT: &str = "/mnt/orca";
pub const MOUNT_ROOTS_FILE: &str = "/etc/orca/mount-roots";
pub const S3_OWNER_FILE: &str = "/etc/orca/s3-owner";

#[derive::orca_struct(no_schema, eq, verbatim)]
pub struct SecretFile {
    pub path: String,
    pub contents: String,
}

#[derive::orca_struct(omit_empty, no_schema, eq, verbatim)]
#[serde(deny_unknown_fields)]
pub struct MountReq {
    pub source: String,
    pub target: String,
    pub fstype: String,
    pub options: String,
    #[serde(default)]
    pub secret_file: Option<SecretFile>,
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
    materialize_secret_file_under(Path::new("/"), sf).await
}

async fn materialize_secret_file_under(root: &Path, sf: &SecretFile) -> Result<(), String> {
    sf.check_path()?;
    let path = root.join(sf.path.trim_start_matches('/'));
    utils::atomic::write_mode_async(&path, sf.contents.as_bytes(), Some(0o600))
        .await
        .map_err(|e| format!("write secret-file {}: {e}", sf.path))
}

pub type MountedAt = Arc<dyn Fn(&str, Duration) -> std::io::Result<Option<String>> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admission {
    Clear,
    Served,
}

pub struct MountRunner {
    pub platform: HostPlatform,
    pub drivers: MountDrivers,
    pub bin_dir: Option<PathBuf>,
    pub trusted_owner: u32,
    pub mount_roots: Vec<PathBuf>,
    pub s3_owner: Result<Option<ServiceOwner>, String>,
    pub timeout: Duration,
    pub kill_grace: Duration,
    pub ledger_path: PathBuf,
    pub boot_id: String,
    pub members: fn(&Attempt) -> Vec<Process>,
    pub mounted_at: MountedAt,
    pub daemon_health: fn(&str, Duration) -> MountHealth,
    pub start_time_of: fn(u32) -> Option<u64>,
    pub secret_root: PathBuf,
}

impl fmt::Debug for MountRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MountRunner")
            .field("platform", &self.platform)
            .field("drivers", &self.drivers)
            .field("mount_roots", &self.mount_roots)
            .field("ledger_path", &self.ledger_path)
            .finish_non_exhaustive()
    }
}

impl MountRunner {
    pub fn host() -> std::io::Result<Self> {
        utils::privileged::refuse_host_mutation("mount")?;
        create_default_root()?;
        Ok(Self {
            platform: HostPlatform::current(),
            drivers: MountDrivers::installed(),
            bin_dir: None,
            trusted_owner: 0,
            mount_roots: host_mount_roots().map_err(std::io::Error::other)?,
            s3_owner: host_s3_owner(),
            timeout: MOUNT_EXEC_TIMEOUT,
            kill_grace: KILL_GRACE,
            ledger_path: crate::mount_guard::host_ledger_path(),
            boot_id: utils::procs::boot_id()?,
            members: crate::mount_guard::group_of,
            mounted_at: Arc::new(plugin_toolkit::storage::mounted_fstype),
            daemon_health: plugin_toolkit::storage::probe_health,
            start_time_of: crate::mount_guard::start_time_of,
            secret_root: PathBuf::from("/"),
        })
    }

    #[must_use]
    pub fn worst_case_mount(&self) -> Duration {
        self.timeout * 5 + self.kill_grace * 4
    }

    fn program(&self, call: &ProgramCall) -> Result<PathBuf, String> {
        let program = call.program.path();
        let name = Path::new(program)
            .file_name()
            .unwrap_or_else(|| program.as_ref());
        let path = self
            .bin_dir
            .as_ref()
            .map_or_else(|| PathBuf::from(program), |dir| dir.join(name));
        let canonical =
            std::fs::canonicalize(&path).map_err(|e| format!("resolve {}: {e}", path.display()))?;
        for dir in canonical.ancestors().skip(1) {
            self.check_trusted(dir)?;
        }
        let meta = self.check_trusted(&canonical)?;
        if !meta.is_file() {
            return Err(format!(
                "refused {}: not a regular file",
                canonical.display()
            ));
        }
        Ok(canonical)
    }

    fn check_trusted(&self, path: &Path) -> Result<std::fs::Metadata, String> {
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("inspect {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("refused {}: it is a symlink", path.display()));
        }
        if !owned_and_closed(&meta, self.trusted_owner) {
            return Err(format!(
                "refused {}: it must be owned by root and not group- or world-writable",
                path.display()
            ));
        }
        Ok(meta)
    }

    fn mounted(&self, target: &str) -> Result<Option<String>, String> {
        (self.mounted_at)(target, self.timeout)
            .map_err(|e| format!("check whether {target} is mounted: {e}"))
    }

    fn is_mounted(&self, target: &str) -> bool {
        self.mounted(target).is_ok_and(|m| m.is_some())
    }

    fn mount_root(&self, target: &str) -> Result<PathBuf, String> {
        root_for(target, &self.mount_roots)
    }

    async fn inspect<T: Send + 'static>(
        &self,
        target: &str,
        check: impl FnOnce(&Path, &Path) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let root = self.mount_root(target)?;
        let owned = PathBuf::from(target);
        utils::time::bounded(
            self.timeout,
            format!("inspecting {target}"),
            tokio::task::spawn_blocking(move || check(&root, &owned)),
        )
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("inspect {target}: {e}"))?
    }

    async fn check_target_dirs(&self, target: &str, include_target: bool) -> Result<(), String> {
        let trusted = self.trusted_owner;
        self.inspect(target, move |root, target| {
            trusted_dirs(root, target, include_target, trusted)
        })
        .await
    }

    pub async fn mount(&self, req: &MountReq) -> Result<(), MountError> {
        req.check_secret_file()?;
        let plan = MountPlan::resolve(
            &req.spec(),
            self.platform,
            &self.drivers,
            &RootGrants {
                credential: req.secret_file.as_ref().map(|sf| sf.contents.as_str()),
                service_owner: self.s3_owner.as_ref().ok().copied().flatten(),
            },
        )
        .map_err(|e| match &self.s3_owner {
            Err(why) if e == plugin_toolkit::storage::S3_OWNER_MISSING => {
                format!("refusing to mount {}: {e} ({why})", req.target)
            }
            _ => format!("refusing to mount {}: {e}", req.target),
        })?;
        self.mount_root(&req.target)?;
        let _lock = self.lock()?;
        self.mount_locked(req, &plan).await
    }

    async fn mount_locked(&self, req: &MountReq, plan: &MountPlan) -> Result<(), MountError> {
        if self.admit(&req.target).await? == Admission::Served {
            return Ok(());
        }
        let mounted = self.mounted(&req.target)?.is_some();
        self.ensure_mountpoint(&req.target, mounted).await?;
        if let Some(sf) = &req.secret_file {
            materialize_secret_file_under(&self.secret_root, sf).await?;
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

    async fn ensure_mountpoint(&self, target: &str, mounted: bool) -> Result<(), String> {
        if mounted {
            return self.check_target_dirs(target, false).await;
        }
        self.check_target_dirs(target, true).await?;
        if let Err(e) = self.create_mountpoint(target).await {
            let _released = self.umount_admitted(target).await;
            self.create_mountpoint(target).await.map_err(|e2| {
                format!("create mountpoint {target}: {e2} (stale-release retry after: {e})")
            })?;
        }
        self.check_target_dirs(target, true).await
    }

    async fn create_mountpoint(&self, target: &str) -> Result<(), String> {
        utils::time::bounded(
            self.timeout,
            format!("create mountpoint {target}"),
            tokio::fs::create_dir_all(target),
        )
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
    }

    pub async fn umount(&self, target: &str) -> Result<(), MountError> {
        self.mount_root(target)?;
        let _lock = self.lock()?;
        self.admit_op(target, AttemptOp::Unmount).await?;
        self.check_target_dirs(target, false).await?;
        self.umount_admitted(target).await
    }

    async fn umount_admitted(&self, target: &str) -> Result<(), MountError> {
        let fstype = self.mounted(target).ok().flatten();
        let (plan, driver) =
            UnmountPlan::resolve(target, fstype.as_deref(), self.platform, &self.drivers);
        match self
            .run(target, AttemptOp::Unmount, &plan.call, &plan.helpers)
            .await
        {
            Ok(()) => {}
            Err(e)
                if driver.as_ref().map_or_else(
                    || kernel_not_mounted(&e, self.platform),
                    |d| d.not_mounted(&e, self.platform),
                ) => {}
            Err(e) => self.detach(target, &plan.call, e).await?,
        }
        self.stop_daemons(target).await;
        Ok(())
    }

    async fn detach(
        &self,
        target: &str,
        tried: &ProgramCall,
        why: String,
    ) -> Result<(), MountError> {
        let detach = plugin_toolkit::storage::kernel_lazy_unmount(target, self.platform);
        if detach == *tried {
            return Err(MountError::Failed(why));
        }
        let helpers: Vec<String> = plugin_toolkit::storage::KERNEL_UNMOUNT_HELPERS
            .iter()
            .map(|h| (*h).to_owned())
            .collect();
        self.run(target, AttemptOp::Unmount, &detach, &helpers)
            .await
            .map_err(|e| MountError::Failed(format!("{why}; lazy detach also failed: {e}")))
    }

    async fn stop_daemons(&self, target: &str) {
        let target = norm_path(target);
        let daemons = |ledger: &AttemptLedger| -> Vec<Attempt> {
            ledger
                .attempts
                .iter()
                .filter(|a| a.op == AttemptOp::Daemon && a.target == target)
                .filter(|a| {
                    let group = (self.members)(a);
                    a.leader.owns(&self.boot_id, &group)
                        && is_mount_helper_group(&group, &a.leader.helpers)
                })
                .cloned()
                .collect()
        };
        let running = daemons(&AttemptLedger::load(&self.ledger_path));
        if running.is_empty() {
            return;
        }
        for attempt in &running {
            signal_group(attempt.leader.pgid, rustix::process::Signal::TERM);
        }
        tokio::time::sleep(self.kill_grace).await;
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        for attempt in daemons(&ledger) {
            kill_group(attempt.leader.pgid);
        }
        for attempt in &running {
            reap_group(attempt.leader.pgid);
        }
        observe(&mut ledger, unix_now(), &self.boot_id, self.members);
        if let Err(e) = self.save(&ledger) {
            tracing::warn!(error = %e, "could not update the mount attempt ledger after stopping a daemon");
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

    async fn daemon_serves(&self, target: &str) -> bool {
        if !self.is_mounted(target) {
            return false;
        }
        let (health, owned, timeout) = (self.daemon_health, target.to_owned(), self.timeout);
        tokio::task::spawn_blocking(move || health(&owned, timeout))
            .await
            .is_ok_and(|h| h == MountHealth::Ok)
    }

    async fn admit(&self, target: &str) -> Result<Admission, MountError> {
        self.admit_op(target, AttemptOp::Mount).await
    }

    async fn admit_op(&self, target: &str, op: AttemptOp) -> Result<Admission, MountError> {
        let normed = norm_path(target);
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        let mut view = observe(&mut ledger, unix_now(), &self.boot_id, self.members);
        let supervised = view.supervised.contains_key(&normed);
        let served = supervised && self.daemon_serves(target).await;
        let restarting = supervised && !served;
        if restarting && let Some(wait) = ledger.restart_backoff(&normed, unix_now()) {
            return Err(MountError::Busy(format!(
                "the mount daemon for {target} is backing off; next restart in {wait}s"
            )));
        }
        if !view.wedged.is_empty() || restarting {
            for attempt in &ledger.attempts {
                let group = (self.members)(attempt);
                let stale = view.wedged.contains_key(&attempt.target)
                    || (restarting && attempt.op == AttemptOp::Daemon && attempt.target == normed);
                if stale
                    && attempt.leader.owns(&self.boot_id, &group)
                    && is_mount_helper_group(&group, &attempt.leader.helpers)
                {
                    kill_group(attempt.leader.pgid);
                }
            }
            if restarting {
                ledger.note_restart(&normed, unix_now());
            }
            tokio::time::sleep(self.kill_grace).await;
            view = observe(&mut ledger, unix_now(), &self.boot_id, self.members);
        }
        if ledger.corrupt.is_none() {
            self.save(&ledger)?;
        }
        view.admits_op(target, op)
            .map_err(|r| MountError::Failed(r.to_string()))?;
        Ok(if served {
            Admission::Served
        } else {
            Admission::Clear
        })
    }

    fn save(&self, ledger: &AttemptLedger) -> Result<(), String> {
        ledger
            .save(&self.ledger_path)
            .map_err(|e| format!("record mount attempts: {e}"))
    }

    async fn spawn_tracked(
        &self,
        target: &str,
        op: AttemptOp,
        call: &ProgramCall,
        helpers: &[String],
    ) -> Result<(tokio::process::Child, u32, uuid::Uuid), String> {
        let output = op != AttemptOp::Daemon;
        if op == AttemptOp::Unmount {
            self.inspect(target, verify_unmount_target).await?;
        } else {
            self.inspect(target, verify_target).await?;
        }
        let program = self.program(call)?;
        let shown = program.display().to_string();
        let piped = || {
            if output {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            }
        };
        let mut child = Command::from(utils::command::new(HOLD_SHELL))
            .arg("-c")
            .arg(HOLD_UNTIL_RECORDED)
            .arg(&program)
            .args(&call.argv)
            .env_clear()
            .env("PATH", HELPER_PATH)
            .process_group(0)
            .stdin(std::process::Stdio::piped())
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
        let Some(start_time) = (self.start_time_of)(pgid) else {
            kill_group(pgid);
            let _reaped = child.wait().await;
            return Err(format!(
                "could not read the start time of {shown}; killed it before it could run untracked"
            ));
        };
        let leader = Leader {
            pgid,
            start_time: Some(start_time),
            boot_id: self.boot_id.clone(),
            helpers: helpers.to_vec(),
        };
        let mut ledger = AttemptLedger::load(&self.ledger_path);
        let id = ledger.record(target, op, leader, deadline);
        let recorded = match self.save(&ledger) {
            Ok(()) => release(&mut child)
                .await
                .map_err(|e| format!("release after recording: {e}")),
            Err(e) => Err(e),
        };
        if let Err(e) = recorded {
            kill_group(pgid);
            let _reaped = child.wait().await;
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
        if self.is_mounted(target) {
            self.umount_admitted(target)
                .await
                .map_err(|e| format!("release the stale mount at {target}: {e}"))?;
        }
        let (mut child, pgid, id) = self
            .spawn_tracked(target, AttemptOp::Daemon, call, helpers)
            .await?;
        let started = Instant::now();
        while started.elapsed() < self.timeout {
            if self.is_mounted(target) {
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
        let (child, pgid, id) = self.spawn_tracked(target, op, call, helpers).await?;
        let shown = call.program.path();
        let waited = tokio::time::timeout(self.timeout, child.wait_with_output()).await;
        if waited.is_err() {
            kill_group(pgid);
            let grace = self.kill_grace;
            let _exited = tokio::task::spawn_blocking(move || wait_group_exit(pgid, grace)).await;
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

pub fn root_for(target: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let canonical = target.starts_with('/')
        && norm_path(target) == target
        && !target.split('/').any(|c| c == "..");
    if !canonical {
        return Err(format!("refused non-canonical mount target {target:?}"));
    }
    let path = Path::new(target);
    roots
        .iter()
        .find(|root| path.starts_with(root) && path != root.as_path())
        .cloned()
        .ok_or_else(|| format!("refused mount target {target} outside the mount roots"))
}

pub fn host_mount_roots() -> Result<Vec<PathBuf>, String> {
    load_mount_roots(Path::new(MOUNT_ROOTS_FILE), 0)
}

fn load_mount_roots(file: &Path, owner: u32) -> Result<Vec<PathBuf>, String> {
    let mut roots = vec![PathBuf::from(DEFAULT_MOUNT_ROOT)];
    if let Some(listed) = read_root_file(file, owner)? {
        roots.extend(parse_mount_roots(&listed)?);
    }
    Ok(roots)
}

pub fn host_s3_owner() -> Result<Option<ServiceOwner>, String> {
    load_s3_owner(Path::new(S3_OWNER_FILE), 0)
}

fn load_s3_owner(file: &Path, owner: u32) -> Result<Option<ServiceOwner>, String> {
    read_root_file(file, owner)?
        .map(|text| ServiceOwner::parse(&text))
        .transpose()
}

fn read_root_file(file: &Path, owner: u32) -> Result<Option<String>, String> {
    use rustix::fs::{Mode, OFlags};
    let refused = || {
        format!(
            "refused {}: it and every directory above it must be owned by root and not group- or world-writable",
            file.display()
        )
    };
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(refused());
    };
    let dir = match std::fs::canonicalize(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        resolved => resolved.map_err(|e| format!("resolve {}: {e}", dir.display()))?,
    };
    for ancestor in dir.ancestors() {
        let meta = std::fs::symlink_metadata(ancestor)
            .map_err(|e| format!("inspect {}: {e}", ancestor.display()))?;
        if !meta.is_dir() || !owned_and_closed(&meta, owner) {
            return Err(refused());
        }
    }
    let opened = rustix::fs::open(
        dir.join(name),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    );
    let mut opened = match opened {
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        opened => std::fs::File::from(opened.map_err(|e| format!("{}: {e}", refused()))?),
    };
    let meta = opened
        .metadata()
        .map_err(|e| format!("inspect {}: {e}", file.display()))?;
    if !meta.is_file() || !owned_and_closed(&meta, owner) {
        return Err(refused());
    }
    std::io::read_to_string(&mut opened)
        .map(Some)
        .map_err(|e| format!("read {}: {e}", file.display()))
}

fn parse_mount_roots(listed: &str) -> Result<Vec<PathBuf>, String> {
    listed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|line| {
            let canonical = line.starts_with('/') && line != "/" && norm_path(line) == line;
            if canonical {
                Ok(PathBuf::from(line))
            } else {
                Err(format!(
                    "refused mount root {line:?}: it must be an absolute canonical path below /"
                ))
            }
        })
        .collect()
}

fn owned_and_closed(meta: &std::fs::Metadata, trusted: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    (meta.uid() == 0 || meta.uid() == trusted) && meta.mode() & 0o022 == 0
}

pub fn check_mount_root(path: &Path, owner: u32) -> Result<(), String> {
    let meta =
        std::fs::symlink_metadata(path).map_err(|e| format!("inspect {}: {e}", path.display()))?;
    if meta.is_dir() && owned_and_closed(&meta, owner) {
        Ok(())
    } else {
        Err(format!(
            "refused mount root {}: it must be a directory owned by root and not group- or world-writable",
            path.display()
        ))
    }
}

#[must_use]
pub fn default_root_problem() -> Option<String> {
    let root = Path::new(DEFAULT_MOUNT_ROOT);
    root.symlink_metadata()
        .is_ok()
        .then(|| check_mount_root(root, 0).err())
        .flatten()
}

fn create_default_root() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = Path::new(DEFAULT_MOUNT_ROOT);
    if let Err(e) = root.symlink_metadata() {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(e);
        }
        std::fs::create_dir_all(root)?;
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o755))?;
    }
    check_mount_root(root, 0).map_err(std::io::Error::other)
}

fn trusted_dirs(
    root: &Path,
    target: &Path,
    include_target: bool,
    trusted: u32,
) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    if !target.starts_with(root) {
        return Err(format!(
            "{} is outside {}",
            target.display(),
            root.display()
        ));
    }
    let mut parts: Vec<_> = target.components().collect();
    if !include_target {
        parts.pop();
    }
    let mut at = PathBuf::new();
    let mut root_dev = None;
    for part in parts {
        at.push(part);
        let meta = match std::fs::symlink_metadata(&at) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            meta => meta.map_err(|e| format!("inspect {}: {e}", at.display()))?,
        };
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refused mount target through symlink {}",
                at.display()
            ));
        }
        if !owned_and_closed(&meta, trusted) {
            return Err(format!(
                "refused mount target under {}: every directory must be owned by root and not group- or world-writable",
                at.display()
            ));
        }
        if at == root {
            local_fs(&at)?;
            root_dev = Some(meta.dev());
        } else if root_dev.is_some_and(|dev| dev != meta.dev()) {
            return Err(format!(
                "refused mount target {}: {} is a mount point between it and {}",
                target.display(),
                at.display(),
                root.display()
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn local_fs(path: &Path) -> Result<(), String> {
    const REMOTE: [i128; 10] = [
        0x6969,
        0x0BD0_0BD0,
        0x4750_4653,
        0x517B,
        0xFF53_4D42,
        0xFE53_4D42,
        0x6573_5546,
        0x00C3_6400,
        0x0102_1997,
        0x5346_414F,
    ];
    let fs = rustix::fs::statfs(path).map_err(|e| format!("inspect {}: {e}", path.display()))?;
    if REMOTE.contains(&i128::from(fs.f_type)) {
        return Err(remote_root(path));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn local_fs(path: &Path) -> Result<(), String> {
    const REMOTE: [&[u8]; 10] = [
        b"nfs",
        b"smbfs",
        b"afpfs",
        b"webdav",
        b"macfuse",
        b"osxfuse",
        b"cifs",
        b"lustre",
        b"glusterfs",
        b"gpfs",
    ];
    let fs = rustix::fs::statfs(path).map_err(|e| format!("inspect {}: {e}", path.display()))?;
    let name: Vec<u8> = fs
        .f_fstypename
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| u8::from_ne_bytes(c.to_ne_bytes()))
        .collect();
    if REMOTE.contains(&name.as_slice()) {
        return Err(remote_root(path));
    }
    Ok(())
}

fn remote_root(path: &Path) -> String {
    format!(
        "refused mount root {}: it is on a remote filesystem",
        path.display()
    )
}

fn split_target<'a>(
    root: &Path,
    target: &'a Path,
) -> Result<(&'a Path, &'a std::ffi::OsStr), String> {
    let rel = target
        .strip_prefix(root)
        .map_err(|_| format!("{} is outside {}", target.display(), root.display()))?;
    let name = rel
        .file_name()
        .ok_or_else(|| format!("refused mount target {}", target.display()))?;
    let parent = rel
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok((parent, name))
}

fn refused_target(target: &Path, e: rustix::io::Errno) -> String {
    format!("refused mount target {}: {e}", target.display())
}

#[cfg(target_os = "linux")]
fn open_parent(root: &Path, target: &Path) -> Result<rustix::fd::OwnedFd, String> {
    use rustix::fs::{Mode, OFlags, ResolveFlags};
    let (parent, _) = split_target(root, target)?;
    let dir = rustix::fs::open(
        root,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("open {}: {e}", root.display()))?;
    rustix::fs::openat2(
        &dir,
        parent,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV | ResolveFlags::BENEATH,
    )
    .map_err(|e| refused_target(target, e))
}

#[cfg(not(target_os = "linux"))]
fn open_parent(root: &Path, target: &Path) -> Result<rustix::fd::OwnedFd, String> {
    use rustix::fs::{Mode, OFlags};
    split_target(root, target)?;
    let parent = target
        .parent()
        .ok_or_else(|| format!("refused mount target {}", target.display()))?;
    rustix::fs::open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| refused_target(target, e))
}

fn verify_target(root: &Path, target: &Path) -> Result<(), String> {
    use rustix::fs::{Mode, OFlags};
    let parent = open_parent(root, target)?;
    let (_, name) = split_target(root, target)?;
    #[cfg(target_os = "linux")]
    let flags = OFlags::PATH;
    #[cfg(not(target_os = "linux"))]
    let flags = OFlags::RDONLY;
    rustix::fs::openat(
        &parent,
        name,
        flags | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(drop)
    .map_err(|e| refused_target(target, e))
}

#[cfg(target_os = "linux")]
fn verify_unmount_target(root: &Path, target: &Path) -> Result<(), String> {
    use rustix::fs::{AtFlags, FileType, StatxFlags};
    let parent = open_parent(root, target)?;
    let (_, name) = split_target(root, target)?;
    let stat = rustix::fs::statx(
        &parent,
        name,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_DONT_SYNC,
        StatxFlags::TYPE,
    )
    .map_err(|e| refused_target(target, e))?;
    if FileType::from_raw_mode(u32::from(stat.stx_mode)) == FileType::Symlink {
        return Err(format!(
            "refused mount target through symlink {}",
            target.display()
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn verify_unmount_target(root: &Path, target: &Path) -> Result<(), String> {
    let parent = open_parent(root, target)?;
    let (_, name) = split_target(root, target)?;
    match rustix::fs::readlinkat(&parent, name, Vec::new()) {
        Err(rustix::io::Errno::INVAL) => Ok(()),
        Ok(_) => Err(format!(
            "refused mount target through symlink {}",
            target.display()
        )),
        Err(e) => Err(refused_target(target, e)),
    }
}

fn group_id(pgid: u32) -> Option<rustix::process::Pid> {
    i32::try_from(pgid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
}

fn signal_group(pgid: u32, signal: rustix::process::Signal) {
    let Some(leader) = group_id(pgid) else {
        return;
    };
    if let Err(e) = rustix::process::kill_process_group(leader, signal) {
        tracing::debug!(pgid, error = %e, "signal mount process group");
    }
}

fn kill_group(pgid: u32) {
    signal_group(pgid, rustix::process::Signal::KILL);
}

fn wait_group_exit(pgid: u32, grace: Duration) {
    let deadline = Instant::now() + grace;
    let mut members = vec![pgid];
    members.extend(utils::procs::group_members(pgid).unwrap_or_default());
    for pid in members {
        let left = deadline.saturating_duration_since(Instant::now());
        if let Err(e) = utils::procs::wait_exit(pid, left) {
            tracing::debug!(pgid, pid, error = %e, "wait for killed mount process");
        }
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
impl MountRunner {
    pub(crate) fn rig(root: &Path) -> Self {
        let table = root.join("table");
        Self {
            platform: HostPlatform::current(),
            drivers: MountDrivers::reference(),
            bin_dir: Some(root.join("bin")),
            trusted_owner: rustix::process::getuid().as_raw(),
            mount_roots: vec![root.to_path_buf()],
            s3_owner: Ok(Some(ServiceOwner {
                uid: 1000,
                gid: 1000,
            })),
            timeout: Duration::from_secs(1),
            kill_grace: Duration::from_millis(200),
            ledger_path: root.join("run").join("mount-attempts.json"),
            boot_id: "rig-boot".to_owned(),
            members: crate::mount_guard::group_of,
            mounted_at: Arc::new(move |target, _| {
                Ok(listed_table(&table)?
                    .into_iter()
                    .find(|e| crate::mount_guard::same_path(&e.mountpoint, target))
                    .map(|e| e.fstype))
            }),
            daemon_health: |_, _| MountHealth::Ok,
            start_time_of: crate::mount_guard::start_time_of,
            secret_root: root.join("secrets"),
        }
    }
}

#[cfg(test)]
pub(crate) fn rig_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("mount-rigs");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).unwrap();
    tempfile::Builder::new()
        .prefix("rig")
        .tempdir_in(base)
        .unwrap()
}

#[cfg(test)]
fn listed_table(path: &Path) -> std::io::Result<Vec<plugin_toolkit::storage::MountEntry>> {
    let listed = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        listed => listed?,
    };
    Ok(listed
        .lines()
        .map(|mountpoint| plugin_toolkit::storage::MountEntry {
            source: "rig".to_owned(),
            mountpoint: mountpoint.to_owned(),
            fstype: "fuse.rclone".to_owned(),
            options: Vec::new(),
        })
        .collect())
}

async fn release(child: &mut tokio::process::Child) -> std::io::Result<()> {
    let mut gate = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("the hold pipe is gone"))?;
    gate.write_all(b"\n").await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::storage::MountProgram;
    use std::os::unix::fs::PermissionsExt;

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
            let dir = rig_dir();
            let mount_script = mount_script.replace("@DIR@", &dir.path().display().to_string());
            let bin = dir.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let calls = dir.path().join("calls");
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
                members,
                ..MountRunner::rig(dir.path())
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

        fn s3(&self) -> MountReq {
            MountReq {
                source: "garage:media".to_owned(),
                fstype: "s3".to_owned(),
                secret_file: Some(SecretFile {
                    path: plugin_toolkit::storage::secret_file_path("/mnt/data"),
                    contents: "[garage]\ntype = s3\n".to_owned(),
                }),
                ..self.req()
            }
        }

        fn list_table(&self, contents: &str) {
            std::fs::write(self.dir.path().join("table"), contents).unwrap();
        }
    }

    const RIG_BOOT: &str = "rig-boot";

    const RIG_DAEMON: &str = "for a; do t=$a; done; t=$(readlink -f \"$t\"); echo \"$t\" > '@DIR@/table'; '@DIR@/named/rclone' 30";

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
        Leader::on_host(pgid, RIG_BOOT, &["mount.cifs".to_owned()]).unwrap()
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

    fn sleeper() -> tokio::process::Child {
        Command::from(utils::command::new("sleep"))
            .arg("30")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    fn daemons(rig: &Rig) -> Vec<Attempt> {
        AttemptLedger::load(&rig.runner.ledger_path).attempts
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
        let mut sleeper = sleeper();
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
        assert!(daemons(&rig).is_empty());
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
        let below = MountReq {
            target: format!("{}/below", rig.target()),
            ..rig.req()
        };
        let under = rig.runner.mount(&below).await.unwrap_err().to_string();
        assert!(under.starts_with("wedged:"), "{under}");
        let release = rig
            .runner
            .umount(&rig.target())
            .await
            .unwrap_err()
            .to_string();
        assert!(!release.starts_with("wedged:"), "{release}");
        assert!(rig.runner.lock().is_ok(), "the host lock is released");
        assert_eq!(rig.calls(), 1);
        assert!(
            !Path::new(&rig.target()).exists(),
            "a wedged mountpoint must not be recreated"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_unmount_falls_back_to_a_lazy_detach() {
        let rig = Rig::new(
            "case \" $* \" in *' -i '*|*'unmount force'*) exit 0;; esac; echo boom >&2; exit 1",
            crate::mount_guard::group_of,
        );
        std::fs::create_dir(rig.target()).unwrap();
        rig.list_table(&rig.target());
        rig.runner.umount(&rig.target()).await.unwrap();
        assert_eq!(rig.calls(), 2);
        let failing = Rig::new("echo boom >&2; exit 1", crate::mount_guard::group_of);
        std::fs::create_dir(failing.target()).unwrap();
        failing.list_table(&failing.target());
        let err = failing.runner.umount(&failing.target()).await.unwrap_err();
        assert!(err.to_string().contains("lazy detach also failed"), "{err}");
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
        assert!(daemons(&rig).is_empty());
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
    async fn a_mismatched_entry_is_never_killed_and_another_boot_is_dropped() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let mut stuck = stuck_mount_helper(&rig);
        helper_is_named(&stuck).await;
        let pgid = stuck.id().unwrap();
        let ours = rig_leader(pgid);
        let stranger = Leader {
            start_time: ours.start_time.map(|t| t + 1),
            ..ours.clone()
        };
        record_past_deadline(&rig, stranger);
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(err.starts_with("wedged:"), "{err}");
        assert!(
            stuck.try_wait().unwrap().is_none(),
            "a stranger is never killed"
        );
        assert_eq!(rig.calls(), 0);
        record_past_deadline(
            &rig,
            Leader {
                boot_id: "an-earlier-boot".to_owned(),
                ..ours
            },
        );
        rig.runner.mount(&rig.req()).await.unwrap();
        assert!(
            stuck.try_wait().unwrap().is_none(),
            "an entry from another boot is dropped, never killed"
        );
        stuck.kill().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_wedged_group_that_is_not_a_mount_helper_is_never_killed() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let mut sleeper = sleeper();
        record_past_deadline(&rig, rig_leader(sleeper.id().unwrap()));
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(err.starts_with("wedged:"), "{err}");
        assert!(sleeper.try_wait().unwrap().is_none());
        sleeper.kill().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_ledger_that_cannot_be_written_kills_and_reaps_the_child_before_it_runs_untracked() {
        let rig = Rig::new(
            "echo $$ > '@DIR@/child'; sleep 30 & echo $! > '@DIR@/grandchild'; wait",
            crate::mount_guard::group_of,
        );
        std::fs::create_dir_all(rig.runner.ledger_path.join("blocker")).unwrap();
        std::fs::create_dir(rig.target()).unwrap();
        let started = Instant::now();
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
        if let Ok(pid) = std::fs::read_to_string(rig.dir.path().join("child"))
            && let Ok(pid) = pid.trim().parse::<u32>()
        {
            assert!(
                utils::procs::get(pid).unwrap().is_none(),
                "no zombie is left"
            );
        }
        if let Ok(pid) = std::fs::read_to_string(rig.dir.path().join("grandchild"))
            && let Ok(pid) = pid.trim().parse::<u32>()
        {
            assert!(utils::procs::wait_exit(pid, Duration::from_secs(2)).unwrap());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unreadable_start_time_kills_the_child_and_fails() {
        let mut rig = Rig::new("sleep 30", crate::mount_guard::group_of);
        rig.runner.start_time_of = |_| None;
        let started = Instant::now();
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(err.contains("could not read the start time"), "{err}");
        assert!(started.elapsed() < rig.runner.timeout);
        assert!(daemons(&rig).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_ledger_update_after_the_wait_keeps_the_real_outcome() {
        let rig = Rig::new(
            "rm -f '@DIR@/run/mount-attempts.json'; mkdir -p '@DIR@/run/mount-attempts.json/blocker'; exit 0",
            crate::mount_guard::group_of,
        );
        std::fs::create_dir(rig.target()).unwrap();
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
        rig.runner
            .ensure_mountpoint(&rig.target(), true)
            .await
            .unwrap();
        assert!(!Path::new(&rig.target()).exists());
        rig.runner
            .ensure_mountpoint(&rig.target(), false)
            .await
            .unwrap();
        assert!(Path::new(&rig.target()).is_dir());
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn targets_outside_the_roots_or_through_symlinks_are_refused() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let root = rig.dir.path().display().to_string();
        for (target, why) in [
            ("/etc".to_owned(), "outside the mount roots"),
            (root.clone(), "outside the mount roots"),
            (format!("{root}/a/../../etc"), "non-canonical"),
            (format!("{root}/a/"), "non-canonical"),
            ("relative/mnt".to_owned(), "non-canonical"),
        ] {
            let req = MountReq {
                target: target.clone(),
                ..rig.req()
            };
            let err = rig.runner.mount(&req).await.unwrap_err().to_string();
            assert!(err.contains(why), "{target}: {err}");
            let err = rig.runner.umount(&target).await.unwrap_err().to_string();
            assert!(err.contains(why), "{target}: {err}");
        }
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), rig.dir.path().join("link")).unwrap();
        for target in [format!("{root}/link"), format!("{root}/link/mnt")] {
            let req = MountReq {
                target: target.clone(),
                ..rig.req()
            };
            let err = rig.runner.mount(&req).await.unwrap_err().to_string();
            assert!(err.contains("through symlink"), "{target}: {err}");
        }
        let err = rig
            .runner
            .umount(&format!("{root}/link/mnt"))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("through symlink"), "{err}");
        assert!(!elsewhere.path().join("mnt").exists());
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_untrusted_helper_binary_is_refused() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let chmod_all = |mode| {
            for bin in std::fs::read_dir(rig.dir.path().join("bin")).unwrap() {
                std::fs::set_permissions(
                    bin.unwrap().path(),
                    std::fs::Permissions::from_mode(mode),
                )
                .unwrap();
            }
        };
        chmod_all(0o777);
        let err = rig.runner.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(err.contains("not group- or world-writable"), "{err}");
        chmod_all(0o755);
        let mut stranger = 0;
        for bin in std::fs::read_dir(rig.dir.path().join("bin")).unwrap() {
            stranger = foreign_owner(&bin.unwrap().path());
        }
        let strict = MountRunner {
            trusted_owner: stranger,
            ..MountRunner::rig(rig.dir.path())
        };
        assert!(strict.mount(&rig.req()).await.is_err());
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn helpers_run_with_a_cleared_environment_and_a_fixed_path() {
        let rig = Rig::new("env > '@DIR@/env'", crate::mount_guard::group_of);
        rig.runner.mount(&rig.req()).await.unwrap();
        let env = std::fs::read_to_string(rig.dir.path().join("env")).unwrap();
        assert!(
            env.lines().any(|l| l == format!("PATH={HELPER_PATH}")),
            "{env}"
        );
        assert!(!env.lines().any(|l| l.starts_with("HOME=")), "{env}");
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
        };
        let err = rig.runner.mount(&req).await.unwrap_err().to_string();
        assert!(err.contains("sealed credential file"), "{err}");
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unregistered_protocol_fails_closed() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let req = MountReq {
            fstype: "ceph".to_owned(),
            ..rig.req()
        };
        let err = rig.runner.mount(&req).await.unwrap_err().to_string();
        assert!(
            err.contains("no mount driver is registered for ceph"),
            "{err}"
        );
        let empty = MountRunner {
            drivers: MountDrivers::default(),
            ..MountRunner::rig(rig.dir.path())
        };
        let err = empty.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(
            err.contains("no mount driver is registered for cifs"),
            "{err}"
        );
        assert_eq!(rig.calls(), 0);
    }

    #[test]
    fn a_daemon_built_plan_on_the_wire_is_refused() {
        let hostile = serde_json::json!({
            "source": "garage:media",
            "target": "/mnt/data",
            "fstype": "s3",
            "options": "",
            "plan": {"Ok": {
                "mount": {"Daemon": {
                    "program": "LinuxRclone",
                    "argv": ["copyto", "/etc/passwd", "/mnt/data"],
                }},
                "post_mount": null,
                "helpers": ["rclone"],
            }},
        });
        let err = serde_json::from_value::<MountReq>(hostile).unwrap_err();
        assert!(err.to_string().contains("unknown field `plan`"), "{err}");
        let req: MountReq = serde_json::from_value(serde_json::json!({
            "source": "garage:media",
            "target": "/mnt/data",
            "fstype": "s3",
            "options": "",
            "secret_file": {
                "path": plugin_toolkit::storage::secret_file_path("/mnt/data"),
                "contents": "[garage]\ntype = s3\n",
            },
        }))
        .unwrap();
        let config = req.secret_file.as_ref().map(|sf| sf.contents.as_str());
        let plan = MountPlan::resolve(
            &req.spec(),
            HostPlatform::Linux,
            &MountDrivers::reference(),
            &RootGrants {
                credential: config,
                service_owner: Some(ServiceOwner { uid: 1, gid: 1 }),
            },
        )
        .unwrap();
        assert_eq!(plan.mount.call().argv[0], "mount");
        assert!(!plan.mount.call().argv.iter().any(|a| a == "copyto"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn root_refuses_an_rclone_source_or_config_that_could_serve_the_host() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        for (source, config) in [
            ("/", "[garage]\ntype = s3\n"),
            (":local:/", "[garage]\ntype = s3\n"),
            (":s3,env_auth=true:", "[garage]\ntype = s3\n"),
            ("garage:media", "[garage]\ntype = local\n"),
            ("garage:media", "[other]\ntype = s3\n"),
        ] {
            let mut req = rig.s3();
            req.source = source.to_owned();
            if let Some(sf) = req.secret_file.as_mut() {
                config.clone_into(&mut sf.contents);
            }
            let err = rig.runner.mount(&req).await.unwrap_err().to_string();
            assert!(err.contains("refused rclone"), "{source}: {err}");
        }
        let unsealed = MountReq {
            secret_file: None,
            ..rig.s3()
        };
        let err = rig.runner.mount(&unsealed).await.unwrap_err().to_string();
        assert!(err.contains("without a sealed rclone config"), "{err}");
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn root_resolves_the_plan_and_refuses_a_hostile_request() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        for (fstype, options) in [
            ("s3", "daemon"),
            ("s3", "config=/etc/passwd"),
            ("cifs", "suid"),
        ] {
            let req = MountReq {
                source: "garage:media".to_owned(),
                fstype: fstype.to_owned(),
                options: options.to_owned(),
                ..rig.req()
            };
            let err = rig.runner.mount(&req).await.unwrap_err().to_string();
            assert!(err.contains("refusing to mount"), "{options}: {err}");
        }
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_mount_daemon_is_supervised_and_restarted_when_its_mount_is_gone() {
        let rig = Rig::new(RIG_DAEMON, crate::mount_guard::group_of);
        sleep_named(&rig, "rclone");
        rig.runner.mount(&rig.s3()).await.unwrap();
        let first = daemons(&rig);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].op, AttemptOp::Daemon);
        let first_pid = first[0].leader.pgid;
        assert!(!utils::procs::wait_exit(first_pid, Duration::from_millis(50)).unwrap());
        rig.list_table("");
        rig.runner.mount(&rig.s3()).await.unwrap();
        assert!(utils::procs::wait_exit(first_pid, Duration::from_secs(2)).unwrap());
        let second = daemons(&rig);
        assert_eq!(second.len(), 1);
        rig.list_table("");
        let backing_off = rig.runner.mount(&rig.s3()).await.unwrap_err();
        assert!(
            matches!(backing_off, MountError::Busy(_)),
            "{backing_off:?}"
        );
        assert!(backing_off.to_string().contains("backing off"));
        assert!(
            !utils::procs::wait_exit(second[0].leader.pgid, Duration::from_millis(50)).unwrap()
        );
        kill_group(second[0].leader.pgid);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_healthy_daemon_is_left_alone_and_an_unhealthy_one_restarts() {
        let mut rig = Rig::new(RIG_DAEMON, crate::mount_guard::group_of);
        sleep_named(&rig, "rclone");
        rig.runner.mount(&rig.s3()).await.unwrap();
        let first = daemons(&rig)[0].leader.pgid;
        rig.runner.mount(&rig.s3()).await.unwrap();
        assert_eq!(rig.calls(), 1, "a healthy daemon is not respawned");
        assert!(!utils::procs::wait_exit(first, Duration::from_millis(50)).unwrap());
        rig.runner.daemon_health = |_, _| MountHealth::Stale;
        std::fs::write(
            rig.dir.path().join("bin").join("umount"),
            format!(
                "#!/bin/sh\n: > '{}'\n",
                rig.dir.path().join("table").display()
            ),
        )
        .unwrap();
        rig.runner.mount(&rig.s3()).await.unwrap();
        assert!(utils::procs::wait_exit(first, Duration::from_secs(2)).unwrap());
        assert_eq!(rig.calls(), 2);
        kill_group(daemons(&rig)[0].leader.pgid);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unmount_stops_the_supervised_daemon() {
        let rig = Rig::new(RIG_DAEMON, crate::mount_guard::group_of);
        sleep_named(&rig, "rclone");
        rig.runner.mount(&rig.s3()).await.unwrap();
        let daemon = daemons(&rig)[0].leader.pgid;
        std::fs::write(
            rig.dir.path().join("bin").join("umount"),
            "#!/bin/sh\nexit 0\n",
        )
        .unwrap();
        rig.runner.umount(&rig.target()).await.unwrap();
        assert!(utils::procs::wait_exit(daemon, Duration::from_secs(2)).unwrap());
        assert!(daemons(&rig).is_empty());
    }

    #[test]
    fn reaping_waits_only_on_recorded_groups() {
        let dir = rig_dir();
        let runner = MountRunner::rig(dir.path());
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
        ledger.record(
            "/mnt/a",
            AttemptOp::Mount,
            Leader {
                pgid: recorded.id(),
                start_time: None,
                boot_id: RIG_BOOT.to_owned(),
                helpers: Vec::new(),
            },
            0,
        );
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_or_world_writable_directory_on_the_path_is_refused() {
        let rig = Rig::new("exit 0", crate::mount_guard::group_of);
        let open = rig.dir.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        let req = MountReq {
            target: open.join("mnt").display().to_string(),
            ..rig.req()
        };
        let err = rig.runner.mount(&req).await.unwrap_err().to_string();
        assert!(
            err.contains("owned by root and not group- or world-writable"),
            "{err}"
        );
        assert!(!open.join("mnt").exists());
        assert_eq!(rig.calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_helper_reached_through_a_symlink_runs_by_its_canonical_path() {
        let rig = Rig::new("echo \"$0\" > '@DIR@/argv0'", crate::mount_guard::group_of);
        let bin = rig.dir.path().join("bin");
        let real = rig.dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        for entry in std::fs::read_dir(&bin).unwrap() {
            let path = entry.unwrap().path();
            let moved = real.join(path.file_name().unwrap());
            std::fs::rename(&path, &moved).unwrap();
            std::os::unix::fs::symlink(&moved, &path).unwrap();
        }
        rig.runner.mount(&rig.req()).await.unwrap();
        let argv0 = std::fs::read_to_string(rig.dir.path().join("argv0")).unwrap();
        assert!(
            argv0
                .trim()
                .starts_with(&std::fs::canonicalize(&real).unwrap().display().to_string()),
            "{argv0}"
        );
        let shared = rig.dir.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
        for entry in std::fs::read_dir(&real).unwrap() {
            let path = entry.unwrap().path();
            std::fs::rename(&path, shared.join(path.file_name().unwrap())).unwrap();
        }
        let loose = MountRunner {
            bin_dir: Some(shared),
            ..MountRunner::rig(rig.dir.path())
        };
        let err = loose.mount(&rig.req()).await.unwrap_err().to_string();
        assert!(err.contains("not group- or world-writable"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn helpers_get_the_real_target_after_it_is_verified() {
        let rig = Rig::new(
            "for a; do t=$a; done; echo \"$t\" >> '@DIR@/targets'",
            crate::mount_guard::group_of,
        );
        rig.runner.mount(&rig.req()).await.unwrap();
        rig.list_table(&rig.target());
        rig.runner.umount(&rig.target()).await.unwrap();
        let targets = std::fs::read_to_string(rig.dir.path().join("targets")).unwrap();
        assert!(targets.lines().count() >= 2, "{targets}");
        assert!(targets.lines().all(|t| t == rig.target()), "{targets}");
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::remove_dir(rig.target()).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), rig.target()).unwrap();
        let err = verify_target(rig.dir.path(), Path::new(&rig.target())).unwrap_err();
        assert!(err.starts_with("refused mount target"), "{err}");
    }

    #[test]
    fn unmount_checks_the_target_name_without_opening_it() {
        let dir = rig_dir();
        let target = dir.path().join("not-a-dir");
        std::fs::write(&target, "").unwrap();
        assert!(verify_target(dir.path(), &target).is_err());
        assert_eq!(verify_unmount_target(dir.path(), &target), Ok(()));
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        assert!(verify_unmount_target(dir.path(), &link).is_err());
        assert!(verify_unmount_target(dir.path(), &dir.path().join("absent")).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_malformed_s3_owner_refuses_only_s3() {
        let mut rig = Rig::new("exit 0", crate::mount_guard::group_of);
        rig.runner.s3_owner = Err("refused service owner \"x\"".to_owned());
        let err = rig.runner.mount(&rig.s3()).await.unwrap_err().to_string();
        assert!(err.contains("refused service owner"), "{err}");
        rig.runner.mount(&rig.req()).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn real_util_linux_unmounts_a_bind_mount_under_the_root() {
        if !cfg!(target_os = "linux") || !utils::privileged::is_root() {
            eprintln!("skipped: needs root on Linux");
            return;
        }
        let dir = rig_dir();
        let (source, target) = (dir.path().join("source"), dir.path().join("target"));
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let bound = utils::command::new("/usr/bin/mount")
            .arg("--bind")
            .arg(&source)
            .arg(&target)
            .output()
            .unwrap();
        if !bound.status.success() {
            eprintln!(
                "skipped: this runner cannot bind-mount: {}",
                String::from_utf8_lossy(&bound.stderr)
            );
            return;
        }
        let target = target.display().to_string();
        let runner = MountRunner {
            bin_dir: None,
            mounted_at: Arc::new(plugin_toolkit::storage::mounted_fstype),
            ..MountRunner::rig(dir.path())
        };
        assert!(runner.is_mounted(&target));
        runner.umount(&target).await.unwrap();
        assert!(!runner.is_mounted(&target));
    }

    #[test]
    fn a_mount_point_between_the_root_and_the_target_is_refused() {
        let err =
            trusted_dirs(Path::new("/"), Path::new("/dev/orca-absent/x"), true, 0).unwrap_err();
        assert!(err.contains("mount point between"), "{err}");
        assert!(trusted_dirs(Path::new("/"), Path::new("/dev"), false, 0).is_ok());
    }

    #[test]
    fn the_mount_root_must_be_a_root_owned_closed_directory() {
        let dir = rig_dir();
        let me = rustix::process::getuid().as_raw();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(check_mount_root(&root, me).is_ok());
        let stranger = foreign_owner(&root);
        assert!(check_mount_root(&root, stranger).is_err());
        reclaim(&root);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(check_mount_root(&root, me).is_err());
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        assert!(check_mount_root(&link, me).is_err());
    }

    #[test]
    fn the_s3_owner_comes_from_a_root_owned_file_only() {
        let dir = rig_dir();
        let file = dir.path().join("s3-owner");
        let me = rustix::process::getuid().as_raw();
        assert_eq!(load_s3_owner(&file, me), Ok(None));
        std::fs::write(&file, "1000:1001\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            load_s3_owner(&file, me),
            Ok(Some(ServiceOwner {
                uid: 1000,
                gid: 1001
            }))
        );
        std::fs::write(&file, "0:0\n").unwrap();
        assert!(load_s3_owner(&file, me).is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(load_s3_owner(&file, me).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_s3_mount_without_a_service_owner_is_refused() {
        let mut rig = Rig::new("exit 0", crate::mount_guard::group_of);
        rig.runner.s3_owner = Ok(None);
        let err = rig.runner.mount(&rig.s3()).await.unwrap_err().to_string();
        assert!(
            err.contains(plugin_toolkit::storage::S3_OWNER_MISSING),
            "{err}"
        );
        assert_eq!(rig.calls(), 0);
    }

    #[test]
    fn mount_roots_come_from_a_root_owned_file_only() {
        let dir = rig_dir();
        let file = dir.path().join("mount-roots");
        let me = rustix::process::getuid().as_raw();
        assert_eq!(
            load_mount_roots(&file, me).unwrap(),
            [PathBuf::from(DEFAULT_MOUNT_ROOT)]
        );
        std::fs::write(&file, "/srv/media\n\n/data/mounts\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            load_mount_roots(&file, me).unwrap(),
            [DEFAULT_MOUNT_ROOT, "/srv/media", "/data/mounts"].map(PathBuf::from)
        );
        let stranger = foreign_owner(&file);
        assert!(load_mount_roots(&file, stranger).is_err());
        reclaim(&file);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(load_mount_roots(&file, me).is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let link = dir.path().join("linked-roots");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(load_mount_roots(&link, me).is_err());
        let loose = dir.path().join("loose");
        std::fs::create_dir(&loose).unwrap();
        std::fs::copy(&file, loose.join("mount-roots")).unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(load_mount_roots(&loose.join("mount-roots"), me).is_err());
        for bad in ["/", "relative", "/a/../b", "/a/"] {
            assert!(parse_mount_roots(bad).is_err(), "{bad}");
        }
        let roots = [PathBuf::from("/mnt/orca")];
        assert!(root_for("/mnt/orca/data", &roots).is_ok());
        for outside in ["/mnt/data", "/mnt/orca", "/mnt/orcax/d"] {
            assert!(root_for(outside, &roots).is_err(), "{outside}");
        }
    }

    fn foreign_owner(path: &Path) -> u32 {
        let me = rustix::process::geteuid();
        if !me.is_root() {
            return me.as_raw() + 1;
        }
        let nobody = (
            Some(rustix::fs::Uid::from_raw(65534)),
            Some(rustix::fs::Gid::from_raw(65534)),
        );
        rustix::fs::chown(path, nobody.0, nobody.1).unwrap();
        0
    }

    fn reclaim(path: &Path) {
        let me = rustix::process::geteuid();
        if me.is_root() {
            rustix::fs::chown(path, Some(me), None).unwrap();
        }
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

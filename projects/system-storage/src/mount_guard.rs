use contract::{ManualSteps, Remedy};
pub use plugin_toolkit::storage::HostPlatform;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use utils::procs::Process;

pub const MAX_STUCK_ATTEMPTS: usize = 3;

#[cfg(target_os = "macos")]
const RUN_DIR: &str = "/var/run/orca";
#[cfg(not(target_os = "macos"))]
const RUN_DIR: &str = "/run/orca";

#[must_use]
pub fn host_ledger_path() -> PathBuf {
    Path::new(RUN_DIR).join("mount-attempts.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOp {
    Mount,
    Unmount,
    Daemon,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leader {
    pub pgid: u32,
    pub start_time: Option<u64>,
    pub boot_id: String,
    pub helpers: Vec<String>,
}

impl Leader {
    #[must_use]
    pub fn on_host(pgid: u32, boot_id: &str, helpers: &[String]) -> Option<Self> {
        let start_time = start_time_of(pgid)?;
        Some(Self {
            pgid,
            start_time: Some(start_time),
            boot_id: boot_id.to_owned(),
            helpers: helpers.to_vec(),
        })
    }

    #[must_use]
    pub fn owns(&self, boot_id: &str, members: &[Process]) -> bool {
        self.boot_id == boot_id
            && members
                .iter()
                .filter(|p| p.pid == self.pgid)
                .all(|leader| leader.start_time == self.start_time)
    }
}

#[must_use]
pub fn start_time_of(pid: u32) -> Option<u64> {
    utils::procs::get(pid).ok().flatten()?.start_time
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub id: uuid::Uuid,
    pub target: String,
    pub op: AttemptOp,
    pub leader: Leader,
    pub deadline: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonRestart {
    pub at: u64,
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptLedger {
    pub attempts: Vec<Attempt>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub restarts: BTreeMap<String, DaemonRestart>,
    #[serde(skip)]
    pub corrupt: Option<PathBuf>,
}

fn corrupt_path(path: &Path) -> PathBuf {
    path.with_extension("json.corrupt")
}

impl AttemptLedger {
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let aside = corrupt_path(path);
        let mut ledger = std::fs::read(path).map_or_else(
            |_| Self::default(),
            |raw| {
                serde_json::from_slice(&raw).unwrap_or_else(|e| Self::set_aside(path, &aside, &e))
            },
        );
        if aside.exists() {
            ledger.corrupt = Some(aside);
        }
        ledger
    }

    fn set_aside(path: &Path, aside: &Path, why: &serde_json::Error) -> Self {
        tracing::warn!(
            ledger = %path.display(),
            error = %why,
            "mount attempt ledger is unreadable; moving it aside and pausing mount convergence"
        );
        if let Err(e) = std::fs::rename(path, aside) {
            tracing::warn!(error = %e, "could not move the unreadable mount attempt ledger aside");
        }
        Self {
            corrupt: Some(aside.to_path_buf()),
            ..Self::default()
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let staged = path.with_extension("json.tmp");
        std::fs::write(
            &staged,
            serde_json::to_vec(self).map_err(std::io::Error::other)?,
        )?;
        world_readable(&staged)?;
        std::fs::rename(staged, path)
    }

    pub fn record(
        &mut self,
        target: &str,
        op: AttemptOp,
        leader: Leader,
        deadline: u64,
    ) -> uuid::Uuid {
        let id = uuid::Uuid::now_v7();
        self.attempts.push(Attempt {
            id,
            target: norm_path(target),
            op,
            leader,
            deadline,
        });
        id
    }

    pub fn forget(&mut self, id: uuid::Uuid) {
        self.attempts.retain(|a| a.id != id);
    }

    fn live_restart(&self, target: &str, now: u64) -> Option<DaemonRestart> {
        self.restarts
            .get(&norm_path(target))
            .copied()
            .filter(|r| now.saturating_sub(r.at) < DAEMON_RESTART_RESET_SECS)
    }

    #[must_use]
    pub fn restart_backoff(&self, target: &str, now: u64) -> Option<u64> {
        let last = self.live_restart(target, now)?;
        let delay = DAEMON_RESTART_BACKOFF_SECS
            .saturating_mul(1 << last.count.saturating_sub(1).min(5))
            .min(DAEMON_RESTART_MAX_BACKOFF_SECS);
        let ready = last.at.saturating_add(delay);
        (now < ready).then(|| ready - now)
    }

    pub fn note_restart(&mut self, target: &str, now: u64) {
        let count = self.live_restart(target, now).map_or(0, |r| r.count);
        self.restarts.insert(
            norm_path(target),
            DaemonRestart {
                at: now,
                count: count.saturating_add(1),
            },
        );
    }
}

pub const DAEMON_RESTART_BACKOFF_SECS: u64 = 30;
pub const DAEMON_RESTART_MAX_BACKOFF_SECS: u64 = 900;
pub const DAEMON_RESTART_RESET_SECS: u64 = 3600;

#[cfg(unix)]
fn world_readable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))
}

#[cfg(not(unix))]
const fn world_readable(_: &Path) -> std::io::Result<()> {
    Ok(())
}

#[must_use]
pub fn norm_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    if path.starts_with('/') {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

#[must_use]
pub fn same_path(a: &str, b: &str) -> bool {
    norm_path(a) == norm_path(b)
}

#[must_use]
pub fn is_mount_helper_group(members: &[Process], helpers: &[String]) -> bool {
    members
        .iter()
        .any(|p| !p.has_exited() && helpers.contains(&p.name))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StuckChild {
    pub pid: u32,
    pub state: Option<char>,
}

impl fmt::Display for StuckChild {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pid {} (state {})", self.pid, self.state.unwrap_or('?'))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptStatus {
    Exited,
    Running,
    Stuck(Vec<StuckChild>),
}

#[must_use]
pub fn attempt_status(attempt: &Attempt, now: u64, members: &[Process]) -> AttemptStatus {
    let alive: Vec<StuckChild> = members
        .iter()
        .filter(|p| !p.has_exited())
        .map(|p| StuckChild {
            pid: p.pid,
            state: p.state,
        })
        .collect();
    if alive.is_empty() {
        AttemptStatus::Exited
    } else if now < attempt.deadline {
        AttemptStatus::Running
    } else {
        AttemptStatus::Stuck(alive)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuardView {
    pub running: BTreeMap<String, Vec<u32>>,
    pub wedged: BTreeMap<String, Vec<StuckChild>>,
    pub supervised: BTreeMap<String, Vec<u32>>,
    pub corrupt: Option<PathBuf>,
    pub unidentified_boot: Option<String>,
    pub strangers: BTreeMap<String, Vec<u32>>,
    pub lingering_ops: BTreeMap<String, Vec<AttemptOp>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptRefusal {
    Corrupt(PathBuf),
    UnidentifiedBoot(String),
    Paused { stuck: usize },
    Wedged(Vec<StuckChild>),
    InFlight(Vec<u32>),
}

impl fmt::Display for AttemptRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Corrupt(aside) => write!(
                f,
                "mount convergence paused: the mount attempt ledger was unreadable and is kept at {} until inspected",
                aside.display()
            ),
            Self::UnidentifiedBoot(why) => write!(
                f,
                "mount convergence paused: this boot cannot be identified ({why}), so orca cannot tell its own mount processes from others"
            ),
            Self::Paused { stuck } => write!(
                f,
                "mount convergence paused: {stuck} of our mount attempts are stuck (ceiling {MAX_STUCK_ATTEMPTS})"
            ),
            Self::Wedged(stuck) => write!(f, "wedged: {}", join(stuck)),
            Self::InFlight(groups) => {
                write!(
                    f,
                    "a previous attempt is still running (process groups {groups:?})"
                )
            }
        }
    }
}

fn join(stuck: &[StuckChild]) -> String {
    stuck
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

impl GuardView {
    #[must_use]
    pub fn stuck_attempts(&self) -> usize {
        self.wedged.len()
    }

    #[must_use]
    pub fn paused(&self) -> bool {
        self.corrupt.is_some()
            || self.unidentified_boot.is_some()
            || self.stuck_attempts() >= MAX_STUCK_ATTEMPTS
    }

    #[must_use]
    pub fn is_wedged(&self, target: &str) -> bool {
        self.wedged.contains_key(&norm_path(target))
    }

    pub fn admits(&self, target: &str) -> Result<(), AttemptRefusal> {
        self.admits_op(target, AttemptOp::Mount)
    }

    pub fn admits_op(&self, target: &str, op: AttemptOp) -> Result<(), AttemptRefusal> {
        if let Some(aside) = &self.corrupt {
            return Err(AttemptRefusal::Corrupt(aside.clone()));
        }
        if let Some(why) = &self.unidentified_boot {
            return Err(AttemptRefusal::UnidentifiedBoot(why.clone()));
        }
        if self.paused() {
            return Err(AttemptRefusal::Paused {
                stuck: self.stuck_attempts(),
            });
        }
        let target = norm_path(target);
        let is_remedy = |held: &str| {
            op == AttemptOp::Unmount
                && held == target
                && self
                    .lingering_ops
                    .get(held)
                    .is_some_and(|ops| ops.iter().all(|o| *o != AttemptOp::Unmount))
        };
        let blocks = |held: &str| covers(held, &target) && !is_remedy(held);
        if let Some(stuck) = self.wedged.iter().find_map(|(h, s)| blocks(h).then_some(s)) {
            return Err(AttemptRefusal::Wedged(stuck.clone()));
        }
        self.running
            .iter()
            .find_map(|(h, g)| blocks(h).then_some(g))
            .map_or(Ok(()), |groups| {
                Err(AttemptRefusal::InFlight(groups.clone()))
            })
    }

    fn note_lingering(&mut self, target: &str, op: AttemptOp) {
        self.lingering_ops
            .entry(target.to_owned())
            .or_default()
            .push(op);
    }
}

fn covers(held: &str, target: &str) -> bool {
    target
        .strip_prefix(held)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub fn observe(
    ledger: &mut AttemptLedger,
    now: u64,
    boot_id: &str,
    mut members: impl FnMut(&Attempt) -> Vec<Process>,
) -> GuardView {
    let mut view = GuardView {
        corrupt: ledger.corrupt.clone(),
        ..GuardView::default()
    };
    ledger.attempts.retain(|a| {
        if a.leader.boot_id != boot_id {
            return false;
        }
        let group = members(a);
        let ours = a.leader.owns(boot_id, &group);
        let group: Vec<Process> = if ours {
            group
        } else {
            group
                .into_iter()
                .filter(|p| p.start_time.is_some() && p.start_time <= a.leader.start_time)
                .collect()
        };
        if !ours && group.iter().any(|p| !p.has_exited()) {
            view.strangers
                .entry(a.target.clone())
                .or_default()
                .push(a.leader.pgid);
        }
        let blocked: Vec<StuckChild> = group
            .iter()
            .filter(|p| p.is_uninterruptible())
            .map(|p| StuckChild {
                pid: p.pid,
                state: p.state,
            })
            .collect();
        match attempt_status(a, now, &group) {
            AttemptStatus::Exited => false,
            _ if ours && a.op == AttemptOp::Daemon && !blocked.is_empty() => {
                view.note_lingering(&a.target, a.op);
                view.wedged
                    .entry(a.target.clone())
                    .or_default()
                    .extend(blocked);
                true
            }
            _ if ours && a.op == AttemptOp::Daemon => {
                view.supervised
                    .entry(a.target.clone())
                    .or_default()
                    .push(a.leader.pgid);
                true
            }
            AttemptStatus::Running => {
                view.note_lingering(&a.target, a.op);
                view.running
                    .entry(a.target.clone())
                    .or_default()
                    .push(a.leader.pgid);
                true
            }
            AttemptStatus::Stuck(stuck) => {
                view.note_lingering(&a.target, a.op);
                view.wedged
                    .entry(a.target.clone())
                    .or_default()
                    .extend(stuck);
                true
            }
        }
    });
    view
}

#[must_use]
pub fn group_of(attempt: &Attempt) -> Vec<Process> {
    utils::procs::group(attempt.leader.pgid).unwrap_or_default()
}

#[must_use]
pub fn host_view(ledger_path: &Path, now: u64) -> GuardView {
    match utils::procs::boot_id() {
        Ok(boot_id) => view_and_prune(ledger_path, now, &boot_id, group_of),
        Err(e) => GuardView {
            unidentified_boot: Some(e.to_string()),
            ..GuardView::default()
        },
    }
}

pub fn view_and_prune(
    ledger_path: &Path,
    now: u64,
    boot_id: &str,
    members: impl FnMut(&Attempt) -> Vec<Process>,
) -> GuardView {
    let mut ledger = AttemptLedger::load(ledger_path);
    let recorded = ledger.attempts.len();
    let view = observe(&mut ledger, now, boot_id, members);
    if ledger.corrupt.is_none()
        && ledger.attempts.len() < recorded
        && let Err(e) = ledger.save(ledger_path)
    {
        tracing::debug!(error = %e, "prune exited mount attempts");
    }
    view
}

#[must_use]
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[must_use]
pub fn wedged_remedy(target: &str, stuck: &[StuckChild], platform: HostPlatform) -> Remedy {
    Remedy::new(
        "storage.mount.wedged",
        format!("Mount at {target} is wedged"),
    )
    .cause(format!(
        "orca's mount/umount for {target} outlived its timeout and survived SIGKILL: {}. \
         The kernel is blocked on the file server, so orca makes no further attempt on {target} \
         and does not stat or probe anything under it until these processes exit.",
        join(stuck)
    ))
    .action(lazy_unmount_then_reboot(target, platform))
}

#[must_use]
pub fn stranger_remedy(target: &str, groups: &[u32], ledger_path: &Path) -> Remedy {
    let listed = groups
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Remedy::new(
        "storage.mount.stranger",
        format!("A mount attempt orca cannot claim holds {target}"),
    )
    .cause(format!(
        "orca's attempt ledger lists process groups {listed} for {target}, but their boot id or \
         start time no longer matches, so orca will not kill them. It makes no attempt on \
         {target} until those groups exit."
    ))
    .action(
        ManualSteps::new("orca never kills a process it cannot prove it started")
            .step(
                "Check the listed process groups",
                "Confirm none of them is a mount, umount or rclone you still need.",
            )
            .command(format!("ps -o pid,pgid,lstart,command -g {listed}"))
            .step(
                "Clear the ledger",
                "orca rebuilds it on the next attempt; only do this with no mount work running.",
            )
            .command(format!("rm -- {}", ledger_path.display()))
            .verify("orca stops reporting this problem once the entry is gone")
            .warning("orca never applies this plan on its own"),
    )
}

#[must_use]
pub fn paused_remedy(view: &GuardView, platform: HostPlatform) -> Remedy {
    if let Some(aside) = &view.corrupt {
        return Remedy::new(
            "storage.mount.converge_paused",
            "Mount convergence is paused",
        )
        .cause(format!(
            "orca's mount attempt ledger was unreadable, so orca cannot tell which mount processes are \
             still running; it kept the file at {} and pauses all mount work until it is inspected.",
            aside.display()
        ))
        .action(
            ManualSteps::new("the mount attempt ledger could not be parsed")
                .step(
                    "Inspect the unreadable ledger",
                    "Check for mount or umount processes it lists that are still running.",
                )
                .file(aside.display().to_string())
                .step(
                    "Delete the unreadable ledger",
                    "orca resumes mount convergence once the file is gone.",
                )
                .command(format!("rm -- {}", aside.display()))
                .verify("orca stops reporting this problem once the file is removed")
                .warning("orca never applies this plan on its own"),
        );
    }
    if let Some(why) = &view.unidentified_boot {
        return Remedy::new(
            "storage.mount.converge_paused",
            "Mount convergence is paused",
        )
        .cause(format!(
            "orca could not read this host's boot identity ({why}), so it cannot tell its own mount \
             processes from processes left by another boot; it pauses all mount work."
        ))
        .action(
            ManualSteps::new("the boot identity is unreadable")
                .step(
                    "Check the boot identity source",
                    "On Linux orca reads /proc/sys/kernel/random/boot_id; on macOS the kern.bootsessionuuid sysctl.",
                )
                .verify("orca stops reporting this problem once the boot identity reads")
                .warning("orca never applies this plan on its own"),
        );
    }
    let targets: Vec<&str> = view.wedged.keys().map(String::as_str).collect();
    let mut steps = ManualSteps::new(format!(
        "{} orca mount attempts are stuck in the kernel (ceiling {MAX_STUCK_ATTEMPTS})",
        view.stuck_attempts()
    ));
    for target in &targets {
        steps = unmount_step(steps, target, platform);
    }
    Remedy::new(
        "storage.mount.converge_paused",
        "Mount convergence is paused",
    )
    .cause(format!(
        "{} of orca's mount attempts are stuck past their timeout on {}; orca pauses all mount \
         work until they exit so it cannot pile up more.",
        view.stuck_attempts(),
        targets.join(", ")
    ))
    .action(reboot_window(steps))
}

fn unmount_step(steps: ManualSteps, target: &str, platform: HostPlatform) -> ManualSteps {
    let detail = match platform {
        HostPlatform::Linux => {
            "Detach the mount so new I/O stops queueing on the unreachable server."
        }
        HostPlatform::Macos => {
            "Detach the mount so new I/O stops queueing on the unreachable server. A forced \
             unmount on macOS can itself block while the server is unreachable; run it in a \
             terminal you can abandon."
        }
    };
    steps
        .step(format!("Lazy-unmount {target}"), detail)
        .command(plugin_toolkit::storage::kernel_lazy_unmount(target, platform).shown())
}

fn lazy_unmount_then_reboot(target: &str, platform: HostPlatform) -> ManualSteps {
    reboot_window(unmount_step(
        ManualSteps::new("processes in uninterruptible sleep cannot be killed"),
        target,
        platform,
    ))
}

fn reboot_window(steps: ManualSteps) -> ManualSteps {
    steps
        .step(
            "Reboot in a maintenance window",
            "If the stuck processes have not exited once the file server is reachable again, only a reboot clears them.",
        )
        .verify("orca stops reporting this problem once the stuck processes are gone")
        .warning("orca never applies this plan on its own")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_in(pid: u32, state: char) -> Process {
        Process {
            pid,
            ppid: 1,
            uid: 0,
            name: "mount.cifs".to_owned(),
            args: Vec::new(),
            cpu_time: None,
            state: Some(state),
            start_time: None,
        }
    }

    fn leader(pgid: u32) -> Leader {
        Leader {
            pgid,
            start_time: None,
            boot_id: BOOT.to_owned(),
            helpers: Vec::new(),
        }
    }

    const BOOT: &str = "boot-a";

    fn ledger_with(targets: &[&str]) -> AttemptLedger {
        let mut ledger = AttemptLedger::default();
        for (i, t) in targets.iter().enumerate() {
            ledger.record(
                t,
                AttemptOp::Mount,
                leader(100 + u32::try_from(i).unwrap()),
                50,
            );
        }
        ledger
    }

    #[test]
    fn exited_attempts_are_dropped_and_admit() {
        let mut ledger = ledger_with(&["/mnt/data"]);
        let view = observe(&mut ledger, 10, BOOT, |_| vec![proc_in(7, 'Z')]);
        assert!(ledger.attempts.is_empty());
        assert_eq!(view.admits("/mnt/data"), Ok(()));
    }

    #[test]
    fn live_attempt_before_deadline_is_in_flight() {
        let mut ledger = ledger_with(&["/mnt/data/"]);
        let view = observe(&mut ledger, 10, BOOT, |_| vec![proc_in(7, 'S')]);
        assert_eq!(
            view.admits("/mnt/data"),
            Err(AttemptRefusal::InFlight(vec![100]))
        );
        assert_eq!(view.admits("/mnt/backups"), Ok(()));
    }

    #[test]
    fn live_attempt_past_deadline_wedges_its_target() {
        let mut ledger = ledger_with(&["/mnt/backups"]);
        let view = observe(&mut ledger, 60, BOOT, |_| vec![proc_in(9, 'D')]);
        assert!(view.is_wedged("/mnt/backups"));
        assert_eq!(
            view.admits("/mnt/backups"),
            Err(AttemptRefusal::Wedged(vec![StuckChild {
                pid: 9,
                state: Some('D')
            }]))
        );
        assert_eq!(ledger.attempts.len(), 1);
    }

    #[test]
    fn ceiling_pauses_every_target() {
        let mut ledger = ledger_with(&["/mnt/a", "/mnt/b", "/mnt/c"]);
        let view = observe(&mut ledger, 60, BOOT, |a| vec![proc_in(a.leader.pgid, 'D')]);
        assert!(view.paused());
        assert_eq!(
            view.admits("/mnt/other"),
            Err(AttemptRefusal::Paused { stuck: 3 })
        );
    }

    #[test]
    fn a_live_daemon_is_supervised_not_wedged_or_in_flight() {
        let mut ledger = AttemptLedger::default();
        ledger.record("/mnt/s3", AttemptOp::Daemon, leader(100), 0);
        let view = observe(&mut ledger, 60, BOOT, |_| vec![proc_in(7, 'S')]);
        assert_eq!(view.supervised.get("/mnt/s3"), Some(&vec![100]));
        assert!(view.wedged.is_empty() && view.running.is_empty());
        assert_eq!(view.admits("/mnt/s3"), Ok(()));
        let gone = observe(&mut ledger, 60, BOOT, |_| Vec::new());
        assert!(gone.supervised.is_empty() && ledger.attempts.is_empty());
    }

    #[test]
    fn ceiling_counts_attempts_not_processes() {
        let mut ledger = ledger_with(&["/mnt/a", "/mnt/b"]);
        let view = observe(&mut ledger, 60, BOOT, |a| {
            vec![
                proc_in(a.leader.pgid, 'D'),
                proc_in(a.leader.pgid + 50, 'D'),
            ]
        });
        assert_eq!(view.stuck_attempts(), 2);
        assert!(!view.paused());
    }

    fn recorded_at(pgid: u32, start: u64) -> AttemptLedger {
        let mut ledger = AttemptLedger::default();
        ledger.record(
            "/mnt/a",
            AttemptOp::Mount,
            Leader {
                start_time: Some(start),
                ..leader(pgid)
            },
            50,
        );
        ledger
    }

    fn started(pid: u32, start: u64) -> Process {
        Process {
            start_time: Some(start),
            ..proc_in(pid, 'S')
        }
    }

    #[test]
    fn a_stranger_is_kept_while_an_original_member_lives() {
        let mut ledger = recorded_at(100, 100);
        let view = observe(&mut ledger, 60, BOOT, |a| vec![started(a.leader.pgid, 90)]);
        assert_eq!(ledger.attempts.len(), 1);
        assert_eq!(view.strangers.get("/mnt/a"), Some(&vec![100]));
        assert!(matches!(
            view.admits("/mnt/a"),
            Err(AttemptRefusal::Wedged(_))
        ));
        let mut early = recorded_at(100, 100);
        let view = observe(&mut early, 10, BOOT, |a| vec![started(a.leader.pgid, 90)]);
        assert!(matches!(
            view.admits("/mnt/a"),
            Err(AttemptRefusal::InFlight(_))
        ));
    }

    #[test]
    fn a_lingering_attempt_holds_its_target_and_everything_below_it() {
        let mut ledger = recorded_at(100, 100);
        let view = observe(&mut ledger, 10, BOOT, |a| vec![started(a.leader.pgid, 100)]);
        for held in ["/mnt/a", "/mnt/a/b", "/mnt/a/b/c"] {
            assert!(view.admits(held).is_err(), "{held}");
        }
        for free in ["/mnt", "/mnt/ab", "/mnt/b"] {
            assert_eq!(view.admits(free), Ok(()), "{free}");
        }
        assert_eq!(view.admits_op("/mnt/a", AttemptOp::Unmount), Ok(()));
        assert!(view.admits_op("/mnt/a/b", AttemptOp::Unmount).is_err());
        let mut unmounting = AttemptLedger::default();
        unmounting.record(
            "/mnt/a",
            AttemptOp::Unmount,
            Leader {
                start_time: Some(100),
                ..leader(100)
            },
            50,
        );
        let view = observe(&mut unmounting, 10, BOOT, |a| {
            vec![started(a.leader.pgid, 100)]
        });
        assert!(view.admits_op("/mnt/a", AttemptOp::Unmount).is_err());
        let mut daemon = AttemptLedger::default();
        daemon.record(
            "/mnt/a",
            AttemptOp::Daemon,
            Leader {
                start_time: Some(100),
                ..leader(100)
            },
            u64::MAX,
        );
        let view = observe(&mut daemon, 10, BOOT, |a| {
            vec![Process {
                start_time: Some(100),
                ..proc_in(a.leader.pgid, 'D')
            }]
        });
        assert!(view.is_wedged("/mnt/a"));
        assert!(view.admits("/mnt/a/b").is_err());
        assert_eq!(view.admits_op("/mnt/a", AttemptOp::Unmount), Ok(()));
    }

    #[test]
    fn a_stranger_is_dropped_once_only_newer_processes_share_its_group() {
        let mut ledger = recorded_at(100, 100);
        let view = observe(&mut ledger, 60, BOOT, |a| vec![started(a.leader.pgid, 500)]);
        assert!(ledger.attempts.is_empty());
        assert!(view.strangers.is_empty());
        assert_eq!(view.admits("/mnt/a"), Ok(()));
        let mut ledger = recorded_at(100, 100);
        observe(&mut ledger, 60, BOOT, |_| Vec::new());
        assert!(ledger.attempts.is_empty());
        let mut ledger = recorded_at(100, 100);
        let view = observe(&mut ledger, 60, "boot-b", |a| {
            vec![started(a.leader.pgid, 100)]
        });
        assert!(ledger.attempts.is_empty() && view.strangers.is_empty());
    }

    #[test]
    fn stranger_remedy_lists_the_groups_and_how_to_clear_them() {
        let remedy = stranger_remedy(
            "/mnt/a",
            &[100, 101],
            Path::new("/run/orca/mount-attempts.json"),
        );
        assert!(remedy.cause.as_deref().unwrap().contains("100, 101"));
        let [contract::Remediation::Manual(steps)] = remedy.actions.as_slice() else {
            panic!("expected one manual plan");
        };
        assert_eq!(
            steps.steps[1].command.as_deref(),
            Some("rm -- /run/orca/mount-attempts.json")
        );
    }

    #[test]
    fn a_daemon_blocked_in_the_kernel_is_wedged_and_counts_toward_the_ceiling() {
        let mut ledger = AttemptLedger::default();
        for t in ["/mnt/s3a", "/mnt/s3b", "/mnt/s3c"] {
            ledger.record(t, AttemptOp::Daemon, leader(100), u64::MAX);
        }
        let view = observe(&mut ledger, 60, BOOT, |_| vec![proc_in(7, 'D')]);
        assert!(view.supervised.is_empty());
        assert!(view.is_wedged("/mnt/s3a"));
        assert!(view.paused());
    }

    #[test]
    fn daemon_restarts_back_off_per_target_and_reset_after_quiet() {
        let mut ledger = AttemptLedger::default();
        assert_eq!(ledger.restart_backoff("/mnt/s3", 1000), None);
        ledger.note_restart("/mnt/s3/", 1000);
        assert_eq!(ledger.restart_backoff("/mnt/s3", 1010), Some(20));
        assert_eq!(ledger.restart_backoff("/mnt/other", 1010), None);
        assert_eq!(ledger.restart_backoff("/mnt/s3", 1030), None);
        ledger.note_restart("/mnt/s3", 1030);
        assert_eq!(ledger.restart_backoff("/mnt/s3", 1031), Some(59));
        for _ in 0..10 {
            ledger.note_restart("/mnt/s3", 2000);
        }
        assert_eq!(
            ledger.restart_backoff("/mnt/s3", 2000),
            Some(DAEMON_RESTART_MAX_BACKOFF_SECS)
        );
        let quiet = 2000 + DAEMON_RESTART_RESET_SECS;
        assert_eq!(ledger.restart_backoff("/mnt/s3", quiet), None);
        ledger.note_restart("/mnt/s3", quiet);
        assert_eq!(ledger.restarts["/mnt/s3"].count, 1);
    }

    #[test]
    fn an_unidentified_boot_pauses_with_a_remedy() {
        let view = GuardView {
            unidentified_boot: Some("empty boot id".to_owned()),
            ..GuardView::default()
        };
        assert!(view.paused());
        assert_eq!(
            view.admits("/mnt/a"),
            Err(AttemptRefusal::UnidentifiedBoot("empty boot id".to_owned()))
        );
        let remedy = paused_remedy(&view, HostPlatform::Linux);
        assert!(remedy.cause.unwrap().contains("empty boot id"));
    }

    #[test]
    fn only_live_mount_helpers_are_killable() {
        let helpers = ["mount.cifs".to_owned()];
        assert!(is_mount_helper_group(&[proc_in(1, 'D')], &helpers));
        let sleeper = Process {
            name: "sleep".to_owned(),
            ..proc_in(1, 'S')
        };
        assert!(!is_mount_helper_group(&[sleeper], &helpers));
        assert!(!is_mount_helper_group(&[proc_in(1, 'Z')], &helpers));
        assert!(!is_mount_helper_group(&[proc_in(1, 'D')], &[]));
    }

    #[test]
    fn corrupt_ledger_is_moved_aside_and_pauses_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mount-attempts.json");
        std::fs::write(&path, b"{not json").unwrap();
        let mut ledger = AttemptLedger::load(&path);
        let aside = dir.path().join("mount-attempts.json.corrupt");
        assert_eq!(ledger.corrupt.as_deref(), Some(aside.as_path()));
        assert!(!path.exists() && aside.exists());
        let view = observe(&mut ledger, 10, BOOT, |_| Vec::new());
        assert!(view.paused());
        assert_eq!(
            view.admits("/mnt/a"),
            Err(AttemptRefusal::Corrupt(aside.clone()))
        );
        assert!(AttemptLedger::load(&path).corrupt.is_some());
        let remedy = paused_remedy(&view, HostPlatform::Linux);
        assert!(
            remedy
                .cause
                .unwrap()
                .contains("mount-attempts.json.corrupt")
        );
        std::fs::remove_file(&aside).unwrap();
        assert!(AttemptLedger::load(&path).corrupt.is_none());
    }

    #[test]
    fn host_view_prunes_exited_entries_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mount-attempts.json");
        ledger_with(&["/mnt/a", "/mnt/b"]).save(&path).unwrap();
        let view = view_and_prune(&path, 10, BOOT, |a| {
            if a.target == "/mnt/a" {
                vec![proc_in(7, 'S')]
            } else {
                Vec::new()
            }
        });
        assert_eq!(view.running.keys().collect::<Vec<_>>(), ["/mnt/a"]);
        let saved = AttemptLedger::load(&path);
        assert_eq!(saved.attempts.len(), 1);
        assert_eq!(saved.attempts[0].target, "/mnt/a");
    }

    #[test]
    fn paths_normalise_lexically() {
        assert_eq!(norm_path("/mnt//data/./x/"), "/mnt/data/x");
        assert_eq!(norm_path("/mnt/a/../b"), "/mnt/b");
        assert_eq!(norm_path("/"), "/");
        assert_eq!(norm_path("///"), "/");
        assert_eq!(norm_path("media/"), "media");
        assert!(same_path("/etc/auto.orca", "/etc//./auto.orca"));
    }

    #[test]
    fn below_ceiling_other_targets_proceed() {
        let mut ledger = ledger_with(&["/mnt/a", "/mnt/b"]);
        let view = observe(&mut ledger, 60, BOOT, |a| vec![proc_in(a.leader.pgid, 'D')]);
        assert!(!view.paused());
        assert_eq!(view.admits("/mnt/other"), Ok(()));
    }

    #[test]
    fn ledger_round_trips_through_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run").join("mount-attempts.json");
        let ledger = ledger_with(&["/mnt/data"]);
        ledger.save(&path).unwrap();
        assert_eq!(AttemptLedger::load(&path), ledger);
        assert_eq!(ledger.attempts[0].id.get_version_num(), 7);
    }

    #[test]
    fn wedged_remedy_names_cause_and_never_auto_applies() {
        let remedy = wedged_remedy(
            "/mnt/backups",
            &[StuckChild {
                pid: 9,
                state: Some('D'),
            }],
            HostPlatform::Linux,
        );
        assert!(remedy.cause.as_deref().unwrap().contains("pid 9 (state D)"));
        let [contract::Remediation::Manual(steps)] = remedy.actions.as_slice() else {
            panic!("expected one manual plan: {:?}", remedy.actions);
        };
        assert_eq!(
            steps.steps[0].command.as_deref(),
            Some("/usr/bin/umount --no-canonicalize -i -l -- /mnt/backups")
        );
        assert_eq!(steps.steps[1].title, "Reboot in a maintenance window");
    }

    #[test]
    fn macos_remedy_force_unmounts_with_a_blocking_warning() {
        let remedy = wedged_remedy("/Volumes/data", &[], HostPlatform::Macos);
        let [contract::Remediation::Manual(steps)] = remedy.actions.as_slice() else {
            panic!("expected one manual plan");
        };
        assert!(steps.steps[0].detail.contains("can itself block"));
        assert_eq!(
            steps.steps[0].command.as_deref(),
            Some("/usr/sbin/diskutil unmount force /Volumes/data")
        );
    }

    #[test]
    fn paused_remedy_lists_every_wedged_target() {
        let mut ledger = ledger_with(&["/mnt/a", "/mnt/b", "/mnt/c"]);
        let view = observe(&mut ledger, 60, BOOT, |a| vec![proc_in(a.leader.pgid, 'D')]);
        let remedy = paused_remedy(&view, HostPlatform::Linux);
        let [contract::Remediation::Manual(steps)] = remedy.actions.as_slice() else {
            panic!("expected one manual plan");
        };
        assert_eq!(steps.steps.len(), 4);
        assert!(remedy.cause.unwrap().contains("/mnt/a, /mnt/b, /mnt/c"));
    }
}

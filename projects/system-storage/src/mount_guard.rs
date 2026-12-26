use contract::{ManualSteps, Remedy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use utils::procs::Process;

pub const MAX_STUCK_CHILDREN: usize = 3;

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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub id: uuid::Uuid,
    pub target: String,
    pub op: AttemptOp,
    pub pgid: u32,
    pub deadline: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptLedger {
    pub attempts: Vec<Attempt>,
}

impl AttemptLedger {
    #[must_use]
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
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

    pub fn record(&mut self, target: &str, op: AttemptOp, pgid: u32, deadline: u64) -> uuid::Uuid {
        let id = uuid::Uuid::now_v7();
        self.attempts.push(Attempt {
            id,
            target: norm(target),
            op,
            pgid,
            deadline,
        });
        id
    }

    pub fn forget(&mut self, id: uuid::Uuid) {
        self.attempts.retain(|a| a.id != id);
    }
}

#[cfg(unix)]
fn world_readable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))
}

#[cfg(not(unix))]
const fn world_readable(_: &Path) -> std::io::Result<()> {
    Ok(())
}

fn norm(target: &str) -> String {
    match target.trim_end_matches('/') {
        "" => "/".to_owned(),
        t => t.to_owned(),
    }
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptRefusal {
    Paused { stuck: usize },
    Wedged(Vec<StuckChild>),
    InFlight(Vec<u32>),
}

impl fmt::Display for AttemptRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Paused { stuck } => write!(
                f,
                "mount convergence paused: {stuck} of our mount processes are stuck (ceiling {MAX_STUCK_CHILDREN})"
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
    pub fn stuck_total(&self) -> usize {
        self.wedged.values().map(Vec::len).sum()
    }

    #[must_use]
    pub fn paused(&self) -> bool {
        self.stuck_total() >= MAX_STUCK_CHILDREN
    }

    #[must_use]
    pub fn is_wedged(&self, target: &str) -> bool {
        self.wedged.contains_key(&norm(target))
    }

    pub fn admits(&self, target: &str) -> Result<(), AttemptRefusal> {
        if self.paused() {
            return Err(AttemptRefusal::Paused {
                stuck: self.stuck_total(),
            });
        }
        let target = norm(target);
        if let Some(stuck) = self.wedged.get(&target) {
            return Err(AttemptRefusal::Wedged(stuck.clone()));
        }
        self.running.get(&target).map_or(Ok(()), |groups| {
            Err(AttemptRefusal::InFlight(groups.clone()))
        })
    }
}

pub fn observe(
    ledger: &mut AttemptLedger,
    now: u64,
    mut members: impl FnMut(&Attempt) -> Vec<Process>,
) -> GuardView {
    let mut view = GuardView::default();
    ledger
        .attempts
        .retain(|a| match attempt_status(a, now, &members(a)) {
            AttemptStatus::Exited => false,
            AttemptStatus::Running => {
                view.running
                    .entry(a.target.clone())
                    .or_default()
                    .push(a.pgid);
                true
            }
            AttemptStatus::Stuck(stuck) => {
                view.wedged
                    .entry(a.target.clone())
                    .or_default()
                    .extend(stuck);
                true
            }
        });
    view
}

#[must_use]
pub fn group_of(attempt: &Attempt) -> Vec<Process> {
    utils::procs::group(attempt.pgid).unwrap_or_default()
}

#[must_use]
pub fn host_view(ledger_path: &Path, now: u64) -> GuardView {
    observe(&mut AttemptLedger::load(ledger_path), now, group_of)
}

#[must_use]
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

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

    #[must_use]
    pub fn lazy_unmount_command(self, target: &str) -> String {
        match self {
            Self::Linux => format!("umount -l -- {target}"),
            Self::Macos => format!("umount -f {target}"),
        }
    }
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
pub fn paused_remedy(view: &GuardView, platform: HostPlatform) -> Remedy {
    let targets: Vec<&str> = view.wedged.keys().map(String::as_str).collect();
    let mut steps = ManualSteps::new(format!(
        "{} orca mount processes are stuck in the kernel (ceiling {MAX_STUCK_CHILDREN})",
        view.stuck_total()
    ));
    for target in &targets {
        steps = steps
            .step(
                format!("Lazy-unmount {target}"),
                "Detach the mount so new I/O stops queueing on the unreachable server.",
            )
            .command(platform.lazy_unmount_command(target));
    }
    Remedy::new(
        "storage.mount.converge_paused",
        "Mount convergence is paused",
    )
    .cause(format!(
        "{} of orca's mount processes are stuck past their timeout on {}; orca pauses all mount \
         work until they exit so it cannot pile up more.",
        view.stuck_total(),
        targets.join(", ")
    ))
    .action(reboot_window(steps))
}

fn lazy_unmount_then_reboot(target: &str, platform: HostPlatform) -> ManualSteps {
    reboot_window(
        ManualSteps::new("processes in uninterruptible sleep cannot be killed")
            .step(
                format!("Lazy-unmount {target}"),
                "Detach the mount so new I/O stops queueing on the unreachable server.",
            )
            .command(platform.lazy_unmount_command(target)),
    )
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
        }
    }

    fn ledger_with(targets: &[&str]) -> AttemptLedger {
        let mut ledger = AttemptLedger::default();
        for (i, t) in targets.iter().enumerate() {
            ledger.record(t, AttemptOp::Mount, 100 + u32::try_from(i).unwrap(), 50);
        }
        ledger
    }

    #[test]
    fn exited_attempts_are_dropped_and_admit() {
        let mut ledger = ledger_with(&["/mnt/data"]);
        let view = observe(&mut ledger, 10, |_| vec![proc_in(7, 'Z')]);
        assert!(ledger.attempts.is_empty());
        assert_eq!(view.admits("/mnt/data"), Ok(()));
    }

    #[test]
    fn live_attempt_before_deadline_is_in_flight() {
        let mut ledger = ledger_with(&["/mnt/data/"]);
        let view = observe(&mut ledger, 10, |_| vec![proc_in(7, 'S')]);
        assert_eq!(
            view.admits("/mnt/data"),
            Err(AttemptRefusal::InFlight(vec![100]))
        );
        assert_eq!(view.admits("/mnt/backups"), Ok(()));
    }

    #[test]
    fn live_attempt_past_deadline_wedges_its_target() {
        let mut ledger = ledger_with(&["/mnt/backups"]);
        let view = observe(&mut ledger, 60, |_| vec![proc_in(9, 'D')]);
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
        let view = observe(&mut ledger, 60, |a| vec![proc_in(a.pgid, 'D')]);
        assert!(view.paused());
        assert_eq!(
            view.admits("/mnt/other"),
            Err(AttemptRefusal::Paused { stuck: 3 })
        );
    }

    #[test]
    fn below_ceiling_other_targets_proceed() {
        let mut ledger = ledger_with(&["/mnt/a", "/mnt/b"]);
        let view = observe(&mut ledger, 60, |a| vec![proc_in(a.pgid, 'D')]);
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
            Some("umount -l -- /mnt/backups")
        );
        assert_eq!(steps.steps[1].title, "Reboot in a maintenance window");
    }

    #[test]
    fn macos_remedy_force_unmounts() {
        assert_eq!(
            HostPlatform::Macos.lazy_unmount_command("/Volumes/data"),
            "umount -f /Volumes/data"
        );
    }

    #[test]
    fn paused_remedy_lists_every_wedged_target() {
        let mut ledger = ledger_with(&["/mnt/a", "/mnt/b", "/mnt/c"]);
        let view = observe(&mut ledger, 60, |a| vec![proc_in(a.pgid, 'D')]);
        let remedy = paused_remedy(&view, HostPlatform::Linux);
        let [contract::Remediation::Manual(steps)] = remedy.actions.as_slice() else {
            panic!("expected one manual plan");
        };
        assert_eq!(steps.steps.len(), 4);
        assert!(remedy.cause.unwrap().contains("/mnt/a, /mnt/b, /mnt/c"));
    }
}

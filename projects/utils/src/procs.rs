use std::collections::HashMap;
use std::io;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub name: String,
    pub args: Vec<String>,
    pub cpu_time: Option<Duration>,
    pub state: Option<char>,
    pub start_time: Option<u64>,
}

impl Process {
    #[must_use]
    pub fn is_uninterruptible(&self) -> bool {
        self.state == Some('D')
    }

    #[must_use]
    pub const fn has_exited(&self) -> bool {
        matches!(self.state, Some('Z' | 'X'))
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Filter {
    pub ancestor: Option<u32>,
    pub uid: Option<u32>,
}

pub fn list(filter: &Filter) -> io::Result<Vec<Process>> {
    let heads = platform::heads()?;
    let parents: HashMap<u32, u32> = heads.iter().map(|p| (p.pid, p.ppid)).collect();
    let mut scratch = platform::Scratch::new();
    Ok(heads
        .into_iter()
        .filter(|p| {
            filter.uid.is_none_or(|uid| p.uid == uid)
                && filter
                    .ancestor
                    .is_none_or(|a| descends_from(&parents, p.ppid, a))
        })
        .map(|mut p| {
            platform::fill(&mut p, &mut scratch);
            p
        })
        .collect())
}

#[cfg(target_os = "macos")]
pub fn get(pid: u32) -> io::Result<Option<Process>> {
    Ok(platform::get(pid))
}

#[cfg(target_os = "linux")]
pub fn get(pid: u32) -> io::Result<Option<Process>> {
    let Some(mut p) = platform::head(pid)? else {
        return Ok(None);
    };
    platform::fill(&mut p, &mut platform::Scratch::new());
    Ok(Some(p))
}

pub fn wait_exit(pid: u32, within: Duration) -> io::Result<bool> {
    platform::wait_exit(pid, within)
}

pub fn boot_id() -> io::Result<String> {
    let id = platform::boot_id()?;
    if id.is_empty() {
        return Err(io::Error::other("the host reported an empty boot id"));
    }
    Ok(id)
}

pub fn group_members(pgid: u32) -> io::Result<Vec<u32>> {
    Ok(group(pgid)?.into_iter().map(|p| p.pid).collect())
}

pub fn group(pgid: u32) -> io::Result<Vec<Process>> {
    Ok(platform::heads()?
        .into_iter()
        .filter(|p| platform::pgid_of(p.pid) == Some(pgid))
        .collect())
}

fn descends_from(parents: &HashMap<u32, u32>, mut ppid: u32, ancestor: u32) -> bool {
    for _ in 0..=parents.len() {
        if ppid == ancestor {
            return true;
        }
        match parents.get(&ppid) {
            Some(&next) if next != ppid => ppid = next,
            _ => return false,
        }
    }
    false
}

#[cfg(target_os = "macos")]
mod platform {
    use super::Process;
    use std::io;
    use std::time::Duration;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    pub(super) struct Scratch(System);

    impl Scratch {
        pub(super) fn new() -> Self {
            Self(System::new())
        }
    }

    fn identity() -> ProcessRefreshKind {
        ProcessRefreshKind::nothing().with_user(UpdateKind::Always)
    }

    fn detail() -> ProcessRefreshKind {
        identity().with_cpu().with_cmd(UpdateKind::Always)
    }

    pub(super) fn heads() -> io::Result<Vec<Process>> {
        let mut sys = System::new();
        if sys.refresh_processes_specifics(ProcessesToUpdate::All, true, identity()) == 0 {
            return Err(io::Error::other("the process table is unreadable"));
        }
        Ok(sys.processes().values().filter_map(head_of).collect())
    }

    pub(super) fn get(pid: u32) -> Option<Process> {
        let mut sys = System::new();
        let target = Pid::from_u32(pid);
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[target]), true, detail());
        let found = sys.process(target)?;
        let mut p = head_of(found)?;
        describe(&mut p, found);
        Some(p)
    }

    pub(super) fn pgid_of(pid: u32) -> Option<u32> {
        let pid = rustix::process::Pid::from_raw(i32::try_from(pid).ok()?)?;
        let group = rustix::process::getpgid(Some(pid)).ok()?;
        u32::try_from(group.as_raw_nonzero().get()).ok()
    }

    fn head_of(p: &sysinfo::Process) -> Option<Process> {
        Some(Process {
            pid: p.pid().as_u32(),
            ppid: p.parent().map_or(0, Pid::as_u32),
            uid: **p.user_id()?,
            name: p.name().to_string_lossy().into_owned(),
            args: Vec::new(),
            cpu_time: None,
            state: state_of(p.status()),
            start_time: Some(p.start_time()),
        })
    }

    pub(super) fn boot_id() -> io::Result<String> {
        use sysctl::Sysctl;
        sysctl::Ctl::new("kern.bootsessionuuid")
            .and_then(|ctl| ctl.value_string())
            .map(|id| id.trim().to_owned())
            .map_err(io::Error::other)
    }

    const fn state_of(status: sysinfo::ProcessStatus) -> Option<char> {
        use sysinfo::ProcessStatus as S;
        match status {
            S::Run => Some('R'),
            S::Sleep => Some('S'),
            S::Idle => Some('I'),
            S::Stop | S::Tracing => Some('T'),
            S::Zombie => Some('Z'),
            S::Dead => Some('X'),
            S::UninterruptibleDiskSleep => Some('D'),
            S::Wakekill | S::Waking | S::Parked | S::LockBlocked | S::Suspended | S::Unknown(_) => {
                None
            }
        }
    }

    pub(super) fn fill(p: &mut Process, scratch: &mut Scratch) {
        let target = Pid::from_u32(p.pid);
        scratch
            .0
            .refresh_processes_specifics(ProcessesToUpdate::Some(&[target]), true, detail());
        if let Some(found) = scratch.0.process(target) {
            describe(p, found);
        }
    }

    fn describe(p: &mut Process, found: &sysinfo::Process) {
        p.args = found
            .cmd()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        p.cpu_time =
            accounting_visible(found).then(|| Duration::from_millis(found.accumulated_cpu_time()));
    }

    pub(super) fn wait_exit(pid: u32, within: Duration) -> io::Result<bool> {
        use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
        let ident = usize::try_from(pid).map_err(io::Error::other)?;
        let watch = KEvent::new(
            ident,
            EventFilter::EVFILT_PROC,
            EvFlags::EV_ADD | EvFlags::EV_ONESHOT,
            FilterFlag::NOTE_EXIT,
            0,
            0,
        );
        let timeout = libc::timespec {
            tv_sec: libc::time_t::try_from(within.as_secs()).unwrap_or(libc::time_t::MAX),
            tv_nsec: libc::c_long::from(within.subsec_nanos()),
        };
        let mut fired = [watch];
        match Kqueue::new()?.kevent(&[watch], &mut fired, Some(timeout)) {
            Ok(n) => Ok(n > 0),
            Err(nix::errno::Errno::ESRCH) => Ok(true),
            Err(e) => Err(e.into()),
        }
    }

    fn accounting_visible(found: &sysinfo::Process) -> bool {
        let me = rustix::process::geteuid();
        me.is_root()
            || found
                .effective_user_id()
                .is_some_and(|uid| **uid == me.as_raw())
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::Process;
    use std::io;
    use std::sync::OnceLock;
    use std::time::Duration;

    pub(super) struct Scratch;

    impl Scratch {
        pub(super) const fn new() -> Self {
            Self
        }
    }

    pub(super) fn heads() -> io::Result<Vec<Process>> {
        Ok(std::fs::read_dir("/proc")?
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter_map(|pid| head(pid).ok().flatten())
            .collect())
    }

    pub(super) fn head(pid: u32) -> io::Result<Option<Process>> {
        match read_head(pid) {
            Ok(p) => Ok(p),
            Err(e) if vanished(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn pgid_of(pid: u32) -> Option<u32> {
        group_of_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    pub(super) fn group_of_stat(stat: &str) -> Option<u32> {
        parse_stat(stat).map(|s| s.pgid).filter(|&pgid| pgid != 0)
    }

    pub(super) fn wait_exit(pid: u32, within: Duration) -> io::Result<bool> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let Some(target) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        else {
            return Ok(true);
        };
        let watch = match rustix::process::pidfd_open(target, rustix::process::PidfdFlags::empty())
        {
            Ok(fd) => fd,
            Err(rustix::io::Errno::SRCH) => return Ok(true),
            Err(e) => return Err(e.into()),
        };
        let timeout = Timespec {
            tv_sec: i64::try_from(within.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(within.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&watch, PollFlags::IN)];
        Ok(poll(&mut fds, Some(&timeout))? > 0)
    }

    fn vanished(e: &io::Error) -> bool {
        e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
    }

    fn read_head(pid: u32) -> io::Result<Option<Process>> {
        let bad = |what| io::Error::new(io::ErrorKind::InvalidData, format!("/proc/{pid}/{what}"));
        let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
        if status_field(&status, "Tgid:").ok_or_else(|| bad("status"))? != pid {
            return Ok(None);
        }
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let stat = parse_stat(&stat).ok_or_else(|| bad("stat"))?;
        let uid = status_field(&status, "Uid:").ok_or_else(|| bad("status"))?;
        Ok(Some(Process {
            pid,
            ppid: stat.ppid,
            uid,
            name: stat.name,
            args: Vec::new(),
            cpu_time: Some(ticks_to_duration(stat.cpu_ticks)),
            state: Some(stat.state),
            start_time: Some(stat.start_ticks),
        }))
    }

    pub(super) fn boot_id() -> io::Result<String> {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id").map(|raw| raw.trim().to_owned())
    }

    pub(super) fn fill(p: &mut Process, _: &mut Scratch) {
        if p.is_uninterruptible() {
            return;
        }
        p.args = std::fs::read(format!("/proc/{}/cmdline", p.pid))
            .map(|raw| parse_cmdline(&raw))
            .unwrap_or_default();
    }

    pub(super) fn parse_cmdline(raw: &[u8]) -> Vec<String> {
        let Some(body) = raw
            .strip_suffix(&[0])
            .or_else(|| (!raw.is_empty()).then_some(raw))
        else {
            return Vec::new();
        };
        body.split(|&b| b == 0)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect()
    }

    fn status_field(status: &str, key: &str) -> Option<u32> {
        status
            .lines()
            .find_map(|l| l.strip_prefix(key))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) struct Stat {
        pub(super) name: String,
        pub(super) state: char,
        pub(super) ppid: u32,
        pub(super) pgid: u32,
        pub(super) cpu_ticks: u64,
        pub(super) start_ticks: u64,
    }

    pub(super) fn parse_stat(stat: &str) -> Option<Stat> {
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let name = stat.get(open + 1..close)?.to_owned();
        let fields: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
        let utime: u64 = fields.get(11)?.parse().ok()?;
        let stime: u64 = fields.get(12)?.parse().ok()?;
        Some(Stat {
            name,
            state: fields.first()?.chars().next()?,
            ppid: fields.get(1)?.parse().ok()?,
            pgid: fields.get(2)?.parse().ok()?,
            cpu_ticks: utime + stime,
            start_ticks: fields.get(19)?.parse().ok()?,
        })
    }

    fn ticks_to_duration(ticks: u64) -> Duration {
        static HZ: OnceLock<u64> = OnceLock::new();
        let hz = *HZ.get_or_init(|| match rustix::param::clock_ticks_per_second() {
            0 => 100,
            n => n,
        });
        Duration::from_nanos(ticks.saturating_mul(1_000_000_000) / hz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    fn me() -> Process {
        get(std::process::id())
            .unwrap()
            .expect("own process visible")
    }

    #[test]
    fn inspects_own_process() {
        let p = me();
        assert_eq!(p.pid, std::process::id());
        let ppid =
            rustix::process::getppid().map_or(0, |p| p.as_raw_nonzero().get().unsigned_abs());
        let uid = rustix::process::getuid().as_raw();
        assert_eq!(p.ppid, ppid);
        assert_eq!(p.uid, uid);
        let exe = std::env::current_exe().unwrap();
        let exe_name = exe.file_name().unwrap().to_string_lossy();
        assert!(
            !p.name.is_empty() && exe_name.starts_with(&p.name),
            "{} is not a prefix of {exe_name}",
            p.name
        );
        assert_eq!(p.args, std::env::args().collect::<Vec<_>>());
        assert!(p.cpu_time.is_some());
    }

    #[test]
    fn filters_spawned_child_by_ancestor_and_user() {
        let mut child = crate::command::new("sleep")
            .arg("123456")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let me = std::process::id();
        let uid = me_uid();
        loop {
            if let Some(st) = child.try_wait().unwrap() {
                panic!("child exited before exec: {st}");
            }
            let p = get(child.id()).unwrap().expect("live child visible");
            if p.args == ["sleep", "123456"] {
                break;
            }
            std::thread::yield_now();
        }
        let mine = list(&Filter {
            ancestor: Some(me),
            uid: Some(uid),
        });
        let below_child = list(&Filter {
            ancestor: Some(child.id()),
            uid: None,
        });
        child.kill().ok();
        child.wait().ok();
        let mine = mine.unwrap();
        let c = mine
            .iter()
            .find(|p| p.pid == child.id())
            .expect("child listed");
        assert_eq!(c.ppid, me);
        assert_eq!(c.uid, uid);
        assert_eq!(c.args, ["sleep", "123456"]);
        assert!(mine.iter().all(|p| p.pid != me));
        assert!(below_child.unwrap().iter().all(|p| p.pid != me));
    }

    #[test]
    fn wait_exit_sees_a_child_exit_and_times_out_on_a_live_one() {
        let mut sleeper = crate::command::new("sleep")
            .arg("123456")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let live = wait_exit(sleeper.id(), Duration::from_millis(50)).unwrap();
        sleeper.kill().unwrap();
        let gone = wait_exit(sleeper.id(), Duration::from_secs(5)).unwrap();
        sleeper.wait().ok();
        assert!(!live, "a running process has not exited");
        assert!(gone, "a killed process is reported as exited");
    }

    #[test]
    fn group_members_finds_this_process_in_its_own_group() {
        let me = std::process::id();
        let pgid = platform::pgid_of(me).expect("own pgid");
        assert!(group_members(pgid).unwrap().contains(&me));
    }

    #[test]
    fn user_filter_excludes_other_owners() {
        let uid = me_uid();
        let mine = list(&Filter {
            ancestor: None,
            uid: Some(uid),
        })
        .unwrap();
        assert!(mine.iter().any(|p| p.pid == std::process::id()));
        assert!(mine.iter().all(|p| p.uid == uid));
    }

    fn me_uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cmdline_keeps_empty_args() {
        assert_eq!(platform::parse_cmdline(b"a\0\0b\0"), ["a", "", "b"]);
        assert_eq!(platform::parse_cmdline(b"a b"), ["a b"]);
        assert!(platform::parse_cmdline(b"").is_empty());
    }

    #[test]
    fn get_out_of_range_pid_is_none() {
        assert!(get(u32::MAX).unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stat_parses_comm_with_parens() {
        let stat = "42 (a) b) S 7 0 0 0 0 0 0 0 0 0 30 12 0 0 20 0 1 0 8812";
        assert_eq!(
            platform::parse_stat(stat).unwrap(),
            platform::Stat {
                name: "a) b".into(),
                state: 'S',
                ppid: 7,
                pgid: 0,
                cpu_ticks: 42,
                start_ticks: 8812,
            }
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stat_in_group_zero_has_no_process_group() {
        let kernel = "2 (k) (d) S 0 0 0 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5";
        let user = "9 (a) (b) S 1 9 9 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5";
        assert_eq!(platform::group_of_stat(kernel), None);
        assert_eq!(platform::group_of_stat(user), Some(9));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stat_reports_uninterruptible_state() {
        let stat = "9 (mount.cifs) D 1 0 0 0 0 0 0 0 0 0 0 0 0 0 20 0 1 0 5";
        assert_eq!(platform::parse_stat(stat).unwrap().state, 'D');
    }

    #[test]
    fn own_process_reports_a_live_state() {
        let p = me();
        assert!(p.state.is_some_and(|s| s != 'Z'), "{:?}", p.state);
        assert!(!p.has_exited());
    }

    #[test]
    fn own_process_reports_a_stable_start_time_and_the_host_a_boot_id() {
        assert!(me().start_time.is_some());
        assert_eq!(me().start_time, me().start_time);
        let id = boot_id().unwrap();
        assert!(!id.is_empty());
        assert_eq!(boot_id().unwrap(), id);
    }
}

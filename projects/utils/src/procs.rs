//! Process table inspection via libproc on macOS and `/proc` on Linux.

use std::collections::HashMap;
use std::io;
use std::time::Duration;

/// One process as seen at the moment of listing.
///
/// Fields come from separate kernel reads, so they may mix two processes if the pid is reused mid-snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    /// Real uid.
    pub uid: u32,
    pub name: String,
    /// Empty when the kernel withholds another user's arguments.
    pub args: Vec<String>,
    /// `None` when the kernel withholds another user's accounting.
    pub cpu_time: Option<Duration>,
}

/// Restricts [`list`] to descendants of `ancestor` and/or processes owned by `uid`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Filter {
    pub ancestor: Option<u32>,
    pub uid: Option<u32>,
}

/// Every visible process matching `filter`; any pid whose read fails (exited, hidden, or malformed) is skipped.
pub fn list(filter: &Filter) -> io::Result<Vec<Process>> {
    let heads: Vec<Process> = platform::pids()?
        .into_iter()
        .filter_map(|pid| platform::head(pid).ok().flatten())
        .collect();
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

/// One process by pid, or `None` if it is gone, cannot exist on this OS, or (Linux) is a non-leader thread id.
pub fn get(pid: u32) -> io::Result<Option<Process>> {
    let Some(mut p) = platform::head(pid)? else {
        return Ok(None);
    };
    platform::fill(&mut p, &mut platform::Scratch::new());
    Ok(Some(p))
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

fn vanished(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::Process;
    use std::ffi::{CStr, c_int, c_void};
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::sync::OnceLock;
    use std::time::Duration;

    #[repr(C)]
    struct Timebase {
        numerator: u32,
        denominator: u32,
    }

    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> c_int;
    }

    pub(super) struct Scratch(Vec<u8>);

    impl Scratch {
        pub(super) const fn new() -> Self {
            Self(Vec::new())
        }
    }

    pub(super) fn pids() -> io::Result<Vec<u32>> {
        let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut pids: Vec<libc::pid_t> = vec![0; usize::try_from(n).unwrap_or(0) + 64];
        let bytes = c_int::try_from(pids.len() * size_of::<libc::pid_t>())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "pid table too large"))?;
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        let Ok(n) = usize::try_from(n) else {
            return Err(io::Error::last_os_error());
        };
        pids.truncate(n);
        Ok(pids
            .into_iter()
            .filter_map(|p| u32::try_from(p).ok())
            .collect())
    }

    /// Everything but `args` and `cpu_time`.
    pub(super) fn head(pid: u32) -> io::Result<Option<Process>> {
        let Ok(pid) = c_int::try_from(pid) else {
            return Ok(None);
        };
        let mut bsd: libc::proc_bsdinfo = unsafe { zeroed() };
        if let Err(e) = pidinfo(pid, libc::PROC_PIDTBSDINFO, &mut bsd) {
            return if super::vanished(&e) {
                Ok(None)
            } else {
                Err(e)
            };
        }
        let name = c_chars(&bsd.pbi_name);
        Ok(Some(Process {
            pid: bsd.pbi_pid,
            ppid: bsd.pbi_ppid,
            uid: bsd.pbi_ruid,
            name: if name.is_empty() {
                c_chars(&bsd.pbi_comm)
            } else {
                name
            },
            args: Vec::new(),
            cpu_time: None,
        }))
    }

    pub(super) fn fill(p: &mut Process, scratch: &mut Scratch) {
        let Ok(pid) = c_int::try_from(p.pid) else {
            return;
        };
        let mut task: libc::proc_taskinfo = unsafe { zeroed() };
        p.cpu_time = pidinfo(pid, libc::PROC_PIDTASKINFO, &mut task)
            .ok()
            .map(|()| ticks_to_duration(task.pti_total_user + task.pti_total_system));
        p.args = args(pid, &mut scratch.0).unwrap_or_default();
    }

    fn pidinfo<T>(pid: c_int, flavor: c_int, out: &mut T) -> io::Result<()> {
        let size = c_int::try_from(size_of::<T>()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "proc_pidinfo buffer too large")
        })?;
        let got = unsafe {
            libc::proc_pidinfo(
                pid,
                flavor,
                0,
                std::ptr::from_mut(out).cast::<c_void>(),
                size,
            )
        };
        match got {
            n if n == size => Ok(()),
            0 => Err(io::Error::last_os_error()),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "short proc_pidinfo read",
            )),
        }
    }

    fn ticks_to_duration(ticks: u64) -> Duration {
        static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
        let (numerator, denominator) = *TIMEBASE.get_or_init(|| {
            let mut tb = Timebase {
                numerator: 0,
                denominator: 0,
            };
            match unsafe { mach_timebase_info(&raw mut tb) } {
                0 if tb.denominator != 0 => (u64::from(tb.numerator), u64::from(tb.denominator)),
                _ => (1, 1),
            }
        });
        Duration::from_nanos(
            u64::try_from(u128::from(ticks) * u128::from(numerator) / u128::from(denominator))
                .unwrap_or(u64::MAX),
        )
    }

    fn c_chars(raw: &[libc::c_char]) -> String {
        let bytes: Vec<u8> = raw
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| u8::from_ne_bytes(c.to_ne_bytes()))
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn argmax() -> Option<usize> {
        static ARGMAX: OnceLock<Option<usize>> = OnceLock::new();
        *ARGMAX.get_or_init(|| {
            let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
            let mut argmax: c_int = 0;
            let mut len = size_of::<c_int>();
            let rc = unsafe {
                libc::sysctl(
                    mib.as_mut_ptr(),
                    2,
                    std::ptr::from_mut(&mut argmax).cast(),
                    &raw mut len,
                    std::ptr::null_mut(),
                    0,
                )
            };
            usize::try_from(argmax).ok().filter(|&n| rc == 0 && n > 0)
        })
    }

    fn args(pid: c_int, buf: &mut Vec<u8>) -> Option<Vec<String>> {
        buf.resize(argmax()?, 0);
        let mut len = buf.len();
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buf.as_mut_ptr().cast(),
                &raw mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || len < size_of::<c_int>() {
            return None;
        }
        parse_procargs2(buf.get(..len)?)
    }

    pub(super) fn parse_procargs2(buf: &[u8]) -> Option<Vec<String>> {
        let (argc, rest) = buf.split_at_checked(size_of::<c_int>())?;
        let argc = c_int::from_ne_bytes(argc.try_into().ok()?);
        let exec_end = rest.iter().position(|&b| b == 0)?;
        let mut rest = rest.get(exec_end..)?;
        let start = rest.iter().position(|&b| b != 0).unwrap_or(rest.len());
        rest = rest.get(start..)?;
        let mut out = Vec::new();
        for _ in 0..argc.max(0) {
            let Ok(arg) = CStr::from_bytes_until_nul(rest) else {
                break;
            };
            out.push(arg.to_string_lossy().into_owned());
            rest = rest.get(arg.to_bytes().len() + 1..).unwrap_or_default();
        }
        Some(out)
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
        pub(super) fn new() -> Self {
            Self
        }
    }

    pub(super) fn pids() -> io::Result<Vec<u32>> {
        Ok(std::fs::read_dir("/proc")?
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .collect())
    }

    /// Everything but `args`; `None` for a non-leader thread id, which `/proc/<tid>` also resolves.
    pub(super) fn head(pid: u32) -> io::Result<Option<Process>> {
        match read_head(pid) {
            Ok(p) => Ok(p),
            Err(e) if super::vanished(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn read_head(pid: u32) -> io::Result<Option<Process>> {
        let bad = |what| io::Error::new(io::ErrorKind::InvalidData, format!("/proc/{pid}/{what}"));
        let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
        if status_field(&status, "Tgid:").ok_or_else(|| bad("status"))? != pid {
            return Ok(None);
        }
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let (name, ppid, ticks) = parse_stat(&stat).ok_or_else(|| bad("stat"))?;
        let uid = status_field(&status, "Uid:").ok_or_else(|| bad("status"))?;
        Ok(Some(Process {
            pid,
            ppid,
            uid,
            name,
            args: Vec::new(),
            cpu_time: Some(ticks_to_duration(ticks)),
        }))
    }

    pub(super) fn fill(p: &mut Process, _: &mut Scratch) {
        p.args = std::fs::read(format!("/proc/{}/cmdline", p.pid))
            .map(|raw| parse_cmdline(&raw))
            .unwrap_or_default();
    }

    pub(super) fn parse_cmdline(raw: &[u8]) -> Vec<String> {
        let Some(body) = raw.strip_suffix(&[0]).or((!raw.is_empty()).then_some(raw)) else {
            return Vec::new();
        };
        body.split(|&b| b == 0)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect()
    }

    /// First value of a `/proc/<pid>/status` line; for `Uid:` that is the real uid.
    fn status_field(status: &str, key: &str) -> Option<u32> {
        status
            .lines()
            .find_map(|l| l.strip_prefix(key))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }

    /// `/proc/<pid>/stat`: the comm sits in the outermost parentheses (it may contain spaces and `)`); ppid is field 4, utime/stime fields 14/15.
    pub(super) fn parse_stat(stat: &str) -> Option<(String, u32, u64)> {
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let name = stat.get(open + 1..close)?.to_string();
        let fields: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
        let ppid = fields.get(1)?.parse().ok()?;
        let utime: u64 = fields.get(11)?.parse().ok()?;
        let stime: u64 = fields.get(12)?.parse().ok()?;
        Some((name, ppid, utime + stime))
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
        assert!(!p.name.is_empty());
        assert!(!p.args.is_empty());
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
        // Until exec completes the child still carries this process's argv.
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

    #[cfg(target_os = "macos")]
    #[test]
    fn procargs2_parses_padding_and_args() {
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/x\0\0\0x\0-v\0ENV=1\0");
        assert_eq!(platform::parse_procargs2(&buf).unwrap(), ["x", "-v"]);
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
        let stat = "42 (a) b) S 7 0 0 0 0 0 0 0 0 0 30 12 0 0";
        assert_eq!(platform::parse_stat(stat).unwrap(), ("a) b".into(), 7, 42));
    }
}

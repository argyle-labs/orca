//! Process table inspection via libproc on macOS and `/proc` on Linux.

use std::io;
use std::time::Duration;

/// One process as seen at the moment of listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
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

/// Every visible process matching `filter`; processes that exit mid-scan are skipped.
pub fn list(filter: &Filter) -> io::Result<Vec<Process>> {
    let all = platform::all()?;
    let keep = |p: &Process| {
        filter.uid.is_none_or(|uid| p.uid == uid)
            && filter.ancestor.is_none_or(|a| descends_from(&all, p, a))
    };
    Ok(all.iter().filter(|p| keep(p)).cloned().collect())
}

/// One process by pid, or `None` if it is gone.
pub fn get(pid: u32) -> io::Result<Option<Process>> {
    platform::one(pid)
}

fn descends_from(all: &[Process], p: &Process, ancestor: u32) -> bool {
    let mut ppid = p.ppid;
    for _ in 0..all.len() {
        if ppid == ancestor {
            return true;
        }
        match all.iter().find(|q| q.pid == ppid) {
            Some(q) if q.pid != q.ppid => ppid = q.ppid,
            _ => return false,
        }
    }
    false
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
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> c_int;
    }

    pub(super) fn all() -> io::Result<Vec<Process>> {
        let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut pids = vec![0 as libc::pid_t; n as usize + 64];
        let bytes = (pids.len() * size_of::<libc::pid_t>()) as c_int;
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        pids.truncate(n as usize);
        Ok(pids
            .into_iter()
            .filter_map(|pid| read(pid as u32))
            .collect())
    }

    pub(super) fn one(pid: u32) -> io::Result<Option<Process>> {
        Ok(read(pid))
    }

    fn read(pid: u32) -> Option<Process> {
        let mut bsd: libc::proc_bsdinfo = unsafe { zeroed() };
        if !pidinfo(pid, libc::PROC_PIDTBSDINFO, &mut bsd) {
            return None;
        }
        let mut task: libc::proc_taskinfo = unsafe { zeroed() };
        let cpu_time = pidinfo(pid, libc::PROC_PIDTASKINFO, &mut task)
            .then(|| ticks_to_duration(task.pti_total_user + task.pti_total_system));
        let name = c_chars(&bsd.pbi_name);
        Some(Process {
            pid: bsd.pbi_pid,
            ppid: bsd.pbi_ppid,
            uid: bsd.pbi_uid,
            name: if name.is_empty() {
                c_chars(&bsd.pbi_comm)
            } else {
                name
            },
            args: args(pid).unwrap_or_default(),
            cpu_time,
        })
    }

    fn pidinfo<T>(pid: u32, flavor: c_int, out: &mut T) -> bool {
        let size = size_of::<T>() as c_int;
        let got = unsafe {
            libc::proc_pidinfo(
                pid as c_int,
                flavor,
                0,
                (out as *mut T).cast::<c_void>(),
                size,
            )
        };
        got == size
    }

    fn ticks_to_duration(ticks: u64) -> Duration {
        static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
        let (numer, denom) = *TIMEBASE.get_or_init(|| {
            let mut tb = Timebase { numer: 0, denom: 0 };
            match unsafe { mach_timebase_info(&mut tb) } {
                0 if tb.denom != 0 => (u64::from(tb.numer), u64::from(tb.denom)),
                _ => (1, 1),
            }
        });
        Duration::from_nanos((u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64)
    }

    fn c_chars(raw: &[libc::c_char]) -> String {
        let bytes: Vec<u8> = raw
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn args(pid: u32) -> Option<Vec<String>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
        let mut argmax: c_int = 0;
        let mut len = size_of::<c_int>();
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                2,
                (&mut argmax as *mut c_int).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || argmax <= 0 {
            return None;
        }
        let mut buf = vec![0u8; argmax as usize];
        let mut len = buf.len();
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as c_int];
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || len < size_of::<c_int>() {
            return None;
        }
        buf.truncate(len);
        parse_procargs2(&buf)
    }

    /// KERN_PROCARGS2 layout: native-endian `argc`, the exec path, NUL padding, then `argc` NUL-terminated args.
    pub(super) fn parse_procargs2(buf: &[u8]) -> Option<Vec<String>> {
        let (argc, rest) = buf.split_at_checked(size_of::<c_int>())?;
        let argc = c_int::from_ne_bytes(argc.try_into().ok()?);
        let exec_end = rest.iter().position(|&b| b == 0)?;
        let mut rest = &rest[exec_end..];
        let start = rest.iter().position(|&b| b != 0).unwrap_or(rest.len());
        rest = &rest[start..];
        let mut out = Vec::new();
        for _ in 0..argc.max(0) {
            let Ok(arg) = CStr::from_bytes_until_nul(rest) else {
                break;
            };
            out.push(arg.to_string_lossy().into_owned());
            rest = &rest[arg.to_bytes().len() + 1..];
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

    pub(super) fn all() -> io::Result<Vec<Process>> {
        Ok(std::fs::read_dir("/proc")?
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter_map(read)
            .collect())
    }

    pub(super) fn one(pid: u32) -> io::Result<Option<Process>> {
        Ok(read(pid))
    }

    fn read(pid: u32) -> Option<Process> {
        let dir = format!("/proc/{pid}");
        let stat = std::fs::read_to_string(format!("{dir}/stat")).ok()?;
        let status = std::fs::read_to_string(format!("{dir}/status")).ok()?;
        let (name, ppid, ticks) = parse_stat(&stat)?;
        let uid = status
            .lines()
            .find_map(|l| l.strip_prefix("Uid:"))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        let args = std::fs::read(format!("{dir}/cmdline"))
            .map(|raw| {
                raw.split(|&b| b == 0)
                    .filter(|a| !a.is_empty())
                    .map(|a| String::from_utf8_lossy(a).into_owned())
                    .collect()
            })
            .unwrap_or_default();
        Some(Process {
            pid,
            ppid,
            uid,
            name,
            args,
            cpu_time: Some(ticks_to_duration(ticks)),
        })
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
        let hz = *HZ.get_or_init(|| match unsafe { libc::sysconf(libc::_SC_CLK_TCK) } {
            n if n > 0 => n as u64,
            _ => 100,
        });
        Duration::from_nanos(ticks.saturating_mul(1_000_000_000) / hz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn me() -> Process {
        get(std::process::id())
            .unwrap()
            .expect("own process visible")
    }

    #[test]
    fn inspects_own_process() {
        let p = me();
        assert_eq!(p.pid, std::process::id());
        let (ppid, uid) = unsafe { (libc::getppid() as u32, libc::getuid()) };
        assert_eq!(p.ppid, ppid);
        assert_eq!(p.uid, uid);
        assert!(!p.name.is_empty());
        assert!(!p.args.is_empty());
        assert!(p.cpu_time.is_some());
    }

    #[test]
    fn filters_spawned_child_by_ancestor_and_user() {
        let mut child = Command::new("sleep")
            .arg("123456")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let me = std::process::id();
        let uid = me_uid();
        let mine = list(&Filter {
            ancestor: Some(me),
            uid: Some(uid),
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
        let others = list(&Filter {
            ancestor: Some(child.id()),
            uid: None,
        })
        .unwrap();
        assert!(others.iter().all(|p| p.pid != child.id()));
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
        unsafe { libc::getuid() }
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
    fn stat_parses_comm_with_parens() {
        let stat = "42 (a) b) S 7 0 0 0 0 0 0 0 0 0 30 12 0 0";
        assert_eq!(platform::parse_stat(stat).unwrap(), ("a) b".into(), 7, 42));
    }
}

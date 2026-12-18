use std::ffi::OsStr;

#[must_use]
pub fn new(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    clear_ambient_capabilities(&mut cmd);
    cmd
}

#[cfg(target_os = "linux")]
fn clear_ambient_capabilities(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt as _;
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(
                libc::PR_CAP_AMBIENT,
                libc::PR_CAP_AMBIENT_CLEAR_ALL as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            );
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
const fn clear_ambient_capabilities(_cmd: &mut std::process::Command) {}

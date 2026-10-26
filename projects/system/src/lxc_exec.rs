//! Privileged in-container exec for Proxmox LXC guests — the `pct exec` analogue
//! of the autofs `storage-apply` seam.
//!
//! Managing a Jellyfin (or any) deployment that lives in an LXC means running a
//! command *inside* the container: `apt-get install --only-upgrade jellyfin`,
//! `systemctl restart jellyfin`, etc. On Proxmox that is `pct exec <vmid> -- …`,
//! which needs root/pmxcfs access the non-root orca daemon does not have. Rather
//! than grant the daemon raw `pct` in sudoers (a broad, wildcard privilege), the
//! daemon shells `sudo -n <orca> admin lxc-exec` and the payload rides on stdin —
//! exactly the [`crate::autofs`] `run_privileged` / `execute_privileged` model,
//! so the sudoers grant stays scoped to one orca subcommand with no wildcard.
//!
//! **Defense in depth (root side).** The privileged executor never trusts the
//! op blindly: the target `vmid` must be numeric (it is a `u32`, so this is by
//! construction), `argv[0]` must be a bare name or an exact system path on
//! [`ALLOWED_COMMANDS`] — the small set the deployment-lifecycle tools actually
//! need, and its arguments pass a per-command check that refuses hook and
//! config-injection options and sensitive read paths.
//!
//! Runs **root-side only**, inside the `orca admin lxc-exec` helper behind the
//! `sudo -n` boundary. The daemon-side bridge is [`crate::autofs::run_privileged`]'s
//! sibling; plugins reach it through `plugin_toolkit`'s `lxc_exec` helper (which
//! spawns the same `sudo -n <orca> admin lxc-exec`), never this module directly.

use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::process::Command;

/// In-container work can be slow (`apt-get update && install`), but must stay
/// bounded so a hung `pct exec` never piles up in D-state and starves the host
/// watchdog. Five minutes covers a package upgrade with margin.
const LXC_EXEC_TIMEOUT: Duration = Duration::from_secs(300);

const LXC_UPDATE_TIMEOUT: Duration = Duration::from_secs(1800);

const LXC_DETACHED_MAX: Duration = Duration::from_secs(7200);

pub const LXC_EXEC_OUTPUT_CAP: usize = 1024 * 1024;

const LXC_EXEC_HELPER_GRACE: Duration = Duration::from_secs(30);

const LXC_CONTROL_TIMEOUT: Duration = Duration::from_secs(30);

const LXC_DRAIN_GRACE: Duration = Duration::from_secs(2);

const LXC_LOG_LINES: &str = "200";

const LXC_CHECKSUM_TIMEOUT: Duration = Duration::from_secs(1800);

const DUMP_ROOTS: &[&str] = &["/var/lib/vz/dump/", "/mnt/pve/"];

const ARCHIVE_SUFFIXES: &[&str] = &[".tar.zst", ".tar.gz", ".tar.lzo", ".tar"];

const PVE_LXC_CONF_DIR: &str = "/etc/pve/lxc";

const PVE_TASKS_ACTIVE: &str = "/var/log/pve/tasks/active";

const STALE_LOCK: &str = "snapshot-delete";

const VZDUMP_SNAPSHOT_PREFIX: &str = "vzdump";

/// Commands the seam permits as `argv[0]`, bare or under `COMMAND_DIRS`. Scoped
/// to the deployment-lifecycle verbs (package upgrade + service restart + a
/// couple of read-only probes). Extend deliberately — every entry widens what a
/// plugin can run as root inside a container.
pub const ALLOWED_COMMANDS: &[&str] = &[
    "apt-get",
    "apt",
    "dpkg",
    "dpkg-query",
    "systemctl",
    "true", // no-op used by capability preflights
    // Read-only diagnostics for in-guest monitoring (disk usage, file/log peeks).
    "df",
    "cat",
    "ls",
    "stat",
    "head",
    "tail",
    "apk",
    "update",
    "needrestart",
];

/// A single privileged in-container exec: run `argv` inside LXC `vmid`. Both
/// fields are supplied by the daemon; the root executor validates them before
/// acting. `argv[0]` is the program, the rest its arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LxcExecOp {
    /// Target Proxmox LXC vmid.
    pub vmid: u32,
    /// Command + args to run inside the container. `argv[0]` must be on
    /// [`ALLOWED_COMMANDS`].
    pub argv: Vec<String>,
    /// `run` waits for `argv`; `update` starts `updater`'s fixed recipe detached
    /// as a host transient unit (one per CT, `argv` empty); `status` / `log`
    /// read that unit's state / journal; `checksum` hashes one vzdump archive;
    /// `repair_vzdump` clears a stale `snapshot-delete` lock and its `vzdump`
    /// snapshot.
    #[serde(default)]
    pub mode: LxcExecMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updater: Option<LxcUpdater>,
}

/// In-guest updaters orca runs from a recipe it generates itself; the caller
/// names one and supplies no command text.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum LxcUpdater {
    Apt,
    Apk,
    Community,
}

const APT_RECIPE: &str = "export DEBIAN_FRONTEND=noninteractive; apt-get update -q && \
apt-get -y -q -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold dist-upgrade && \
apt-get -y -q autoremove";

const APK_RECIPE: &str = "apk update -q && apk upgrade";

fn recipe(updater: LxcUpdater) -> Vec<String> {
    match updater {
        LxcUpdater::Apt => vec!["/bin/sh".into(), "-c".into(), APT_RECIPE.into()],
        LxcUpdater::Apk => vec!["/bin/sh".into(), "-c".into(), APK_RECIPE.into()],
        LxcUpdater::Community => vec![COMMUNITY_UPDATER.into()],
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum LxcExecMode {
    #[default]
    Run,
    Update,
    Status,
    Log,
    Checksum,
    RepairVzdump,
}

/// Outcome of an [`LxcExecOp`]. Mirrors the autofs result shape (errors are
/// collected into the payload, not thrown across the `sudo` boundary): a
/// spawn/validation failure lands in `error` with `exit_code: None`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LxcExecResult {
    /// True when the command ran and exited zero.
    pub success: bool,
    /// Process exit code; `None` if it never ran (validation/spawn failure) or
    /// was killed by signal/timeout.
    pub exit_code: Option<i32>,
    /// Captured stdout, lossily decoded; exact bytes are in `stdout_b64`.
    pub stdout: String,
    /// Captured stderr, lossily decoded; exact bytes are in `stderr_b64`.
    pub stderr: String,
    /// Set when the op was refused or could not run; empty on a clean run.
    pub error: String,
    #[serde(default)]
    pub stdout_b64: String,
    #[serde(default)]
    pub stderr_b64: String,
    #[serde(default)]
    pub stdout_len: usize,
    #[serde(default)]
    pub stderr_len: usize,
    #[serde(default)]
    pub stdout_truncated: bool,
    #[serde(default)]
    pub stderr_truncated: bool,
    #[serde(default)]
    pub timed_out: bool,
}

impl LxcExecResult {
    fn refused(msg: impl Into<String>) -> Self {
        Self {
            error: msg.into(),
            ..Default::default()
        }
    }

    fn from_run(status: std::process::ExitStatus, stdout: Captured, stderr: Captured) -> Self {
        Self {
            success: status.success(),
            exit_code: status.code(),
            ..Self::partial(stdout, stderr)
        }
    }

    fn partial(stdout: Captured, stderr: Captured) -> Self {
        Self {
            success: false,
            exit_code: None,
            timed_out: false,
            stdout: String::from_utf8_lossy(&stdout.bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr.bytes).into_owned(),
            error: String::new(),
            stdout_b64: utils::encoding::base64_encode(&stdout.bytes),
            stderr_b64: utils::encoding::base64_encode(&stderr.bytes),
            stdout_len: stdout.bytes.len(),
            stderr_len: stderr.bytes.len(),
            stdout_truncated: stdout.truncated,
            stderr_truncated: stderr.truncated,
        }
    }
}

struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

type SharedCapture = std::sync::Arc<std::sync::Mutex<Captured>>;

fn shared_capture() -> SharedCapture {
    std::sync::Arc::new(std::sync::Mutex::new(Captured {
        bytes: Vec::new(),
        truncated: false,
    }))
}

async fn pump<R>(reader: Option<R>, cap: usize, into: SharedCapture) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let Some(mut reader) = reader else {
        return Ok(());
    };
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        let mut c = into.lock().unwrap_or_else(|e| e.into_inner());
        let room = cap.saturating_sub(c.bytes.len());
        c.bytes.extend_from_slice(&chunk[..n.min(room)]);
        c.truncated |= n > room;
    }
}

fn take(c: &SharedCapture) -> Captured {
    let mut c = c.lock().unwrap_or_else(|e| e.into_inner());
    Captured {
        bytes: std::mem::take(&mut c.bytes),
        truncated: c.truncated,
    }
}

async fn run_capped(mut cmd: Command, what: &str, timeout: Duration, cap: usize) -> LxcExecResult {
    let child = cmd
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return LxcExecResult::refused(format!("spawn {what}: {e}")),
    };
    let (out_buf, err_buf) = (shared_capture(), shared_capture());
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let mut readers = Box::pin(async {
        tokio::join!(
            pump(stdout, cap, out_buf.clone()),
            pump(stderr, cap, err_buf.clone()),
        )
    });
    let outcome =
        tokio::time::timeout(timeout, async { tokio::join!(&mut readers, child.wait()) }).await;
    match outcome {
        Ok(((Ok(()), Ok(())), Ok(status))) => {
            LxcExecResult::from_run(status, take(&out_buf), take(&err_buf))
        }
        Ok(((Err(e), _), _)) | Ok(((_, Err(e)), _)) => {
            LxcExecResult::refused(format!("read {what} output: {e}"))
        }
        Ok((_, Err(e))) => LxcExecResult::refused(format!("wait {what}: {e}")),
        Err(_) => {
            _ = child.start_kill();
            _ = tokio::time::timeout(LXC_DRAIN_GRACE, &mut readers).await;
            LxcExecResult {
                error: format!("{what} timed out after {}s — killed", timeout.as_secs()),
                timed_out: true,
                ..LxcExecResult::partial(take(&out_buf), take(&err_buf))
            }
        }
    }
}

const COMMAND_DIRS: &[&str] = &["/usr/bin/", "/bin/", "/usr/sbin/", "/sbin/"];

const APT_SUBCOMMANDS: &[&str] = &[
    "update",
    "upgrade",
    "install",
    "dist-upgrade",
    "full-upgrade",
    "autoremove",
    "remove",
    "purge",
    "clean",
    "autoclean",
    "list",
    "show",
    "policy",
];

const APT_DENIED_LONG: &[&str] = &["--option", "--config-file"];

const DPKG_READONLY_OPTIONS: &[&str] = &[
    "-l",
    "--list",
    "-L",
    "--listfiles",
    "-s",
    "--status",
    "-S",
    "--search",
    "-C",
    "--audit",
    "--get-selections",
    "--print-architecture",
    "--version",
];

const DPKG_DENIED_LONG: &[&str] = &[
    "--pre-invoke",
    "--post-invoke",
    "--root",
    "--admindir",
    "--instdir",
    "--force-script-chrootless",
];

const SYSTEMCTL_SUBCOMMANDS: &[&str] = &[
    "start",
    "stop",
    "restart",
    "reload",
    "try-restart",
    "reload-or-restart",
    "enable",
    "disable",
    "status",
    "is-active",
    "is-enabled",
    "is-failed",
    "show",
    "cat",
    "list-units",
    "list-unit-files",
    "list-timers",
    "daemon-reload",
    "cancel",
    "reset-failed",
];

const SYSTEMCTL_DENIED_LONG: &[&str] = &["--host", "--machine", "--root", "--image"];

const SYSTEMCTL_DENIED_SHORT: &[char] = &['H', 'M'];

const APK_SUBCOMMANDS: &[&str] = &["update", "upgrade"];

const APK_OPTIONS: &[&str] = &["-q", "--quiet", "--no-cache"];

const COMMUNITY_UPDATER: &str = "/usr/bin/update";

const SENSITIVE_PATHS: &[&str] = &[
    "/etc/shadow",
    "/etc/gshadow",
    "/etc/sudoers",
    "/root",
    "/proc",
];

fn resolve_command(prog: &str) -> Result<&'static str, String> {
    let found = if prog.contains('/') {
        ALLOWED_COMMANDS.iter().copied().find(|name| {
            COMMAND_DIRS
                .iter()
                .any(|dir| prog.strip_prefix(dir) == Some(name))
        })
    } else {
        ALLOWED_COMMANDS.iter().copied().find(|name| *name == prog)
    };
    found.ok_or_else(|| {
        format!(
            "refused command '{prog}': not on the lxc-exec allowlist ({})",
            ALLOWED_COMMANDS.join(", ")
        )
    })
}

fn long_name(arg: &str) -> &str {
    arg.split_once('=').map_or(arg, |(name, _)| name)
}

fn is_option(arg: &str) -> bool {
    arg.len() > 1 && arg.starts_with('-')
}

fn short_flags(arg: &str) -> Option<&str> {
    arg.strip_prefix('-')
        .filter(|rest| !rest.is_empty() && !rest.starts_with('-'))
}

fn refuse(cmd: &str, arg: &str) -> Result<(), String> {
    Err(format!("refused {cmd} argument '{arg}'"))
}

fn check_apt(cmd: &str, args: &[String]) -> Result<(), String> {
    let mut subcommand = false;
    for arg in args {
        if arg.contains("::") {
            return refuse(cmd, arg);
        }
        if let Some(flags) = short_flags(arg) {
            if flags.contains(['o', 'c']) {
                return refuse(cmd, arg);
            }
        } else if is_option(arg) {
            if APT_DENIED_LONG.contains(&long_name(arg)) {
                return refuse(cmd, arg);
            }
        } else if !subcommand {
            if !APT_SUBCOMMANDS.contains(&arg.as_str()) {
                return refuse(cmd, arg);
            }
            subcommand = true;
        } else if arg.contains('/') || arg.ends_with(".deb") {
            return refuse(cmd, arg);
        }
    }
    Ok(())
}

fn check_dpkg(args: &[String]) -> Result<(), String> {
    let mut action = false;
    for arg in args.iter().filter(|arg| is_option(arg)) {
        if DPKG_DENIED_LONG.contains(&long_name(arg))
            || !DPKG_READONLY_OPTIONS.contains(&arg.as_str())
        {
            return refuse("dpkg", arg);
        }
        action = true;
    }
    if action {
        Ok(())
    } else {
        Err("refused dpkg: only read-only query actions are allowed".to_string())
    }
}

fn check_dpkg_query(args: &[String]) -> Result<(), String> {
    match args
        .iter()
        .find(|arg| DPKG_DENIED_LONG.contains(&long_name(arg)))
    {
        Some(arg) => refuse("dpkg-query", arg),
        None => Ok(()),
    }
}

fn check_systemctl(args: &[String]) -> Result<(), String> {
    let mut subcommand = false;
    for arg in args {
        if let Some(flags) = short_flags(arg) {
            if flags.contains(SYSTEMCTL_DENIED_SHORT) {
                return refuse("systemctl", arg);
            }
        } else if is_option(arg) {
            if SYSTEMCTL_DENIED_LONG.contains(&long_name(arg)) {
                return refuse("systemctl", arg);
            }
        } else if !subcommand {
            if !SYSTEMCTL_SUBCOMMANDS.contains(&arg.as_str()) {
                return refuse("systemctl", arg);
            }
            subcommand = true;
        }
    }
    Ok(())
}

fn check_apk(args: &[String]) -> Result<(), String> {
    let mut subcommand = false;
    for arg in args {
        if is_option(arg) {
            if !APK_OPTIONS.contains(&arg.as_str()) {
                return refuse("apk", arg);
            }
        } else if subcommand || !APK_SUBCOMMANDS.contains(&arg.as_str()) {
            return refuse("apk", arg);
        } else {
            subcommand = true;
        }
    }
    if subcommand {
        Ok(())
    } else {
        Err("refused apk: needs update or upgrade".to_string())
    }
}

fn check_update(prog: &str, args: &[String]) -> Result<(), String> {
    if prog != COMMUNITY_UPDATER {
        return Err(format!(
            "refused command '{prog}': the updater runs only as {COMMUNITY_UPDATER}"
        ));
    }
    match args.first() {
        Some(arg) => refuse("update", arg),
        None => Ok(()),
    }
}

fn run_limit(op: &LxcExecOp) -> Duration {
    if op.mode == LxcExecMode::Update {
        return LXC_UPDATE_TIMEOUT;
    }
    match op.argv.first().map(|p| resolve_command(p)) {
        Some(Ok("apk" | "update")) => LXC_UPDATE_TIMEOUT,
        _ => LXC_EXEC_TIMEOUT,
    }
}

const NEEDRESTART_LIST: &[&str] = &["-b", "-r", "l"];

fn check_needrestart(args: &[String]) -> Result<(), String> {
    if args
        .iter()
        .map(String::as_str)
        .eq(NEEDRESTART_LIST.iter().copied())
    {
        Ok(())
    } else {
        Err(format!(
            "refused needrestart: only `needrestart {}` (list, restart nothing)",
            NEEDRESTART_LIST.join(" ")
        ))
    }
}

fn exec_timeout(op: &LxcExecOp) -> Duration {
    match op.mode {
        LxcExecMode::Run => run_limit(op),
        LxcExecMode::Checksum => LXC_CHECKSUM_TIMEOUT,
        _ => LXC_CONTROL_TIMEOUT,
    }
}

/// How long a caller must wait for the root helper to answer `op`, including
/// the helper's own grace.
pub fn helper_deadline(op: &LxcExecOp) -> Duration {
    exec_timeout(op) + LXC_EXEC_HELPER_GRACE
}

fn owns_ct(conf_dir: &std::path::Path, vmid: u32) -> bool {
    conf_dir.join(format!("{vmid}.conf")).is_file()
}

fn not_local(vmid: u32) -> String {
    format!("CT {vmid} is not on this Proxmox node ({PVE_LXC_CONF_DIR}/{vmid}.conf is absent)")
}

pub fn unit_name(vmid: u32) -> String {
    format!("orca-lxc-exec-{vmid}.service")
}

fn is_sensitive_path(path: &str) -> bool {
    path.split('/').any(|seg| seg == ".." || seg == ".ssh")
        || SENSITIVE_PATHS.iter().any(|p| {
            path.strip_prefix(p)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '.', '-']))
        })
        || (path.starts_with("/etc/ssh/") && path.contains("_key") && !path.ends_with(".pub"))
}

fn check_read(cmd: &str, args: &[String]) -> Result<(), String> {
    let path = args.iter().find(|arg| {
        !is_option(arg)
            && arg.as_str() != "--"
            && arg.parse::<u64>().is_err()
            && (!arg.starts_with('/') || is_sensitive_path(arg))
    });
    match path {
        Some(arg) => Err(format!(
            "refused {cmd} path '{arg}': must be absolute and not sensitive"
        )),
        None => Ok(()),
    }
}

/// Validate an op against the allowlist without running it. Exposed so the
/// daemon-side bridge (and tests) can reject early with the same rule the root
/// executor enforces.
pub fn validate(op: &LxcExecOp) -> Result<(), String> {
    let prog = op
        .argv
        .first()
        .ok_or_else(|| "empty argv: no command to run".to_string())?;
    let cmd = resolve_command(prog)?;
    let args = &op.argv[1..];
    match cmd {
        "apt-get" | "apt" => check_apt(cmd, args),
        "dpkg" => check_dpkg(args),
        "dpkg-query" => check_dpkg_query(args),
        "systemctl" => check_systemctl(args),
        "cat" | "head" | "tail" => check_read(cmd, args),
        "apk" => check_apk(args),
        "update" => check_update(prog, args),
        "needrestart" => check_needrestart(args),
        _ => Ok(()),
    }
}

/// Daemon-side bridge to the root helper: spawn `sudo -n <self> admin lxc-exec`
/// and pipe the op as JSON on stdin, returning the parsed [`LxcExecResult`]. The
/// non-root daemon can't run `pct` itself, so it rides the same scoped sudoers
/// grant `orca admin lxc-exec` exposes — the sibling of [`crate::autofs::run_privileged`].
/// A spawn/parse failure surfaces in the result's `error` rather than a panic.
pub async fn run_privileged_lxc(op: &LxcExecOp) -> LxcExecResult {
    use tokio::io::AsyncWriteExt;

    if let Err(e) = validate_mode(op) {
        return LxcExecResult::refused(e);
    }

    let exe = match utils::path::privileged_exe() {
        Ok(p) => p,
        Err(e) => return LxcExecResult::refused(format!("resolve orca binary: {e}")),
    };
    let payload = match serde_json::to_vec(op) {
        Ok(v) => v,
        Err(e) => return LxcExecResult::refused(format!("serialize op: {e}")),
    };

    let mut child = match Command::new("sudo")
        .arg("-n")
        .arg(&exe)
        .args(["admin", "lxc-exec"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return LxcExecResult::refused(format!("spawn sudo helper: {e}")),
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _written = stdin.write_all(&payload).await;
        let _shut = stdin.shutdown().await;
    }

    let limit = helper_deadline(op);
    let waited = tokio::time::timeout(limit, child.wait_with_output()).await;
    let Ok(waited) = waited else {
        return LxcExecResult::refused(format!(
            "lxc-exec helper did not finish within {}s",
            limit.as_secs()
        ));
    };
    match waited {
        Ok(out) if out.status.success() => {
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
                LxcExecResult::refused(format!(
                    "parse helper output: {e}: {}",
                    String::from_utf8_lossy(&out.stdout).trim()
                ))
            })
        }
        Ok(out) => LxcExecResult::refused(format!(
            "helper exit {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => LxcExecResult::refused(format!("run sudo helper: {e}")),
    }
}

/// Execute a validated [`LxcExecOp`] as root via `pct exec`. Called only from the
/// `orca admin lxc-exec` CLI path (behind `sudo -n`). Validates the command
/// allowlist, then runs `pct exec <vmid> -- <argv>` with a bounded timeout,
/// capturing stdout/stderr. Never panics — every failure is returned in the
/// result so the daemon sees a structured outcome across the `sudo` boundary.
pub async fn execute_privileged_lxc(op: LxcExecOp) -> LxcExecResult {
    if let Err(e) = validate_mode(&op) {
        return LxcExecResult::refused(e);
    }
    if op.mode != LxcExecMode::Checksum && !owns_ct(std::path::Path::new(PVE_LXC_CONF_DIR), op.vmid)
    {
        return LxcExecResult::refused(not_local(op.vmid));
    }
    let unit = unit_name(op.vmid);
    match op.mode {
        LxcExecMode::Run => {
            let mut cmd = Command::new("pct");
            cmd.args(pct_exec_argv(&op));
            run_capped(cmd, "pct exec", exec_timeout(&op), LXC_EXEC_OUTPUT_CAP).await
        }
        LxcExecMode::Update => start_detached(&op).await,
        LxcExecMode::Status => {
            let mut args = vec!["show"];
            for p in STATUS_PROPS {
                args.extend(["-p", p]);
            }
            args.push(&unit);
            control(&args).await
        }
        LxcExecMode::Log => unit_log(op.vmid).await,
        LxcExecMode::Checksum => archive_checksum(&op.argv[0]).await,
        LxcExecMode::RepairVzdump => repair_vzdump(op.vmid).await,
    }
}

const STATUS_PROPS: &[&str] = &[
    "ActiveState",
    "SubState",
    "Result",
    "ExecMainStatus",
    "InvocationID",
];

fn pct_exec_argv(op: &LxcExecOp) -> Vec<String> {
    let mut argv = vec!["exec".to_string(), op.vmid.to_string(), "--".to_string()];
    argv.extend(op.argv.iter().cloned());
    argv
}

async fn control(args: &[&str]) -> LxcExecResult {
    let mut cmd = Command::new("systemctl");
    cmd.args(args);
    run_capped(cmd, "systemctl", LXC_CONTROL_TIMEOUT, LXC_EXEC_OUTPUT_CAP).await
}

fn unit_prop<'a>(show: &'a str, key: &str) -> &'a str {
    show.lines()
        .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
        .unwrap_or_default()
}

fn start_blocker(show: &str) -> Option<String> {
    match (unit_prop(show, "ActiveState"), unit_prop(show, "SubState")) {
        ("inactive" | "failed" | "", _) | ("active", "exited") => None,
        (active, sub) => Some(format!("a detached exec is already {active} ({sub})")),
    }
}

fn validate_mode(op: &LxcExecOp) -> Result<(), String> {
    match (op.mode, op.updater) {
        (LxcExecMode::Run, None) => validate(op),
        (LxcExecMode::Update, Some(_)) if op.argv.is_empty() => Ok(()),
        (LxcExecMode::Update, Some(_)) => {
            Err("refused update: the recipe is orca's; argv must be empty".to_string())
        }
        (LxcExecMode::Update, None) => Err("refused update: no updater named".to_string()),
        (LxcExecMode::Status | LxcExecMode::Log | LxcExecMode::RepairVzdump, None)
            if op.argv.is_empty() =>
        {
            Ok(())
        }
        (LxcExecMode::Checksum, None) => match op.argv.as_slice() {
            [archive] => check_archive(op.vmid, archive),
            _ => Err("refused checksum: argv is exactly one archive path".to_string()),
        },
        (mode, _) => Err(format!(
            "refused {mode:?}: takes neither argv nor an updater"
        )),
    }
}

fn archive_name_ok(vmid: u32, name: &str) -> bool {
    let Some(rest) = name.strip_prefix(&format!("vzdump-lxc-{vmid}-")) else {
        return false;
    };
    ARCHIVE_SUFFIXES.iter().any(|suffix| {
        rest.strip_suffix(suffix).is_some_and(|stamp| {
            !stamp.is_empty()
                && stamp
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'_' || b == b'-')
        })
    })
}

fn archive_dir_ok(dir: &str) -> bool {
    if dir == "/var/lib/vz/dump" {
        return true;
    }
    dir.strip_prefix("/mnt/pve/")
        .and_then(|rest| rest.strip_suffix("/dump"))
        .is_some_and(|storage| {
            !storage.is_empty()
                && storage
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                && !storage.starts_with('.')
        })
}

fn check_archive(vmid: u32, path: &str) -> Result<(), String> {
    let refuse = || {
        Err(format!(
            "refused checksum of '{path}': not a vzdump archive of CT {vmid} under {}",
            DUMP_ROOTS.join(" or ")
        ))
    };
    let Some((dir, name)) = path.rsplit_once('/') else {
        return refuse();
    };
    if archive_dir_ok(dir) && archive_name_ok(vmid, name) {
        Ok(())
    } else {
        refuse()
    }
}

async fn archive_checksum(path: &str) -> LxcExecResult {
    let real = match tokio::fs::canonicalize(path).await {
        Ok(p) => p,
        Err(e) => return LxcExecResult::refused(format!("resolve {path}: {e}")),
    };
    if real.to_str() != Some(path) {
        return LxcExecResult::refused(format!("{path} resolves elsewhere; refusing"));
    }
    let mut cmd = Command::new("sha256sum");
    cmd.args(["--", path]);
    run_capped(cmd, "sha256sum", LXC_CHECKSUM_TIMEOUT, LXC_EXEC_OUTPUT_CAP).await
}

struct ConfView {
    lock: Option<String>,
    snapshots: Vec<(String, Option<String>)>,
}

fn parse_conf(conf: &str) -> ConfView {
    let mut view = ConfView {
        lock: None,
        snapshots: Vec::new(),
    };
    for line in conf.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            view.snapshots.push((name.to_string(), None));
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match (key.trim(), view.snapshots.last_mut()) {
            ("lock", None) => view.lock = Some(value.to_string()),
            ("snapstate", Some(snap)) => snap.1 = Some(value.to_string()),
            _ => {}
        }
    }
    view
}

fn snapshot_name_ok(name: &str) -> bool {
    name.starts_with(VZDUMP_SNAPSHOT_PREFIX)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn stale_vzdump_snapshots(conf: &str) -> Result<Vec<String>, String> {
    let view = parse_conf(conf);
    match view.lock.as_deref() {
        Some(STALE_LOCK) => {}
        Some(other) => {
            return Err(format!(
                "refused repair: the CT lock is '{other}'; only a stale '{STALE_LOCK}' lock is repaired"
            ));
        }
        None => return Err("refused repair: the CT is not locked".to_string()),
    }
    let names: Vec<String> = view
        .snapshots
        .iter()
        .filter(|(name, state)| snapshot_name_ok(name) && state.as_deref() == Some("delete"))
        .map(|(name, _)| name.clone())
        .collect();
    if names.is_empty() {
        return Err(format!(
            "refused repair: no '{VZDUMP_SNAPSHOT_PREFIX}*' snapshot is mid-delete; the '{STALE_LOCK}' lock is not a vzdump's"
        ));
    }
    Ok(names)
}

fn vzdump_active(active: &str, vmid: u32) -> bool {
    let marker = format!(":vzdump:{vmid}:");
    active.lines().any(|l| l.contains(&marker))
}

async fn repair_vzdump(vmid: u32) -> LxcExecResult {
    let conf_path = format!("{PVE_LXC_CONF_DIR}/{vmid}.conf");
    let conf = match tokio::fs::read_to_string(&conf_path).await {
        Ok(c) => c,
        Err(e) => return LxcExecResult::refused(format!("read {conf_path}: {e}")),
    };
    let names = match stale_vzdump_snapshots(&conf) {
        Ok(n) => n,
        Err(e) => return LxcExecResult::refused(e),
    };
    match tokio::fs::read_to_string(PVE_TASKS_ACTIVE).await {
        Ok(active) if vzdump_active(&active, vmid) => {
            return LxcExecResult::refused(format!(
                "refused repair: a vzdump task for CT {vmid} is running"
            ));
        }
        Ok(_) => {}
        Err(e) => {
            return LxcExecResult::refused(format!(
                "refused repair: cannot read {PVE_TASKS_ACTIVE} to prove no vzdump runs: {e}"
            ));
        }
    }
    let mut report = String::new();
    for name in &names {
        let mut cmd = Command::new("pct");
        cmd.args(["delsnapshot", &vmid.to_string(), name, "--force", "1"]);
        let res = run_capped(
            cmd,
            "pct delsnapshot",
            LXC_CONTROL_TIMEOUT,
            LXC_EXEC_OUTPUT_CAP,
        )
        .await;
        if !res.success {
            return res;
        }
        report.push_str(&format!("deleted snapshot {name}\n"));
    }
    let still_locked = tokio::fs::read_to_string(&conf_path)
        .await
        .map(|c| parse_conf(&c).lock.is_some())
        .unwrap_or(true);
    if still_locked {
        let mut cmd = Command::new("pct");
        cmd.args(["unlock", &vmid.to_string()]);
        let res = run_capped(cmd, "pct unlock", LXC_CONTROL_TIMEOUT, LXC_EXEC_OUTPUT_CAP).await;
        if !res.success {
            return res;
        }
        report.push_str("unlocked\n");
    }
    let mut ok = LxcExecResult::partial(
        Captured {
            bytes: report.into_bytes(),
            truncated: false,
        },
        Captured {
            bytes: Vec::new(),
            truncated: false,
        },
    );
    ok.success = true;
    ok.exit_code = Some(0);
    ok
}

fn start_argv(op: &LxcExecOp) -> Vec<String> {
    let mut argv = vec![
        format!("--unit={}", unit_name(op.vmid)),
        "--property=RemainAfterExit=yes".to_string(),
        format!("--property=RuntimeMaxSec={}", LXC_DETACHED_MAX.as_secs()),
        "--quiet".to_string(),
        "--".to_string(),
        "pct".to_string(),
        "exec".to_string(),
        op.vmid.to_string(),
        "--".to_string(),
    ];
    argv.extend(op.updater.map(recipe).unwrap_or_default());
    argv
}

async fn start_detached(op: &LxcExecOp) -> LxcExecResult {
    let unit = unit_name(op.vmid);
    let show = control(&["show", "-p", "ActiveState", "-p", "SubState", &unit]).await;
    if !show.success {
        return show;
    }
    if let Some(why) = start_blocker(&show.stdout) {
        return LxcExecResult::refused(format!("CT {}: {why}; not starting another", op.vmid));
    }
    _ = control(&["stop", &unit]).await;
    _ = control(&["reset-failed", &unit]).await;
    let mut cmd = Command::new("systemd-run");
    cmd.args(start_argv(op));
    run_capped(cmd, "systemd-run", LXC_CONTROL_TIMEOUT, LXC_EXEC_OUTPUT_CAP).await
}

async fn unit_log(vmid: u32) -> LxcExecResult {
    let unit = unit_name(vmid);
    let show = control(&["show", "-p", "InvocationID", "--value", &unit]).await;
    let id = show.stdout.trim();
    if !show.success || id.is_empty() {
        return LxcExecResult::refused(format!("CT {vmid}: no detached exec has run"));
    }
    let filter = format!("_SYSTEMD_INVOCATION_ID={id}");
    let mut cmd = Command::new("journalctl");
    cmd.args(["--no-pager", "-o", "cat", "-n", LXC_LOG_LINES, &filter]);
    run_capped(cmd, "journalctl", LXC_CONTROL_TIMEOUT, LXC_EXEC_OUTPUT_CAP).await
}

// ── File push (write_file) ────────────────────────────────────────────────────
//
// `write_file` deliberately does NOT ride the exec allowlist: routing file bytes
// through `pct exec` would force allowlisting a shell/`tee`/`dd` and blow the
// scoped seam wide open. Instead this is a separate, confined `pct push` op —
// the daemon hands over `{vmid, path, contents, mode?, owner?}` and the root side
// materializes a host temp file *it alone names* (O_EXCL, 0600, in a root-owned
// state dir), pushes it into the guest, and always unlinks it.

/// Hard cap on pushed file size. A config/secret file is small; a multi-MiB cap
/// keeps a buggy or hostile caller from spilling the host temp dir. Reject over.
const LXC_PUSH_MAX_BYTES: usize = 8 * 1024 * 1024;

/// `pct push` is a local file copy into the container rootfs — fast, but bounded
/// so a wedged push never piles up in D-state.
const LXC_PUSH_TIMEOUT: Duration = Duration::from_secs(60);

/// A single privileged file push: write `contents` to `path` inside LXC `vmid`,
/// applying `mode`/`owner` natively via `pct push`. Supplied by the daemon; the
/// root executor validates before acting. `contents` is redacted from `Debug` so
/// a secret payload never lands in a log line or `{:?}` error.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LxcPushOp {
    /// Target Proxmox LXC vmid.
    pub vmid: u32,
    /// Absolute destination path inside the container.
    pub path: String,
    /// File contents. May carry a secret — redacted from `Debug`.
    pub contents: Vec<u8>,
    /// POSIX mode as an octal string (e.g. `"0640"`). `None` → guest default.
    pub mode: Option<String>,
    /// Owner as `user` or `user:group`. `None` → guest default (root).
    pub owner: Option<String>,
}

impl std::fmt::Debug for LxcPushOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LxcPushOp")
            .field("vmid", &self.vmid)
            .field("path", &self.path)
            .field("contents", &format!("<{} bytes>", self.contents.len()))
            .field("mode", &self.mode)
            .field("owner", &self.owner)
            .finish()
    }
}

/// Outcome of an [`LxcPushOp`]. Errors are collected into the payload (not thrown
/// across the `sudo` boundary), mirroring [`LxcExecResult`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LxcPushResult {
    /// True when the file was written into the container.
    pub ok: bool,
    /// Set when the op was refused or `pct push` failed; empty on success.
    pub error: String,
}

impl LxcPushResult {
    fn ok() -> Self {
        Self {
            ok: true,
            error: String::new(),
        }
    }
    fn refused(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: msg.into(),
        }
    }
}

const PUSH_ALLOWED_PREFIXES: &[&str] = &["/etc/", "/opt/", "/srv/", "/var/lib/"];

const PUSH_ALLOWED_FILES: &[&str] = &["/.pxarexclude", "/run/orca-update-backup.json"];

const PUSH_DENIED_PREFIXES: &[&str] = &[
    "/etc/passwd",
    "/etc/group",
    "/etc/pam.d/",
    "/etc/security/",
    "/etc/ld.so.",
    "/etc/profile",
    "/etc/bash.bashrc",
    "/etc/environment",
    "/etc/cron",
    "/etc/apt/",
    "/etc/apk/",
    "/etc/yum.repos.d/",
    "/etc/zypp/",
    "/etc/sudoers",
    "/etc/dpkg/",
    "/etc/ssh/",
    "/etc/init.d/",
    "/etc/rc",
    "/etc/update-motd.d/",
];

/// Split an `owner` string into `(--user, --group?)` arguments. `"u:g"` →
/// `("u", Some("g"))`, `"u"` → `("u", None)`; empty/`None`/blank → `None` (apply
/// no ownership). Pure so it is unit-testable without a push.
fn split_owner(owner: Option<&str>) -> Option<(String, Option<String>)> {
    let raw = owner?.trim();
    if raw.is_empty() {
        return None;
    }
    match raw.split_once(':') {
        Some((u, g)) if !g.trim().is_empty() => {
            Some((u.trim().to_string(), Some(g.trim().to_string())))
        }
        Some((u, _)) => Some((u.trim().to_string(), None)),
        None => Some((raw.to_string(), None)),
    }
}

/// Validate a guest destination path: must be absolute and carry no `..`
/// component (a traversal segment could escape the intended target). The path is
/// the *guest-side* destination `pct push` writes to; keep it well-formed. Pure.
fn validate_push_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/') {
        return Err(format!("guest path '{path}' is not absolute"));
    }
    if path.split('/').any(|seg| seg == "..") {
        return Err(format!("guest path '{path}' contains a '..' component"));
    }
    if !PUSH_ALLOWED_PREFIXES.iter().any(|p| path.starts_with(p))
        && !PUSH_ALLOWED_FILES.contains(&path)
    {
        return Err(format!(
            "guest path '{path}' is outside the lxc-push allowlist ({})",
            PUSH_ALLOWED_PREFIXES.join(", ")
        ));
    }
    if is_sensitive_path(path) || PUSH_DENIED_PREFIXES.iter().any(|p| path.starts_with(p)) {
        return Err(format!("guest path '{path}' is a protected location"));
    }
    Ok(())
}

const KNOWN_UNIT_PUSHES: &[(&str, &str)] = &[(
    "/etc/systemd/system/container-getty@.service.d/autologin.conf",
    "[Service]\nExecStart=\nExecStart=-/sbin/agetty --autologin root --noclear --keep-baud tty%I 115200,38400,9600 $TERM\n",
)];

const UNIT_EXTENSIONS: &[&str] = &[
    ".service",
    ".timer",
    ".socket",
    ".path",
    ".mount",
    ".automount",
    ".swap",
    ".target",
    ".slice",
    ".scope",
];

const UNIT_DIR_SUFFIXES: &[&str] = &[".d", ".wants", ".requires"];

fn is_unit_segment(seg: &str) -> bool {
    let seg = seg.to_ascii_lowercase();
    let base = UNIT_DIR_SUFFIXES
        .iter()
        .find_map(|d| seg.strip_suffix(d))
        .unwrap_or(&seg);
    UNIT_EXTENSIONS.iter().any(|e| base.ends_with(e))
}

fn is_unit_config_path(path: &str) -> bool {
    path.split('/')
        .any(|seg| seg.eq_ignore_ascii_case("systemd") || is_unit_segment(seg))
}

/// systemd unit files and drop-ins run commands as root, and `systemctl start`
/// is on the exec allowlist: pushing one would bypass that allowlist. Only the
/// exact known files are pushable; anything else under a systemd directory or
/// named like a unit is refused whatever it contains.
fn validate_push_contents(path: &str, contents: &[u8]) -> Result<(), String> {
    if !is_unit_config_path(path) {
        return Ok(());
    }
    if KNOWN_UNIT_PUSHES
        .iter()
        .any(|(known, body)| *known == path && body.as_bytes() == contents)
    {
        return Ok(());
    }
    Err(format!(
        "guest path '{path}' is a systemd unit or drop-in; only orca's known files, byte for byte, may be pushed"
    ))
}

fn validate_push(op: &LxcPushOp) -> Result<(), String> {
    validate_push_path(&op.path)?;
    validate_push_contents(&op.path, &op.contents)
}

/// Root-owned directory for host temp files staged before `pct push`. Under
/// orca's own state dir (never /tmp — /tmp is RAM-backed/world-writable on some
/// hosts), created 0700 so only root can see staged content.
fn push_staging_dir() -> Result<std::path::PathBuf, String> {
    let dir = contract::config::paths::state_dir()
        .map_err(|e| format!("resolve orca state dir: {e}"))?
        .join("lxc-push");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create staging dir: {e}"))?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .map_err(|e| format!("chmod staging dir: {e}"))?;
    Ok(dir)
}

/// Removes its path on drop so an early return still unlinks the host temp file.
struct TempFileGuard(std::path::PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0) {
            tracing::warn!(path = %self.0.display(), error = %e, "unlink lxc-push host temp");
        }
    }
}

/// Daemon-side bridge: spawn `sudo -n <self> admin lxc-push` and pipe the op as
/// JSON on stdin, returning the parsed [`LxcPushResult`]. Exact sibling of
/// [`run_privileged_lxc`]; a spawn/parse failure surfaces in `error`, never a
/// panic. The op's `contents` ride stdin, never argv or a log line.
pub async fn run_privileged_lxc_push(op: &LxcPushOp) -> LxcPushResult {
    use tokio::io::AsyncWriteExt;

    if let Err(e) = validate_push(op) {
        return LxcPushResult::refused(e);
    }

    let exe = match utils::path::privileged_exe() {
        Ok(p) => p,
        Err(e) => return LxcPushResult::refused(format!("resolve orca binary: {e}")),
    };
    let payload = match serde_json::to_vec(op) {
        Ok(v) => v,
        Err(e) => return LxcPushResult::refused(format!("serialize op: {e}")),
    };

    let mut child = match Command::new("sudo")
        .arg("-n")
        .arg(&exe)
        .args(["admin", "lxc-push"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return LxcPushResult::refused(format!("spawn sudo helper: {e}")),
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _written = stdin.write_all(&payload).await;
        let _shut = stdin.shutdown().await;
    }

    match child.wait_with_output().await {
        Ok(out) if out.status.success() => {
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
                LxcPushResult::refused(format!(
                    "parse helper output: {e}: {}",
                    String::from_utf8_lossy(&out.stdout).trim()
                ))
            })
        }
        Ok(out) => LxcPushResult::refused(format!(
            "helper exit {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => LxcPushResult::refused(format!("run sudo helper: {e}")),
    }
}

fn path_components(path: &str) -> Vec<String> {
    let mut acc = String::new();
    path.split('/')
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            acc.push('/');
            acc.push_str(seg);
            acc.clone()
        })
        .collect()
}

fn names_a_symlink(stat_out: &str) -> Option<&str> {
    stat_out
        .lines()
        .find_map(|l| l.strip_suffix("|symbolic link"))
}

async fn guest_path_symlink(vmid: u32, path: &str) -> Option<String> {
    let mut argv = vec![
        "exec".to_string(),
        vmid.to_string(),
        "--".to_string(),
        "stat".to_string(),
        "-c".to_string(),
        "%n|%F".to_string(),
        "--".to_string(),
    ];
    argv.extend(path_components(path));
    let probe = Command::new("pct")
        .args(&argv)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output();
    match tokio::time::timeout(LXC_PUSH_TIMEOUT, probe).await {
        Ok(Ok(out)) => names_a_symlink(&String::from_utf8_lossy(&out.stdout)).map(str::to_string),
        _ => Some(path.to_string()),
    }
}

/// Execute an [`LxcPushOp`] as root via `pct push`. Called only from the
/// `orca admin lxc-push` CLI path (behind `sudo -n`). SAFETY-CRITICAL: the host
/// staging path is chosen entirely root-side (O_EXCL + 0600 in a root-owned dir),
/// never caller-supplied — a predictable/influenced host path would be a root
/// arbitrary-write/TOCTOU vector. The temp file is always unlinked. Never panics.
pub async fn execute_privileged_lxc_push(op: LxcPushOp) -> LxcPushResult {
    if let Err(e) = validate_push(&op) {
        return LxcPushResult::refused(e);
    }
    if op.contents.len() > LXC_PUSH_MAX_BYTES {
        return LxcPushResult::refused(format!(
            "contents {} bytes exceeds the {LXC_PUSH_MAX_BYTES}-byte push cap",
            op.contents.len()
        ));
    }

    if !owns_ct(std::path::Path::new(PVE_LXC_CONF_DIR), op.vmid) {
        return LxcPushResult::refused(not_local(op.vmid));
    }

    if let Some(link) = guest_path_symlink(op.vmid, &op.path).await {
        return LxcPushResult::refused(format!(
            "guest path '{}': '{link}' is a symlink or could not be checked; refusing to follow it",
            op.path
        ));
    }

    let dir = match push_staging_dir() {
        Ok(d) => d,
        Err(e) => return LxcPushResult::refused(e),
    };

    // Root-chosen host temp path: unpredictable name, created O_EXCL so we never
    // follow or clobber a pre-existing path, mode 0600 so only root can read it.
    let name = format!(
        "push-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let host_tmp = dir.join(name);

    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut f = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&host_tmp)
        {
            Ok(f) => f,
            Err(e) => return LxcPushResult::refused(format!("create host temp file: {e}")),
        };
        // Guard is armed the moment the file exists, so every path below unlinks it.
        let _guard = TempFileGuard(host_tmp.clone());
        if let Err(e) = f.write_all(&op.contents).and_then(|()| f.flush()) {
            return LxcPushResult::refused(format!("write host temp file: {e}"));
        }
        drop(f);

        let mut argv: Vec<String> = vec![
            "push".to_string(),
            op.vmid.to_string(),
            host_tmp.to_string_lossy().into_owned(),
            op.path.clone(),
        ];
        if let Some(mode) = op.mode.as_deref().filter(|m| !m.trim().is_empty()) {
            argv.push("--perms".to_string());
            argv.push(mode.trim().to_string());
        }
        if let Some((user, group)) = split_owner(op.owner.as_deref()) {
            argv.push("--user".to_string());
            argv.push(user);
            if let Some(group) = group {
                argv.push("--group".to_string());
                argv.push(group);
            }
        }

        let child = Command::new("pct")
            .args(&argv)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn();
        let child = match child {
            Ok(c) => c,
            Err(e) => return LxcPushResult::refused(format!("spawn pct: {e}")),
        };

        match tokio::time::timeout(LXC_PUSH_TIMEOUT, child.wait_with_output()).await {
            Ok(Ok(out)) if out.status.success() => LxcPushResult::ok(),
            Ok(Ok(out)) => LxcPushResult::refused(format!(
                "pct push exit {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Ok(Err(e)) => LxcPushResult::refused(format!("wait pct: {e}")),
            Err(_) => LxcPushResult::refused(format!(
                "pct push timed out after {}s — killed",
                LXC_PUSH_TIMEOUT.as_secs()
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[tokio::test]
    async fn output_is_returned_byte_exact() {
        let r = run_capped(
            sh(r"printf '  a\377b\n\n'; printf 'e \n' >&2; exit 3"),
            "sh",
            Duration::from_secs(10),
            LXC_EXEC_OUTPUT_CAP,
        )
        .await;
        assert_eq!(r.exit_code, Some(3), "{r:?}");
        let out = utils::encoding::base64_decode(&r.stdout_b64).unwrap();
        assert_eq!(out, b"  a\xffb\n\n");
        assert_eq!(r.stdout_len, out.len());
        assert_eq!(
            utils::encoding::base64_decode(&r.stderr_b64).unwrap(),
            b"e \n"
        );
        assert!(!r.stdout_truncated && !r.stderr_truncated);
        assert_eq!(r.stderr, "e \n");
    }

    #[tokio::test]
    async fn output_is_capped_and_flagged() {
        let r = run_capped(
            sh("head -c 5000 /dev/zero; head -c 10 /dev/zero >&2"),
            "sh",
            Duration::from_secs(10),
            1024,
        )
        .await;
        assert!(r.success, "{r:?}");
        assert_eq!(r.stdout_len, 1024);
        assert!(r.stdout_truncated);
        assert_eq!(r.stderr_len, 10);
        assert!(!r.stderr_truncated);
    }

    #[tokio::test]
    async fn a_timeout_kills_the_child() {
        let started = std::time::Instant::now();
        let r = run_capped(sh("sleep 30"), "sh", Duration::from_millis(200), 1024).await;
        assert!(r.error.contains("timed out"), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn dropping_the_call_kills_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("done");
        let script = format!("sleep 1; touch {}", marker.display());
        let call = run_capped(sh(&script), "sh", Duration::from_secs(10), 1024);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), call)
                .await
                .is_err()
        );
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!marker.exists());
    }

    #[test]
    fn allowlist_accepts_bare_and_absolute() {
        assert!(
            validate(&LxcExecOp {
                mode: LxcExecMode::Run,
                updater: None,
                vmid: 113,
                argv: vec!["apt-get".into(), "update".into()],
            })
            .is_ok()
        );
        assert!(
            validate(&LxcExecOp {
                mode: LxcExecMode::Run,
                updater: None,
                vmid: 113,
                argv: vec![
                    "/usr/bin/systemctl".into(),
                    "restart".into(),
                    "jellyfin".into()
                ],
            })
            .is_ok()
        );
    }

    #[test]
    fn allowlist_accepts_readonly_diagnostics() {
        // Read-only probes added to unblock in-guest disk/log monitoring.
        for cmd in ["df", "cat", "ls", "stat", "head", "tail"] {
            assert!(
                validate(&LxcExecOp {
                    mode: LxcExecMode::Run,
                    updater: None,
                    vmid: 100,
                    argv: vec![cmd.into(), "/etc/os-release".into()],
                })
                .is_ok(),
                "{cmd} should be allowlisted"
            );
        }
        // A clearly-destructive command stays rejected.
        assert!(
            validate(&LxcExecOp {
                mode: LxcExecMode::Run,
                updater: None,
                vmid: 100,
                argv: vec!["rm".into(), "-rf".into(), "/".into()],
            })
            .is_err()
        );
    }

    #[test]
    fn allowlist_rejects_arbitrary_and_empty() {
        let err = validate(&LxcExecOp {
            mode: LxcExecMode::Run,
            updater: None,
            vmid: 113,
            argv: vec!["/bin/sh".into(), "-c".into(), "rm -rf /".into()],
        })
        .unwrap_err();
        assert!(err.contains("not on the lxc-exec allowlist"), "{err}");

        let err = validate(&LxcExecOp {
            mode: LxcExecMode::Run,
            updater: None,
            vmid: 113,
            argv: vec![],
        })
        .unwrap_err();
        assert!(err.contains("empty argv"), "{err}");
    }

    fn check(argv: &[&str]) -> Result<(), String> {
        validate(&LxcExecOp {
            mode: LxcExecMode::Run,
            updater: None,
            vmid: 100,
            argv: argv.iter().map(|s| s.to_string()).collect(),
        })
    }

    #[test]
    fn legit_callers_still_pass() {
        for argv in [
            &["apt-get", "update"][..],
            &[
                "apt-get",
                "install",
                "-y",
                "--only-upgrade",
                "jellyfin",
                "jellyfin-server",
            ],
            &["apt-get", "upgrade", "-y"],
            &["systemctl", "restart", "jellyfin"],
            &[
                "systemctl",
                "stop",
                "--job-mode=fail",
                "orca-guest-update.service",
            ],
            &["systemctl", "show", "-p", "ActiveState", "x.service"],
            &["systemctl", "daemon-reload"],
            &["head", "-c", "65536", "--", "/etc/os-release"],
            &["tail", "-n", "50", "/var/log/syslog"],
            &["stat", "-L", "-c", "%F|%s", "--", "/etc/inittab"],
            &["dpkg-query", "-W", "jellyfin"],
            &["dpkg", "-l"],
            &["/usr/bin/systemctl", "restart", "jellyfin"],
            &["/bin/cat", "/etc/hostname"],
            &["true"],
        ] {
            assert!(check(argv).is_ok(), "{argv:?}: {:?}", check(argv));
        }
    }

    #[test]
    fn argv0_must_be_exact_system_path() {
        assert!(check(&["/tmp/apt-get", "update"]).is_err());
        assert!(check(&["/usr/local/bin/cat", "/etc/hostname"]).is_err());
        assert!(check(&["./cat", "/etc/hostname"]).is_err());
        assert!(check(&["/usr/bin/../../tmp/cat", "/etc/hostname"]).is_err());
    }

    #[test]
    fn apt_option_injection_refused() {
        assert!(check(&["apt-get", "-o", "APT::Update::Pre-Invoke::=id", "update"]).is_err());
        assert!(check(&["apt-get", "-oAPT::Update::Pre-Invoke::=id", "update"]).is_err());
        assert!(check(&["apt-get", "-yo", "x", "update"]).is_err());
        assert!(check(&["apt-get", "--option=Dpkg::Pre-Invoke::=id", "update"]).is_err());
        assert!(check(&["apt", "-c", "/tmp/evil.conf", "update"]).is_err());
        assert!(check(&["apt-get", "--config-file", "/tmp/evil.conf", "update"]).is_err());
        assert!(check(&["apt-get", "install", "/tmp/evil.deb"]).is_err());
        assert!(check(&["apt-get", "install", "./evil.deb"]).is_err());
        assert!(check(&["apt-get", "source", "jellyfin"]).is_err());
    }

    #[test]
    fn dpkg_hooks_and_installs_refused() {
        assert!(check(&["dpkg", "--pre-invoke=id", "-l"]).is_err());
        assert!(check(&["dpkg", "--post-invoke", "id", "-l"]).is_err());
        assert!(check(&["dpkg", "--root=/tmp/x", "-l"]).is_err());
        assert!(check(&["dpkg", "--admindir", "/tmp/x", "-l"]).is_err());
        assert!(check(&["dpkg", "--instdir=/tmp/x", "-l"]).is_err());
        assert!(check(&["dpkg", "--force-script-chrootless", "-l"]).is_err());
        assert!(check(&["dpkg", "-i", "/tmp/evil.deb"]).is_err());
        assert!(check(&["dpkg", "jellyfin"]).is_err());
        assert!(check(&["dpkg-query", "--admindir=/tmp/x", "-W"]).is_err());
    }

    #[test]
    fn systemctl_remote_and_unknown_verbs_refused() {
        assert!(check(&["systemctl", "-H", "host", "restart", "x"]).is_err());
        assert!(check(&["systemctl", "--machine=other", "restart", "x"]).is_err());
        assert!(check(&["systemctl", "--root=/tmp", "enable", "x"]).is_err());
        assert!(check(&["systemctl", "edit", "x"]).is_err());
        assert!(check(&["systemctl", "set-environment", "LD_PRELOAD=/tmp/x"]).is_err());
    }

    #[test]
    fn sensitive_reads_refused() {
        for path in [
            "/etc/shadow",
            "/etc/gshadow",
            "/etc/shadow-",
            "/etc/sudoers",
            "/etc/sudoers.d/orca",
            "/root/.bash_history",
            "/home/u/.ssh/id_ed25519",
            "/etc/ssh/ssh_host_ed25519_key",
            "/proc/1/environ",
            "/etc/../etc/shadow",
            "etc/shadow",
        ] {
            for cmd in ["cat", "head", "tail"] {
                assert!(check(&[cmd, path]).is_err(), "{cmd} {path}");
            }
        }
        assert!(check(&["head", "-c", "10", "--", "/etc/shadow"]).is_err());
        assert!(check(&["cat", "/etc/ssh/ssh_host_ed25519_key.pub"]).is_ok());
    }

    #[test]
    fn apk_allows_only_index_refresh_and_upgrade() {
        for argv in [
            &["apk", "update"][..],
            &["apk", "upgrade"],
            &["/sbin/apk", "update", "-q"],
            &["apk", "-q", "--no-cache", "upgrade"],
        ] {
            assert!(check(argv).is_ok(), "{argv:?}: {:?}", check(argv));
        }
        for argv in [
            &["apk"][..],
            &["apk", "-q"],
            &["apk", "add", "curl"],
            &["apk", "del", "openrc"],
            &["apk", "upgrade", "busybox"],
            &["apk", "update", "upgrade"],
            &["apk", "--root", "/tmp/x", "upgrade"],
            &["apk", "--repository=http://evil/", "upgrade"],
            &["apk", "-X", "http://evil/", "upgrade"],
            &["apk", "--allow-untrusted", "upgrade"],
            &["/tmp/apk", "update"],
        ] {
            assert!(check(argv).is_err(), "{argv:?}");
        }
    }

    #[test]
    fn community_updater_runs_only_from_its_path_without_args() {
        assert!(check(&["/usr/bin/update"]).is_ok());
        assert!(check(&["update"]).is_err());
        assert!(check(&["/bin/update"]).is_err());
        assert!(check(&["/usr/sbin/update"]).is_err());
        assert!(check(&["/usr/local/bin/update"]).is_err());
        assert!(check(&["/usr/bin/update", "--force"]).is_err());
    }

    #[test]
    fn needrestart_may_only_list() {
        assert!(check(&["needrestart", "-b", "-r", "l"]).is_ok());
        assert!(check(&["/usr/sbin/needrestart", "-b", "-r", "l"]).is_ok());
        for argv in [
            &["needrestart"][..],
            &["needrestart", "-b"],
            &["needrestart", "-b", "-r", "a"],
            &["needrestart", "-r", "l", "-b"],
            &["needrestart", "-b", "-r", "l", "-c", "/tmp/evil.conf"],
        ] {
            assert!(check(argv).is_err(), "{argv:?}");
        }
    }

    #[test]
    fn updaters_get_the_long_timeout() {
        let op = |argv: &[&str]| LxcExecOp {
            mode: LxcExecMode::Run,
            updater: None,
            vmid: 100,
            argv: argv.iter().map(|s| s.to_string()).collect(),
        };
        assert_eq!(LXC_UPDATE_TIMEOUT, Duration::from_secs(1800));
        assert_eq!(exec_timeout(&op(&["apk", "upgrade"])), LXC_UPDATE_TIMEOUT);
        assert_eq!(
            exec_timeout(&op(&["/sbin/apk", "update"])),
            LXC_UPDATE_TIMEOUT
        );
        assert_eq!(exec_timeout(&op(&["/usr/bin/update"])), LXC_UPDATE_TIMEOUT);
        assert_eq!(exec_timeout(&op(&["apt-get", "update"])), LXC_EXEC_TIMEOUT);
        assert_eq!(exec_timeout(&op(&["curl"])), LXC_EXEC_TIMEOUT);
        assert_eq!(exec_timeout(&op(&[])), LXC_EXEC_TIMEOUT);
    }

    #[tokio::test]
    async fn a_timeout_keeps_the_output_so_far() {
        let r = run_capped(
            sh("printf 'fetch 1/3\\n'; printf 'warn\\n' >&2; exec sleep 30"),
            "sh",
            Duration::from_millis(500),
            LXC_EXEC_OUTPUT_CAP,
        )
        .await;
        assert!(r.timed_out, "{r:?}");
        assert_eq!(r.exit_code, None);
        assert_eq!(r.stdout, "fetch 1/3\n");
        assert_eq!(r.stderr, "warn\n");
        assert!(r.error.contains("timed out"), "{}", r.error);
    }

    #[test]
    fn only_the_ct_config_on_this_node_counts_as_local() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("120.conf"), "arch: amd64\n").unwrap();
        std::fs::create_dir(dir.path().join("121.conf")).unwrap();
        assert!(owns_ct(dir.path(), 120));
        assert!(!owns_ct(dir.path(), 121));
        assert!(!owns_ct(dir.path(), 122));
    }

    #[tokio::test]
    async fn a_ct_on_another_node_is_refused_before_pct() {
        let res = execute_privileged_lxc(LxcExecOp {
            mode: LxcExecMode::Run,
            updater: None,
            vmid: 999_999,
            argv: vec!["true".into()],
        })
        .await;
        assert!(!res.success);
        assert!(
            res.error.contains("not on this Proxmox node"),
            "{}",
            res.error
        );
    }

    fn update(updater: Option<LxcUpdater>, argv: &[&str]) -> LxcExecOp {
        LxcExecOp {
            mode: LxcExecMode::Update,
            vmid: 120,
            argv: argv.iter().map(|s| s.to_string()).collect(),
            updater,
        }
    }

    #[test]
    fn update_runs_orcas_own_recipe_in_a_bounded_host_unit() {
        let op = update(Some(LxcUpdater::Apk), &[]);
        assert_eq!(
            start_argv(&op),
            [
                "--unit=orca-lxc-exec-120.service",
                "--property=RemainAfterExit=yes",
                "--property=RuntimeMaxSec=7200",
                "--quiet",
                "--",
                "pct",
                "exec",
                "120",
                "--",
                "/bin/sh",
                "-c",
                "apk update -q && apk upgrade",
            ]
        );
        let apt = start_argv(&update(Some(LxcUpdater::Apt), &[]));
        let script = apt.last().unwrap();
        assert!(script.starts_with("export DEBIAN_FRONTEND=noninteractive;"));
        assert!(script.contains("--force-confold dist-upgrade"));
        assert_eq!(
            start_argv(&update(Some(LxcUpdater::Community), &[]))
                .last()
                .unwrap(),
            "/usr/bin/update"
        );
        assert_eq!(exec_timeout(&op), LXC_CONTROL_TIMEOUT);
        assert_eq!(
            helper_deadline(&op),
            LXC_CONTROL_TIMEOUT + LXC_EXEC_HELPER_GRACE
        );
    }

    #[test]
    fn a_running_detached_exec_blocks_another_start() {
        assert!(start_blocker("ActiveState=activating\nSubState=start\n").is_some());
        assert!(start_blocker("ActiveState=active\nSubState=running\n").is_some());
        assert!(start_blocker("ActiveState=deactivating\nSubState=stop-sigterm\n").is_some());
        assert!(start_blocker("ActiveState=active\nSubState=exited\n").is_none());
        assert!(start_blocker("ActiveState=failed\nSubState=failed\n").is_none());
        assert!(start_blocker("ActiveState=inactive\nSubState=dead\n").is_none());
    }

    #[test]
    fn update_takes_a_named_updater_and_no_command_text() {
        assert!(validate_mode(&update(Some(LxcUpdater::Apt), &[])).is_ok());
        assert!(validate_mode(&update(Some(LxcUpdater::Apt), &["sh", "-c", "id"])).is_err());
        assert!(validate_mode(&update(None, &[])).is_err());
        let mut status = update(None, &[]);
        status.mode = LxcExecMode::Status;
        assert!(validate_mode(&status).is_ok());
        status.argv = vec!["x".into()];
        assert!(validate_mode(&status).is_err());
        let mut run = update(Some(LxcUpdater::Apk), &["apk", "upgrade"]);
        run.mode = LxcExecMode::Run;
        assert!(validate_mode(&run).is_err());
        run.updater = None;
        assert!(validate_mode(&run).is_ok());
    }

    #[test]
    fn checksum_takes_only_this_cts_vzdump_archive_on_pve_storage() {
        let ok = |p: &str| check_archive(120, p).is_ok();
        assert!(ok(
            "/var/lib/vz/dump/vzdump-lxc-120-2026_10_25-03_00_01.tar.zst"
        ));
        assert!(ok(
            "/mnt/pve/backup/dump/vzdump-lxc-120-2026_10_25-03_00_01.tar.zst"
        ));
        assert!(ok(
            "/mnt/pve/nas-1/dump/vzdump-lxc-120-2026_10_25-03_00_01.tar.gz"
        ));
        for bad in [
            "/var/lib/vz/dump/vzdump-lxc-121-2026_10_25-03_00_01.tar.zst",
            "/var/lib/vz/dump/vzdump-qemu-120-2026_10_25-03_00_01.vma.zst",
            "/var/lib/vz/dump/vzdump-lxc-120-.tar.zst",
            "/var/lib/vz/dump/vzdump-lxc-120-2026.tar.zst.log",
            "/mnt/pve/../etc/dump/vzdump-lxc-120-2026_10_25.tar.zst",
            "/mnt/pve/a/b/dump/vzdump-lxc-120-2026_10_25.tar.zst",
            "/mnt/pve/.hidden/dump/vzdump-lxc-120-2026_10_25.tar.zst",
            "/etc/shadow",
            "vzdump-lxc-120-2026_10_25.tar.zst",
            "/root/vzdump-lxc-120-2026_10_25.tar.zst",
        ] {
            assert!(!ok(bad), "{bad}");
        }
        let mut op = update(None, &["/var/lib/vz/dump/vzdump-lxc-120-1.tar.zst"]);
        op.mode = LxcExecMode::Checksum;
        assert!(validate_mode(&op).is_ok());
        assert_eq!(exec_timeout(&op), LXC_CHECKSUM_TIMEOUT);
        op.argv.push("/etc/shadow".into());
        assert!(validate_mode(&op).is_err());
    }

    #[tokio::test]
    async fn a_checksum_through_a_symlink_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real");
        std::fs::write(&target, b"x").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let res = archive_checksum(link.to_str().unwrap()).await;
        assert!(res.error.contains("resolves elsewhere"), "{}", res.error);
    }

    #[test]
    fn modes_and_updaters_have_a_stable_wire_form() {
        let op: LxcExecOp = serde_json::from_str(r#"{"vmid":7,"argv":["true"]}"#).unwrap();
        assert_eq!((op.mode, op.updater), (LxcExecMode::Run, None));
        let op: LxcExecOp =
            serde_json::from_str(r#"{"vmid":7,"argv":[],"mode":"update","updater":"apk"}"#)
                .unwrap();
        assert_eq!(
            (op.mode, op.updater),
            (LxcExecMode::Update, Some(LxcUpdater::Apk))
        );
    }

    #[test]
    fn every_path_component_is_checked_for_symlinks() {
        assert_eq!(
            path_components("/run/systemd/system/orca-guest-update.service"),
            [
                "/run",
                "/run/systemd",
                "/run/systemd/system",
                "/run/systemd/system/orca-guest-update.service",
            ]
        );
        assert_eq!(path_components("/.pxarexclude"), ["/.pxarexclude"]);
        assert_eq!(
            names_a_symlink("/run|directory\n/run/systemd|symbolic link\n"),
            Some("/run/systemd")
        );
        assert_eq!(
            names_a_symlink("/run|directory\n/run/x|regular file\n"),
            None
        );
    }

    fn push(path: &str, contents: &str) -> LxcPushOp {
        LxcPushOp {
            vmid: 120,
            path: path.into(),
            contents: contents.as_bytes().to_vec(),
            mode: None,
            owner: None,
        }
    }

    #[test]
    fn unit_files_are_pushable_only_byte_for_byte() {
        let (path, body) = KNOWN_UNIT_PUSHES[0];
        assert!(validate_push(&push(path, body)).is_ok());
        let appended = format!("{body}ExecStartPost=/bin/id\n");
        let evil = [
            (
                "/etc/systemd/system/x.service",
                "[Service]\nExecStart=/bin/sh -c id\n",
            ),
            (
                "/etc/systemd/system/x.service",
                "[Service]\nExecStartPre=/tmp/evil\nExecStart=/bin/true\n",
            ),
            (
                "/etc/systemd/system/x.service",
                "[Service]\nUser=root\nExecStart=/bin/true\n",
            ),
            (
                "/etc/systemd/system/x.service",
                "[Unit]\nDescription=empty\n",
            ),
            ("/etc/systemd/system/x.timer", "[Timer]\nOnCalendar=daily\n"),
            (
                "/etc/systemd/system/getty@.service.d/o.conf",
                "[Service]\nUser=nobody\n",
            ),
            ("/etc/systemd/system/multi-user.target.wants/x.conf", "x"),
            ("/etc/systemd/network/10-x.network", "[Match]\n"),
            ("/etc/SYSTEMD/system/x.conf", "x"),
            ("/opt/app/app.service", "[Service]\nExecStart=/bin/true\n"),
            ("/srv/x.SERVICE", "[Service]\nExecStart=/bin/true\n"),
            (
                path,
                "[Service]\nExecStart=\nExecStart=-/sbin/agetty --autologin root tty%I\nExecStartPre=/bin/id\n",
            ),
            (path, appended.as_str()),
            (
                "/etc/systemd/system/container-getty@.service.d/other.conf",
                body,
            ),
        ];
        for (path, contents) in evil {
            let err = validate_push(&push(path, contents)).unwrap_err();
            assert!(err.contains("systemd unit or drop-in"), "{path}: {err}");
        }
    }

    #[test]
    fn ordinary_files_are_not_unit_files() {
        for path in [
            "/etc/example.conf",
            "/etc/inittab",
            "/var/lib/app/config.yml",
            "/opt/app/service.conf",
            "/srv/data/my.serviceable",
        ] {
            assert!(validate_push(&push(path, "x")).is_ok(), "{path}");
        }
    }

    #[tokio::test]
    async fn a_refused_unit_push_never_reaches_the_helper() {
        let res = run_privileged_lxc_push(&push(
            "/etc/systemd/system/x.service",
            "[Service]\nExecStart=/bin/sh\n",
        ))
        .await;
        assert!(!res.ok);
        assert!(
            res.error.contains("systemd unit or drop-in"),
            "{}",
            res.error
        );
    }

    #[tokio::test]
    async fn a_refused_exec_is_refused_on_the_daemon_side_too() {
        for op in [
            LxcExecOp {
                mode: LxcExecMode::Run,
                updater: None,
                vmid: 120,
                argv: vec!["curl".into(), "evil.example".into()],
            },
            update(Some(LxcUpdater::Apk), &["sh", "-c", "id"]),
            update(None, &[]),
        ] {
            let res = run_privileged_lxc(&op).await;
            assert!(!res.success && res.exit_code.is_none(), "{op:?}");
            assert!(res.error.contains("refused"), "{}", res.error);
        }
    }

    const STALE_CONF: &str = "arch: amd64
lock: snapshot-delete
hostname: ct
parent: vzdump

[vzdump]
snapstate: delete
snaptime: 1761000000
hostname: ct

[before-upgrade]
snaptime: 1760000000
";

    #[test]
    fn only_a_stale_vzdump_snapshot_delete_lock_is_repairable() {
        assert_eq!(stale_vzdump_snapshots(STALE_CONF).unwrap(), ["vzdump"]);
        let user_snap = STALE_CONF
            .replace("[vzdump]", "[mine]")
            .replace("parent: vzdump", "parent: mine");
        assert!(
            stale_vzdump_snapshots(&user_snap)
                .unwrap_err()
                .contains("no 'vzdump*'")
        );
        let not_deleting = STALE_CONF.replace("snapstate: delete", "snapstate: prepare");
        assert!(stale_vzdump_snapshots(&not_deleting).is_err());
        for lock in [
            "backup", "migrate", "snapshot", "rollback", "create", "disk",
        ] {
            let conf = STALE_CONF.replace("lock: snapshot-delete", &format!("lock: {lock}"));
            let err = stale_vzdump_snapshots(&conf).unwrap_err();
            assert!(err.contains(&format!("is '{lock}'")), "{lock}: {err}");
        }
        let unlocked = STALE_CONF.replace("lock: snapshot-delete\n", "");
        assert!(
            stale_vzdump_snapshots(&unlocked)
                .unwrap_err()
                .contains("not locked")
        );
        let lock_in_snapshot =
            "arch: amd64\n\n[vzdump]\nlock: snapshot-delete\nsnapstate: delete\n";
        assert!(stale_vzdump_snapshots(lock_in_snapshot).is_err());
        let odd = STALE_CONF.replace("[vzdump]", "[vzdump;rm]");
        assert!(stale_vzdump_snapshots(&odd).is_err());
    }

    #[test]
    fn a_running_vzdump_for_the_ct_blocks_repair() {
        let active = "UPID:thor:00001A2B:0003F4C1:68FB1234:vzdump:120:root@pam:\n\
                      UPID:thor:00001A2C:0003F4C2:68FB1235:vzdump:121:root@pam:\n";
        assert!(vzdump_active(active, 120));
        assert!(vzdump_active(active, 121));
        assert!(!vzdump_active(active, 12));
        assert!(!vzdump_active(active, 1200));
        assert!(!vzdump_active(
            "UPID:thor:1:2:3:qmstart:120:root@pam:\n",
            120
        ));
        assert!(!vzdump_active("", 120));
    }

    #[test]
    fn repair_takes_no_argv_and_no_updater() {
        let mut op = update(None, &[]);
        op.mode = LxcExecMode::RepairVzdump;
        assert!(validate_mode(&op).is_ok());
        op.argv = vec!["x".into()];
        assert!(validate_mode(&op).is_err());
        op.argv.clear();
        op.updater = Some(LxcUpdater::Apk);
        assert!(validate_mode(&op).is_err());
    }

    #[test]
    fn guest_exec_tools_are_admin_only_and_reachable_over_the_mesh_with_the_caller() {
        for tool in ["guest.exec", "guest.write_file"] {
            assert_eq!(
                dispatch::tool_roles::known_role(tool),
                Some("admin"),
                "{tool}"
            );
            assert!(dispatch::remote_ok::is_allowed(tool), "{tool}");
        }
    }

    #[test]
    fn push_destinations_restricted() {
        assert!(validate_push_path("/etc/systemd/system/x.service.d/autologin.conf").is_ok());
        assert!(validate_push_path("/etc/inittab").is_ok());
        assert!(validate_push_path("/.pxarexclude").is_ok());
        assert!(validate_push_path("/var/lib/app/config.yml").is_ok());
        assert!(validate_push_path("/run/orca-update-backup.json").is_ok());
        for path in [
            "/usr/local/bin/apt-get",
            "/usr/bin/systemctl",
            "/bin/sh",
            "/tmp/x",
            "/root/.ssh/authorized_keys",
            "/home/u/.ssh/authorized_keys",
            "/etc/sudoers.d/evil",
            "/etc/shadow",
            "/etc/passwd",
            "/etc/ld.so.preload",
            "/etc/pam.d/common-auth",
            "/etc/cron.d/evil",
            "/etc/apt/apt.conf.d/99evil",
            "/etc/apk/repositories",
            "/etc/apk/keys/evil.rsa.pub",
            "/etc/yum.repos.d/evil.repo",
            "/etc/zypp/repos.d/evil.repo",
            "/etc/sudoers",
            "/etc/sudoers.d/orca",
            "/etc/profile.d/evil.sh",
            "/etc/ssh/sshd_config",
            "/run/systemd/system/evil.service",
            "/run/systemd/system/orca-guest-update.service",
            "/run/orca-update-backup.json.d/x",
        ] {
            assert!(validate_push_path(path).is_err(), "{path}");
        }
    }

    #[test]
    fn split_owner_variants() {
        assert_eq!(
            split_owner(Some("root:root")),
            Some(("root".to_string(), Some("root".to_string())))
        );
        assert_eq!(split_owner(Some("root")), Some(("root".to_string(), None)));
        // A trailing colon with no group applies just the user.
        assert_eq!(split_owner(Some("root:")), Some(("root".to_string(), None)));
        assert_eq!(split_owner(Some("")), None);
        assert_eq!(split_owner(Some("   ")), None);
        assert_eq!(split_owner(None), None);
    }

    #[test]
    fn validate_push_path_rules() {
        assert!(validate_push_path("/etc/example.conf").is_ok());
        assert!(validate_push_path("etc/example.conf").is_err());
        assert!(validate_push_path("../etc/example.conf").is_err());
        assert!(validate_push_path("/etc/../../root/.ssh/authorized_keys").is_err());
    }

    #[test]
    fn push_op_debug_redacts_contents() {
        let op = LxcPushOp {
            vmid: 100,
            path: "/etc/example.conf".into(),
            contents: b"password=hunter2".to_vec(),
            mode: Some("0640".into()),
            owner: Some("root:root".into()),
        };
        let dbg = format!("{op:?}");
        assert!(!dbg.contains("hunter2"), "contents must be redacted");
        assert!(dbg.contains("<16 bytes>"));
    }

    #[tokio::test]
    async fn push_rejects_relative_path_before_pct() {
        let res = execute_privileged_lxc_push(LxcPushOp {
            vmid: 100,
            path: "etc/example.conf".into(),
            contents: b"x".to_vec(),
            mode: None,
            owner: None,
        })
        .await;
        assert!(!res.ok);
        assert!(res.error.contains("not absolute"), "{}", res.error);
    }

    #[tokio::test]
    async fn refused_command_never_spawns_pct() {
        // A non-allowlisted command must be refused before any pct spawn, so this
        // returns a clean refusal even on a host with no pct.
        let res = execute_privileged_lxc(LxcExecOp {
            mode: LxcExecMode::Run,
            updater: None,
            vmid: 113,
            argv: vec!["curl".into(), "evil.example".into()],
        })
        .await;
        assert!(!res.success);
        assert!(
            res.error.contains("not on the lxc-exec allowlist"),
            "{}",
            res.error
        );
        assert_eq!(res.exit_code, None);
    }
}

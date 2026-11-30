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

use utils::privileged::{LXC_EXEC_HELPER_GRACE, LXC_EXEC_TIMEOUT};

const LXC_UPDATE_TIMEOUT: Duration = Duration::from_secs(3600);

pub const LXC_EXEC_OUTPUT_CAP: usize = 1024 * 1024;

/// Commands the seam permits as `argv[0]`, bare or under `COMMAND_DIRS`. Scoped
/// to the deployment-lifecycle verbs (package upgrade + service restart + a
/// couple of read-only probes). Extend deliberately — every entry widens what a
/// plugin can run as root inside a container.
pub const ALLOWED_COMMANDS: &[&str] = &[
    "apt-get",
    "apt",
    "dpkg",
    "dpkg-query",
    "rpm",
    "systemctl",
    "true", // no-op used by capability preflights
    // Read-only diagnostics for in-guest monitoring (disk usage, file/log peeks).
    "df",
    "cat",
    "ls",
    "stat",
    "head",
    "tail",
    "du",
    "find",
    "ps",
    "apk",
    "rc-service",
    "rc-update",
    "rc-status",
    "update",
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

async fn read_capped<R>(reader: Option<R>, cap: usize) -> std::io::Result<Captured>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let Some(mut reader) = reader else {
        return Ok(Captured {
            bytes: Vec::new(),
            truncated: false,
        });
    };
    let mut bytes = Vec::new();
    (&mut reader)
        .take(cap as u64)
        .read_to_end(&mut bytes)
        .await?;
    let extra = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await?;
    Ok(Captured {
        bytes,
        truncated: extra > 0,
    })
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
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let run = async {
        let (out, err, status) =
            tokio::join!(read_capped(out, cap), read_capped(err, cap), child.wait());
        (out, err, status)
    };
    match tokio::time::timeout(timeout, run).await {
        Ok((Ok(out), Ok(err), Ok(status))) => LxcExecResult::from_run(status, out, err),
        Ok((Err(e), _, _)) | Ok((_, Err(e), _)) => {
            LxcExecResult::refused(format!("read {what} output: {e}"))
        }
        Ok((_, _, Err(e))) => LxcExecResult::refused(format!("wait {what}: {e}")),
        Err(_) => {
            _ = child.start_kill();
            LxcExecResult::refused(format!(
                "{what} timed out after {}s — killed",
                timeout.as_secs()
            ))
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

const APK_SUBCOMMANDS: &[&str] = &["update", "upgrade", "add", "del", "info", "search", "list"];

const RC_SERVICE_ACTIONS: &[&str] = &["start", "stop", "restart", "reload", "status"];

const RC_SERVICE_OPTIONS: &[&str] = &[
    "-q",
    "--quiet",
    "-i",
    "--ifexists",
    "-s",
    "--ifstarted",
    "-N",
    "--ifnotstarted",
    "-e",
    "--exists",
    "-l",
    "--list",
];

const RC_UPDATE_SUBCOMMANDS: &[&str] = &["add", "del", "delete", "show"];

const RC_UPDATE_OPTIONS: &[&str] = &["-q", "--quiet", "-v", "--verbose"];

const RC_STATUS_OPTIONS: &[&str] = &[
    "-a",
    "--all",
    "-l",
    "--list",
    "-r",
    "--runlevel",
    "-s",
    "--servicelist",
    "-S",
    "--supervised",
    "-c",
    "--crashed",
    "-m",
    "--manual",
    "-u",
    "--unused",
    "-C",
    "--nocolor",
    "-q",
    "--quiet",
];

const APK_OPTIONS: &[&str] = &["-q", "--quiet", "--no-cache"];

const COMMUNITY_UPDATER: &str = "/usr/bin/update";

/// `find` primaries/options safe for read-only diagnostics. No action primary
/// that executes, deletes, or writes (`-exec`, `-execdir`, `-ok`, `-okdir`,
/// `-delete`, `-fprintf`, `-fprint`, `-fls`, `-printf`) is on this list —
/// default-deny, extend only with more read-only primaries.
const FIND_SAFE_OPTIONS: &[&str] = &[
    "-maxdepth",
    "-mindepth",
    "-type",
    "-name",
    "-iname",
    "-size",
    "-mtime",
    "-mmin",
    "-newer",
    "-print",
    "-print0",
    "-a",
    "-o",
    "-and",
    "-or",
    "-not",
];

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

pub const RPM_QA_FORMAT: &str = "%{NAME}\t%{EPOCH}:%{VERSION}-%{RELEASE}\n";

fn check_rpm(args: &[String]) -> Result<(), String> {
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["-qa"] => Ok(()),
        ["-qa", "--qf", format] if *format == RPM_QA_FORMAT => Ok(()),
        _ => Err(format!(
            "refused rpm {}: only `rpm -qa` (optionally with the package-list --qf) is allowed",
            args.join(" ")
        )),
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
    let mut subcommand = None;
    for arg in args {
        if is_option(arg) {
            if !APK_OPTIONS.contains(&arg.as_str()) {
                return refuse("apk", arg);
            }
        } else if let Some(sub) = subcommand {
            // Package names only: a path or `.apk` file would install unsigned local content.
            if sub == "update" || arg.contains('/') || arg.ends_with(".apk") {
                return refuse("apk", arg);
            }
        } else if APK_SUBCOMMANDS.contains(&arg.as_str()) {
            subcommand = Some(arg.as_str());
        } else {
            return refuse("apk", arg);
        }
    }
    match subcommand {
        Some(_) => Ok(()),
        None => Err("refused apk: needs a subcommand".to_string()),
    }
}

fn is_rc_name(arg: &str) -> bool {
    !arg.is_empty() && !arg.contains('/') && !arg.starts_with('.')
}

fn check_rc_service(args: &[String]) -> Result<(), String> {
    let mut positionals = Vec::new();
    for arg in args {
        if is_option(arg) {
            if !RC_SERVICE_OPTIONS.contains(&arg.as_str()) {
                return refuse("rc-service", arg);
            }
        } else {
            positionals.push(arg.as_str());
        }
    }
    let listing = args.iter().any(|a| a == "-l" || a == "--list");
    match positionals.as_slice() {
        [] if listing => Ok(()),
        [service] if is_rc_name(service) && !listing => Ok(()),
        [service, action] if is_rc_name(service) && RC_SERVICE_ACTIONS.contains(action) => Ok(()),
        _ => Err(format!(
            "refused rc-service {}: needs <service> <{}>",
            args.join(" "),
            RC_SERVICE_ACTIONS.join("|")
        )),
    }
}

fn check_rc_update(args: &[String]) -> Result<(), String> {
    let mut subcommand = false;
    for arg in args {
        if is_option(arg) {
            if !RC_UPDATE_OPTIONS.contains(&arg.as_str()) {
                return refuse("rc-update", arg);
            }
        } else if subcommand {
            if !is_rc_name(arg) {
                return refuse("rc-update", arg);
            }
        } else if RC_UPDATE_SUBCOMMANDS.contains(&arg.as_str()) {
            subcommand = true;
        } else {
            return refuse("rc-update", arg);
        }
    }
    Ok(())
}

fn check_rc_status(args: &[String]) -> Result<(), String> {
    match args.iter().find(|arg| {
        if is_option(arg) {
            !RC_STATUS_OPTIONS.contains(&arg.as_str())
        } else {
            !is_rc_name(arg)
        }
    }) {
        Some(arg) => refuse("rc-status", arg),
        None => Ok(()),
    }
}

fn check_find(args: &[String]) -> Result<(), String> {
    const VALUE_OPTIONS: &[&str] = &[
        "-maxdepth",
        "-mindepth",
        "-type",
        "-name",
        "-iname",
        "-size",
        "-mtime",
        "-mmin",
    ];
    let mut expect_value = false;
    let mut expect_path_value = false;
    for arg in args {
        if expect_value {
            expect_value = false;
            continue;
        }
        if expect_path_value {
            expect_path_value = false;
            if is_sensitive_path(arg) {
                return Err(format!("refused find path '{arg}': sensitive"));
            }
            continue;
        }
        if arg == "(" || arg == ")" || arg == "!" {
            continue;
        }
        if is_option(arg) {
            let name = long_name(arg);
            if name == "-newer" {
                expect_path_value = true;
                continue;
            }
            if VALUE_OPTIONS.contains(&name) {
                expect_value = true;
                continue;
            }
            if !FIND_SAFE_OPTIONS.contains(&name) {
                return refuse("find", arg);
            }
            continue;
        }
        // Positional: a search-root path.
        if !arg.starts_with('/') || is_sensitive_path(arg) {
            return Err(format!(
                "refused find path '{arg}': must be absolute and not sensitive"
            ));
        }
    }
    Ok(())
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

fn exec_timeout(op: &LxcExecOp) -> Duration {
    match op.argv.first().map(|p| resolve_command(p)) {
        Some(Ok("apk" | "update")) => LXC_UPDATE_TIMEOUT,
        _ => LXC_EXEC_TIMEOUT,
    }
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
        "rpm" => check_rpm(args),
        "systemctl" => check_systemctl(args),
        "cat" | "head" | "tail" | "du" => check_read(cmd, args),
        "find" => check_find(args),
        "apk" => check_apk(args),
        "rc-service" => check_rc_service(args),
        "rc-update" => check_rc_update(args),
        "rc-status" => check_rc_status(args),
        "update" => check_update(prog, args),
        _ => Ok(()),
    }
}

/// Daemon-side bridge to the root helper: spawn `sudo -n <self> admin lxc-exec`
/// and pipe the op as JSON on stdin, returning the parsed [`LxcExecResult`]. The
/// non-root daemon can't run `pct` itself, so it rides the same scoped sudoers
/// grant `orca admin lxc-exec` exposes — the sibling of [`crate::autofs::run_privileged`].
/// A spawn/parse failure surfaces in the result's `error` rather than a panic.
pub async fn run_privileged_lxc(op: &LxcExecOp) -> LxcExecResult {
    let payload = match serde_json::to_vec(op) {
        Ok(v) => v,
        Err(e) => return LxcExecResult::refused(format!("serialize op: {e}")),
    };
    let limit = exec_timeout(op) + LXC_EXEC_HELPER_GRACE;
    let call = utils::privileged::PrivilegedCall::helper("lxc-exec", payload, limit);
    match utils::privileged::run(call).await {
        Ok(out) if out.success => serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            LxcExecResult::refused(format!(
                "parse helper output: {e}: {}",
                String::from_utf8_lossy(&out.stdout).trim()
            ))
        }),
        Ok(out) => LxcExecResult::refused(format!(
            "helper exit {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => LxcExecResult::refused(format!(
            "lxc-exec helper did not finish within {}s",
            limit.as_secs()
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
    if let Err(e) = validate(&op) {
        return LxcExecResult::refused(e);
    }
    let mut cmd = match utils::privileged::host_command("pct") {
        Ok(c) => c,
        Err(e) => return LxcExecResult::refused(e.to_string()),
    };

    // `pct exec <vmid> -- <argv...>` — the `--` terminates pct's own option
    // parsing so an argv starting with `-` is passed through to the container.
    let mut pct_argv: Vec<String> = vec!["exec".to_string(), op.vmid.to_string(), "--".to_string()];
    pct_argv.extend(op.argv.iter().cloned());

    cmd.args(&pct_argv);
    run_capped(cmd, "pct exec", exec_timeout(&op), LXC_EXEC_OUTPUT_CAP).await
}

// ── File push (write_file) ────────────────────────────────────────────────────
//
// `write_file` does NOT ride the exec allowlist. The root side runs a fixed
// in-CT sequence as CT root (`mktemp`, `cat` from stdin, `chmod`/`chown`, `mv`),
// so host root never opens a path inside the CT.

/// Hard cap on written file size. A config/secret file is small. Reject over.
const LXC_PUSH_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Bound on each in-CT `pct exec` step so a wedged write never piles up.
const LXC_PUSH_TIMEOUT: Duration = Duration::from_secs(60);

/// A single privileged file write: write `contents` to `path` inside LXC `vmid`,
/// applying `mode`/`owner` in the CT. Supplied by the daemon; the
/// root executor validates before acting. `contents` is redacted from `Debug` so
/// a secret payload never lands in a log line or `{:?}` error.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorize_key_for: Option<String>,
}

impl std::fmt::Debug for LxcPushOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LxcPushOp")
            .field("vmid", &self.vmid)
            .field("path", &self.path)
            .field("contents", &format!("<{} bytes>", self.contents.len()))
            .field("mode", &self.mode)
            .field("owner", &self.owner)
            .field("parent_mode", &self.parent_mode)
            .field("authorize_key_for", &self.authorize_key_for)
            .finish()
    }
}

/// Outcome of an [`LxcPushOp`]. Errors are collected into the payload (not thrown
/// across the `sudo` boundary), mirroring [`LxcExecResult`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LxcPushResult {
    /// True when the file was written into the container.
    pub ok: bool,
    /// Set when the op was refused or the write failed; empty on success.
    pub error: String,
    #[serde(default)]
    pub unchanged: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

impl LxcPushResult {
    fn ok() -> Self {
        Self {
            ok: true,
            ..Default::default()
        }
    }
    fn refused(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: msg.into(),
            ..Default::default()
        }
    }
}

const PUSH_ALLOWED_PREFIXES: &[&str] = &["/etc/", "/opt/", "/srv/", "/var/lib/"];

const PUSH_ALLOWED_FILES: &[&str] = &[
    "/.pxarexclude",
    "/run/orca-update-backup.json",
    "/run/systemd/system/orca-guest-update.service",
];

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
    "/etc/dpkg/",
    "/etc/apk/",
    "/etc/conf.d/",
    "/etc/local.d/",
    "/etc/runlevels/",
    "/etc/sudoers",
    "/etc/ssh/",
    "/etc/init.d/",
    "/etc/rc",
    "/etc/update-motd.d/",
    "/etc/systemd/",
];

// proxmox console autologin drop-in; any other systemd unit + systemctl restart is root exec.
const PUSH_SYSTEMD_AUTOLOGIN: &str =
    "/etc/systemd/system/container-getty@.service.d/autologin.conf";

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
/// the *guest-side* destination; keep it well-formed. Pure.
pub(crate) fn validate_push_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/') {
        return Err(format!("guest path '{path}' is not absolute"));
    }
    if path.split('/').any(|seg| seg == "..") {
        return Err(format!("guest path '{path}' contains a '..' component"));
    }
    let path = normalize_guest_path(path);
    let path = path.as_str();
    if path == PUSH_SYSTEMD_AUTOLOGIN {
        return Ok(());
    }
    if !PUSH_ALLOWED_PREFIXES.iter().any(|p| path.starts_with(p))
        && !PUSH_ALLOWED_FILES.contains(&path)
    {
        return Err(format!(
            "guest path '{path}' is outside the lxc-push allowlist ({})",
            PUSH_ALLOWED_PREFIXES.join(", ")
        ));
    }
    // A denied directory prefix also covers the bare directory itself.
    let denied = PUSH_DENIED_PREFIXES
        .iter()
        .any(|p| path.starts_with(p) || path == p.trim_end_matches('/'));
    if is_sensitive_path(path) || denied {
        return Err(format!("guest path '{path}' is a protected location"));
    }
    Ok(())
}

/// Collapse empty and `.` segments and drop a trailing slash so `/etc//apk/`,
/// `/etc/./apk/` and `/etc/apk/` match the same prefixes. Callers reject `..`
/// before this runs.
fn normalize_guest_path(path: &str) -> String {
    let segs: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    format!("/{}", segs.join("/"))
}

/// Daemon-side bridge: spawn `sudo -n <self> admin lxc-push` and pipe the op as
/// JSON on stdin, returning the parsed [`LxcPushResult`]. Exact sibling of
/// [`run_privileged_lxc`]; a spawn/parse failure surfaces in `error`, never a
/// panic. The op's `contents` ride stdin, never argv or a log line.
pub async fn run_privileged_lxc_push(op: &LxcPushOp) -> LxcPushResult {
    let payload = match serde_json::to_vec(op) {
        Ok(v) => v,
        Err(e) => return LxcPushResult::refused(format!("serialize op: {e}")),
    };
    let call = utils::privileged::PrivilegedCall::helper(
        "lxc-push",
        payload,
        utils::privileged::LXC_PUSH_HELPER_TIMEOUT,
    );
    match utils::privileged::run(call).await {
        Ok(out) if out.success => serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            LxcPushResult::refused(format!(
                "parse helper output: {e}: {}",
                String::from_utf8_lossy(&out.stdout).trim()
            ))
        }),
        Ok(out) => LxcPushResult::refused(format!(
            "helper exit {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => LxcPushResult::refused(format!("run sudo helper: {e}")),
    }
}

async fn pct_exec(vmid: u32, argv: &[&str]) -> Result<crate::authorized_keys::RunOut, String> {
    pct_exec_input(vmid, argv, None).await
}

async fn pct_exec_input(
    vmid: u32,
    argv: &[&str],
    input: Option<&[u8]>,
) -> Result<crate::authorized_keys::RunOut, String> {
    let mut cmd = utils::privileged::host_command("pct").map_err(|e| e.to_string())?;
    let vmid = vmid.to_string();
    let mut full = vec!["exec", vmid.as_str(), "--"];
    full.extend_from_slice(argv);
    cmd.args(&full);
    run_piped(cmd, argv, input, PCT_EXEC_STDOUT_CAP).await
}

async fn run_piped(
    mut cmd: Command,
    argv: &[&str],
    input: Option<&[u8]>,
    cap: usize,
) -> Result<crate::authorized_keys::RunOut, String> {
    use tokio::io::AsyncWriteExt as _;
    let mut child = cmd
        .kill_on_drop(true)
        .stdin(if input.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn pct exec: {e}"))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let feed = async move {
        if let (Some(mut stdin), Some(bytes)) = (stdin, input) {
            stdin.write_all(bytes).await?;
            stdin.shutdown().await?;
        }
        Ok::<(), std::io::Error>(())
    };
    let run = async {
        tokio::join!(
            feed,
            read_capped(stdout, cap),
            read_capped(stderr, cap),
            child.wait()
        )
    };
    let Ok((fed, out, err, status)) = tokio::time::timeout(LXC_PUSH_TIMEOUT, run).await else {
        return Err(format!(
            "pct exec timed out after {}s",
            LXC_PUSH_TIMEOUT.as_secs()
        ));
    };
    let status = status.map_err(|e| format!("wait pct exec: {e}"))?;
    let out = out.map_err(|e| format!("read pct exec stdout: {e}"))?;
    let err = err.map_err(|e| format!("read pct exec stderr: {e}"))?;
    let stderr = String::from_utf8_lossy(&err.bytes).into_owned();
    if let Err(e) = fed {
        return Err(format!(
            "`{}` in CT exited {:?} before taking its input ({e}): {}",
            argv.join(" "),
            status.code(),
            stderr.trim()
        ));
    }
    if out.truncated {
        return Err(format!(
            "`{}` in CT wrote more than {cap} bytes; refusing",
            argv.join(" ")
        ));
    }
    Ok(crate::authorized_keys::RunOut {
        exit_code: status.code().map(i64::from),
        stdout: String::from_utf8_lossy(&out.bytes).into_owned(),
        stderr,
    })
}

async fn guest_file_type(vmid: u32, path: &str) -> Result<Option<String>, String> {
    let out = pct_exec(vmid, &["stat", "-c", "%F", "--", path]).await?;
    Ok((out.exit_code == Some(0)).then(|| out.stdout.trim().to_string()))
}

pub(crate) fn validate_mode(mode: &str) -> Result<(), String> {
    let m = mode.trim();
    if (3..=4).contains(&m.len()) && m.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        Ok(())
    } else {
        Err(format!(
            "mode '{mode}' is not an octal permission like 0700"
        ))
    }
}

fn parent_dir(path: &str) -> String {
    let path = normalize_guest_path(path);
    match path.rsplit_once('/') {
        Some(("", _)) | None => "/".to_string(),
        Some((parent, _)) => parent.to_string(),
    }
}

async fn ensure_parent(op: &LxcPushOp) -> Result<Vec<String>, String> {
    let parent = parent_dir(&op.path);
    match guest_file_type(op.vmid, &parent).await?.as_deref() {
        Some("directory") => return Ok(Vec::new()),
        Some(other) => {
            return Err(format!(
                "guest parent '{parent}' is a {other}, not a directory"
            ));
        }
        None => {}
    }
    let Some(mode) = op.parent_mode.as_deref().filter(|m| !m.trim().is_empty()) else {
        return Err(format!(
            "parent directory '{parent}' does not exist in CT {}; pass parentMode to create it",
            op.vmid
        ));
    };
    validate_mode(mode)?;
    let owner = split_owner(op.owner.as_deref())
        .map(|(user, group)| group.map_or(user.clone(), |g| format!("{user}:{g}")));
    crate::authorized_keys::ensure_dir_chain(
        &PctKeyTarget(op.vmid),
        &parent,
        mode.trim(),
        owner.as_deref(),
        &|c| validate_push_path(c).map_err(anyhow::Error::msg),
    )
    .await
    .map_err(|e| format!("{e:#}"))
}

/// Execute an [`LxcPushOp`] as root. Called only from the `orca admin lxc-push`
/// CLI path (behind `sudo -n`). Every write runs inside the CT as CT root via
/// `pct exec`, so a CT-controlled symlink cannot redirect a host-root write onto
/// bind-mounted host data. Never panics.
pub async fn execute_privileged_lxc_push(op: LxcPushOp) -> LxcPushResult {
    if let Some(user) = op.authorize_key_for.clone() {
        return execute_authorize_key(op.vmid, &user, &op.contents).await;
    }
    if let Err(e) = validate_push_path(&op.path) {
        return LxcPushResult::refused(e);
    }
    if op.contents.len() > LXC_PUSH_MAX_BYTES {
        return LxcPushResult::refused(format!(
            "contents {} bytes exceeds the {LXC_PUSH_MAX_BYTES}-byte push cap",
            op.contents.len()
        ));
    }
    if let Err(e) = utils::privileged::host_command("pct") {
        return LxcPushResult::refused(e.to_string());
    }
    match within_deadline(LXC_WRITE_DEADLINE, write_op(&op)).await {
        Ok(()) => LxcPushResult::ok(),
        Err(e) => LxcPushResult::refused(e),
    }
}

async fn write_op(op: &LxcPushOp) -> Result<(), String> {
    let ct = PctKeyTarget(op.vmid);
    if guest_file_type(op.vmid, &op.path).await?.as_deref() == Some("symbolic link") {
        return Err(format!(
            "guest path '{}' is a symlink; refusing to follow it",
            op.path
        ));
    }
    let creates_parent = op
        .parent_mode
        .as_deref()
        .is_some_and(|m| !m.trim().is_empty());
    crate::authorized_keys::require_root_safe(&ct, &parent_dir(&op.path), creates_parent)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let created = ensure_parent(op).await?;
    crate::authorized_keys::require_root_safe(&ct, &parent_dir(&op.path), false)
        .await
        .map_err(|e| format!("{e:#}"))?;
    write_in_ct(
        &ct,
        &op.contents,
        &op.path,
        op.mode.as_deref(),
        op.owner.as_deref(),
    )
    .await?;
    let owner = split_owner(op.owner.as_deref())
        .map(|(user, group)| group.map_or(user.clone(), |g| format!("{user}:{g}")));
    crate::authorized_keys::chown_created(&ct, &created, owner.as_deref())
        .await
        .map_err(|e| format!("{e:#}"))?;
    match guest_file_type(op.vmid, &op.path).await?.as_deref() {
        Some(t) if t.starts_with("regular") => Ok(()),
        _ => Err(format!(
            "write reported success but '{}' is not a regular file in CT {}",
            op.path, op.vmid
        )),
    }
}

struct PctKeyTarget(u32);

impl crate::authorized_keys::KeyTarget for PctKeyTarget {
    fn run(
        &self,
        argv: Vec<String>,
        input: Option<Vec<u8>>,
    ) -> contract::BoxFuture<'_, anyhow::Result<crate::authorized_keys::RunOut>> {
        Box::pin(async move {
            let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
            pct_exec_input(self.0, &argv, input.as_deref())
                .await
                .map_err(anyhow::Error::msg)
        })
    }
}

async fn execute_authorize_key(vmid: u32, user: &str, key: &[u8]) -> LxcPushResult {
    let Ok(key) = std::str::from_utf8(key) else {
        return LxcPushResult::refused("public key is not UTF-8");
    };
    if let Err(e) = utils::privileged::host_command("pct") {
        return LxcPushResult::refused(e.to_string());
    }
    let authorized = within_deadline(LXC_WRITE_DEADLINE, async {
        crate::authorized_keys::authorize(&PctKeyTarget(vmid), user, key)
            .await
            .map_err(|e| format!("{e:#}"))
    })
    .await;
    match authorized {
        Ok(out) => LxcPushResult {
            ok: true,
            error: String::new(),
            unchanged: !out.added,
            path: out.path,
        },
        Err(e) => LxcPushResult::refused(e),
    }
}

const LXC_WRITE_DEADLINE: Duration = Duration::from_secs(300);

const PCT_EXEC_STDOUT_CAP: usize = crate::authorized_keys::MAX_AUTHORIZED_KEYS_BYTES + 64 * 1024;

async fn within_deadline<T>(
    deadline: Duration,
    f: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(deadline, f)
        .await
        .unwrap_or_else(|_| Err(format!("guest write exceeded its {deadline:?} deadline")))
}

async fn write_in_ct(
    ct: &dyn crate::authorized_keys::KeyTarget,
    contents: &[u8],
    path: &str,
    mode: Option<&str>,
    owner: Option<&str>,
) -> Result<(), String> {
    let owner = split_owner(owner)
        .map(|(user, group)| group.map_or(user.clone(), |g| format!("{user}:{g}")));
    let mode = mode.filter(|m| !m.trim().is_empty()).map(str::trim);
    crate::authorized_keys::write_file(ct, contents, path, mode, owner.as_deref())
        .await
        .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorized_keys::STDIN_TO_FILE;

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
    async fn a_ct_step_writing_past_the_stdout_cap_is_refused() {
        let err = run_piped(sh("head -c 5000 /dev/zero"), &["head"], None, 100)
            .await
            .unwrap_err();
        assert!(err.contains("more than 100 bytes; refusing"), "{err}");
        let ok = run_piped(sh("cat"), &["cat"], Some(b"abc"), 100)
            .await
            .unwrap();
        assert_eq!(ok.stdout, "abc");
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
                vmid: 113,
                argv: vec!["apt-get".into(), "update".into()],
            })
            .is_ok()
        );
        assert!(
            validate(&LxcExecOp {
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
        for cmd in ["df", "cat", "ls", "stat", "head", "tail", "du"] {
            assert!(
                validate(&LxcExecOp {
                    vmid: 100,
                    argv: vec![cmd.into(), "/etc/os-release".into()],
                })
                .is_ok(),
                "{cmd} should be allowlisted"
            );
        }
        assert!(
            validate(&LxcExecOp {
                vmid: 100,
                argv: vec!["ps".into(), "-ef".into()],
            })
            .is_ok(),
            "ps should be allowlisted"
        );
        // A clearly-destructive command stays rejected.
        assert!(
            validate(&LxcExecOp {
                vmid: 100,
                argv: vec!["rm".into(), "-rf".into(), "/".into()],
            })
            .is_err()
        );
    }

    #[test]
    fn find_accepts_safe_readonly_expressions() {
        assert!(
            validate(&LxcExecOp {
                vmid: 100,
                argv: vec![
                    "find".into(),
                    "/var/log".into(),
                    "-maxdepth".into(),
                    "2".into(),
                    "-type".into(),
                    "f".into(),
                    "-size".into(),
                    "+10M".into(),
                    "-mtime".into(),
                    "-1".into(),
                    "-name".into(),
                    "*.log".into(),
                    "-print".into(),
                ],
            })
            .is_ok()
        );
        assert!(
            validate(&LxcExecOp {
                vmid: 100,
                argv: vec![
                    "find".into(),
                    "/var".into(),
                    "-newer".into(),
                    "/etc/hostname".into()
                ],
            })
            .is_ok()
        );
    }

    #[test]
    fn find_rejects_exec_and_delete_and_sensitive_paths() {
        let err = validate(&LxcExecOp {
            vmid: 100,
            argv: vec![
                "find".into(),
                "/tmp".into(),
                "-exec".into(),
                "rm".into(),
                "{}".into(),
                ";".into(),
            ],
        })
        .unwrap_err();
        assert!(err.contains("find"), "{err}");

        let err = validate(&LxcExecOp {
            vmid: 100,
            argv: vec!["find".into(), "/tmp".into(), "-delete".into()],
        })
        .unwrap_err();
        assert!(err.contains("find"), "{err}");

        let err = validate(&LxcExecOp {
            vmid: 100,
            argv: vec!["find".into(), "/root".into(), "-name".into(), "*".into()],
        })
        .unwrap_err();
        assert!(err.contains("sensitive"), "{err}");

        let err = validate(&LxcExecOp {
            vmid: 100,
            argv: vec![
                "find".into(),
                "/tmp".into(),
                "-newer".into(),
                "/etc/shadow".into(),
            ],
        })
        .unwrap_err();
        assert!(err.contains("sensitive"), "{err}");
    }

    #[test]
    fn allowlist_rejects_arbitrary_and_empty() {
        let err = validate(&LxcExecOp {
            vmid: 113,
            argv: vec!["/bin/sh".into(), "-c".into(), "rm -rf /".into()],
        })
        .unwrap_err();
        assert!(err.contains("not on the lxc-exec allowlist"), "{err}");

        let err = validate(&LxcExecOp {
            vmid: 113,
            argv: vec![],
        })
        .unwrap_err();
        assert!(err.contains("empty argv"), "{err}");
    }

    fn check(argv: &[&str]) -> Result<(), String> {
        validate(&LxcExecOp {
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
    fn rpm_is_limited_to_listing_installed_packages() {
        assert!(check(&["rpm", "-qa"]).is_ok());
        assert!(check(&["/usr/bin/rpm", "-qa"]).is_ok());
        assert!(check(&["rpm"]).is_err());
        assert!(check(&["rpm", "-i", "/tmp/evil.rpm"]).is_err());
        assert!(check(&["rpm", "-qa", "--qf", RPM_QA_FORMAT]).is_ok());
        assert!(check(&["rpm", "-qa", "--qf", "%{NAME}"]).is_err());
        assert!(check(&["rpm", "-qa", "--dbpath", "/tmp/x"]).is_err());
        assert!(check(&["rpm", "--eval", "%(id)"]).is_err());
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
    fn apk_package_management_allowed() {
        for argv in [
            &["apk", "update"][..],
            &["apk", "upgrade"],
            &["/sbin/apk", "update", "-q"],
            &["apk", "-q", "--no-cache", "upgrade"],
            &["apk", "add", "openssh"],
            &["apk", "add", "--no-cache", "openssh", "curl"],
            &["apk", "del", "openssh"],
            &["apk", "upgrade", "busybox"],
            &["apk", "info", "openssh"],
            &["apk", "search", "openssh"],
            &["apk", "list"],
        ] {
            assert!(check(argv).is_ok(), "{argv:?}: {:?}", check(argv));
        }
    }

    #[test]
    fn apk_injection_and_local_files_refused() {
        for argv in [
            &["apk"][..],
            &["apk", "-q"],
            &["apk", "fetch", "openssh"],
            &["apk", "update", "upgrade"],
            &["apk", "add", "/tmp/evil.apk"],
            &["apk", "add", "evil.apk"],
            &["apk", "add", "./x"],
            &["apk", "--root", "/tmp/x", "upgrade"],
            &["apk", "--repository=http://evil/", "add", "openssh"],
            &["apk", "-X", "http://evil/", "add", "openssh"],
            &["apk", "--allow-untrusted", "add", "openssh"],
            &["apk", "add", "-t", "virt", "openssh"],
            &["/tmp/apk", "update"],
        ] {
            assert!(check(argv).is_err(), "{argv:?}");
        }
    }

    #[test]
    fn openrc_service_management_allowed() {
        for argv in [
            &["rc-service", "sshd", "start"][..],
            &["rc-service", "sshd", "restart"],
            &["rc-service", "-q", "sshd", "status"],
            &["rc-service", "--ifexists", "sshd", "stop"],
            &["rc-service", "-e", "sshd"],
            &["rc-service", "-l"],
            &["/sbin/rc-service", "sshd", "reload"],
            &["rc-update", "add", "sshd", "default"],
            &["rc-update", "del", "sshd"],
            &["rc-update", "show"],
            &["rc-update", "-v", "show", "default"],
            &["rc-status"],
            &["rc-status", "-a"],
            &["rc-status", "default"],
            &["/bin/rc-status", "--servicelist"],
        ] {
            assert!(check(argv).is_ok(), "{argv:?}: {:?}", check(argv));
        }
    }

    #[test]
    fn openrc_unknown_verbs_and_paths_refused() {
        for argv in [
            &["rc-service"][..],
            &["rc-service", "sshd", "zap"],
            &["rc-service", "sshd", "describe", "extra"],
            &["rc-service", "/tmp/evil", "start"],
            &["rc-service", "../evil", "start"],
            &["rc-service", "-D", "sshd", "start"],
            &["rc-service", "-l", "sshd"],
            &["rc-update", "-u"],
            &["rc-update", "add", "/tmp/evil"],
            &["rc-update", "add", "-s", "x", "default"],
            &["rc-update", "evil"],
            &["rc-status", "/etc"],
            &["rc-status", "--evil"],
            &["/tmp/rc-service", "sshd", "start"],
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
    fn updaters_get_the_long_timeout() {
        let op = |argv: &[&str]| LxcExecOp {
            vmid: 100,
            argv: argv.iter().map(|s| s.to_string()).collect(),
        };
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

    #[test]
    fn push_destinations_restricted() {
        for path in [
            "/etc/systemd/system/container-getty@.service.d/autologin.conf",
            "/etc//systemd/system//container-getty@.service.d/autologin.conf",
            "/etc/./systemd/system/./container-getty@.service.d/autologin.conf",
        ] {
            assert!(validate_push_path(path).is_ok(), "{path}");
        }
        assert!(validate_push_path("/etc/inittab").is_ok());
        assert!(validate_push_path("/.pxarexclude").is_ok());
        assert!(validate_push_path("/var/lib/app/config.yml").is_ok());
        assert!(validate_push_path("/run/orca-update-backup.json").is_ok());
        assert!(validate_push_path("/run/systemd/system/orca-guest-update.service").is_ok());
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
            "/etc/profile.d/evil.sh",
            "/etc/ssh/sshd_config",
            "/run/systemd/system/evil.service",
            "/run/orca-update-backup.json.d/x",
            "/etc/apk/repositories",
            "/etc/apk/keys/evil.rsa.pub",
            "/etc/conf.d/sshd",
            "/etc/local.d/evil.start",
            "/etc/runlevels/default/evil",
            "/etc/sudoers",
            "/etc/sudoers.d/orca",
            "/etc//apk/repositories",
            "/etc/./apk/repositories",
            "/etc/apk/../apk/repositories",
            "/etc/apk/",
            "/etc/apk",
            "/etc//conf.d//sshd",
            "/etc/./local.d/./evil.start",
            "/etc/runlevels/",
            "/etc/sudoers/",
            "/./etc/sudoers.d/x",
            "/etc/systemd/system/evil.service",
            "/etc/systemd/system/container-getty@.service.d/evil.conf",
            "/etc/systemd/system.conf",
            "/etc/systemd/system/x.service.d/autologin.conf",
        ] {
            assert!(validate_push_path(path).is_err(), "{path}");
        }
    }

    type Call = (Vec<String>, Option<Vec<u8>>);

    #[derive(Default)]
    struct RecordingCt {
        calls: std::sync::Mutex<Vec<Call>>,
        fail_on: Option<&'static str>,
    }

    impl crate::authorized_keys::KeyTarget for RecordingCt {
        fn run(
            &self,
            argv: Vec<String>,
            input: Option<Vec<u8>>,
        ) -> contract::BoxFuture<'_, anyhow::Result<crate::authorized_keys::RunOut>> {
            let stdout = if argv[0] == "mktemp" {
                argv[2].replace("XXXXXX", "a1B2c3")
            } else {
                String::new()
            };
            let code = if Some(argv[0].as_str()) == self.fail_on {
                1
            } else {
                0
            };
            self.calls.lock().unwrap().push((argv, input));
            Box::pin(async move {
                Ok(crate::authorized_keys::RunOut {
                    exit_code: Some(code),
                    stdout,
                    ..Default::default()
                })
            })
        }
    }

    #[tokio::test]
    async fn host_root_never_writes_into_the_ct_so_a_bind_mount_symlink_cannot_redirect_it() {
        let ct = RecordingCt::default();
        write_in_ct(
            &ct,
            b"key\n",
            "/root/.ssh/authorized_keys",
            Some("0600"),
            Some("0:0"),
        )
        .await
        .unwrap();
        let calls = ct.calls.lock().unwrap().clone();
        let argv: Vec<Vec<String>> = calls.iter().map(|c| c.0.clone()).collect();
        let tmp = "/root/.ssh/.orca-push.a1B2c3";
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            argv,
            vec![
                s(&["mktemp", "--", "/root/.ssh/.orca-push.XXXXXX"]),
                s(&["sh", "-c", STDIN_TO_FILE, "sh", tmp]),
                s(&["chmod", "0600", "--", tmp]),
                s(&["chown", "-h", "0:0", "--", tmp]),
                s(&["mv", "-f", "--", tmp, "/root/.ssh/authorized_keys"]),
            ]
        );
        assert!(argv.iter().all(|a| a[0] != "push"), "no pct push");
        assert_eq!(
            calls[1].1.as_deref(),
            Some(&b"key\n"[..]),
            "bytes ride stdin"
        );
        assert!(
            calls
                .iter()
                .enumerate()
                .all(|(i, c)| (i == 1) == c.1.is_some())
        );
        assert!(
            !STDIN_TO_FILE.contains(tmp),
            "paths are positional, never interpolated"
        );
    }

    struct MktempCt(&'static str, std::sync::Mutex<Vec<String>>);

    impl crate::authorized_keys::KeyTarget for MktempCt {
        fn run(
            &self,
            argv: Vec<String>,
            _input: Option<Vec<u8>>,
        ) -> contract::BoxFuture<'_, anyhow::Result<crate::authorized_keys::RunOut>> {
            self.1.lock().unwrap().push(argv[0].clone());
            let stdout = self.0.to_string();
            Box::pin(async move {
                Ok(crate::authorized_keys::RunOut {
                    exit_code: Some(0),
                    stdout,
                    ..Default::default()
                })
            })
        }
    }

    #[tokio::test]
    async fn an_unexpected_mktemp_path_is_refused_before_any_write() {
        for out in [
            "/etc/shadow\n",
            "/etc/.orca-push.ab/../../shadow\n",
            "/etc/.orca-push.ab\n/etc/shadow\n",
            "/tmp/.orca-push.abcdef\n",
        ] {
            let ct = MktempCt(out, Default::default());
            let err = write_in_ct(&ct, b"x", "/etc/app.conf", None, Some("root"))
                .await
                .unwrap_err();
            assert!(err.contains("unexpected path"), "{out:?}: {err}");
            assert_eq!(*ct.1.lock().unwrap(), vec!["mktemp"], "{out:?}");
        }
    }

    #[tokio::test]
    async fn an_option_shaped_owner_is_refused_before_chown() {
        let ct = RecordingCt::default();
        let err = write_in_ct(
            &ct,
            b"x",
            "/etc/app.conf",
            None,
            Some("--reference=/etc/shadow"),
        )
        .await
        .unwrap_err();
        assert!(err.contains("not a valid owner"), "{err}");
        assert!(ct.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_in_ct_write_removes_the_staged_temp() {
        let ct = RecordingCt {
            fail_on: Some("mv"),
            ..Default::default()
        };
        let err = write_in_ct(&ct, b"x", "/etc/app.conf", None, None)
            .await
            .unwrap_err();
        assert!(err.contains("mv"), "{err}");
        let last = ct.calls.lock().unwrap().last().unwrap().0.clone();
        assert_eq!(last, vec!["rm", "-f", "--", "/etc/.orca-push.a1B2c3"]);
    }

    #[tokio::test]
    async fn a_hung_guest_write_hits_the_total_deadline() {
        let err = within_deadline(
            Duration::from_millis(20),
            std::future::pending::<Result<(), String>>(),
        )
        .await
        .unwrap_err();
        assert!(err.contains("20ms deadline"), "{err}");
    }

    #[test]
    fn the_stdout_cap_covers_a_full_authorized_keys_read() {
        const { assert!(PCT_EXEC_STDOUT_CAP > crate::authorized_keys::MAX_AUTHORIZED_KEYS_BYTES) };
    }

    #[test]
    fn parent_dir_and_mode() {
        assert_eq!(parent_dir("/root/.ssh/authorized_keys"), "/root/.ssh");
        assert_eq!(parent_dir("/etc//app/x.conf"), "/etc/app");
        assert_eq!(parent_dir("/.pxarexclude"), "/");
        assert!(validate_mode("0700").is_ok());
        assert!(validate_mode("755").is_ok());
        for bad in ["", "0800", "rwx", "07000", "-1"] {
            assert!(validate_mode(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn parent_mode_does_not_widen_the_push_allowlist() {
        let res = execute_privileged_lxc_push(LxcPushOp {
            vmid: 113,
            path: "/root/.ssh/authorized_keys".into(),
            contents: b"x".to_vec(),
            parent_mode: Some("0700".into()),
            ..Default::default()
        })
        .await;
        assert!(!res.ok);
        assert!(
            res.error.contains("outside the lxc-push allowlist"),
            "{}",
            res.error
        );
    }

    #[tokio::test]
    async fn authorize_key_never_spawns_pct_under_test() {
        let res = execute_privileged_lxc_push(LxcPushOp {
            vmid: 113,
            contents: b"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOrcaTestKey x".to_vec(),
            authorize_key_for: Some("root".into()),
            ..Default::default()
        })
        .await;
        assert!(!res.ok);
        assert!(
            res.error.contains("refusing to run host-mutating `pct`"),
            "{}",
            res.error
        );
    }

    #[test]
    fn an_older_helper_refuses_an_authorize_op_rather_than_clobbering() {
        let op = LxcPushOp {
            vmid: 113,
            authorize_key_for: Some("root".into()),
            ..Default::default()
        };
        assert!(validate_push_path(&op.path).is_err());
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
            ..Default::default()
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
            ..Default::default()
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

    #[tokio::test]
    async fn an_allowlisted_command_never_spawns_pct_under_test() {
        let res = execute_privileged_lxc(LxcExecOp {
            vmid: 113,
            argv: vec!["true".into()],
        })
        .await;
        assert!(!res.success);
        assert!(
            res.error.contains("refusing to run host-mutating `pct`"),
            "{}",
            res.error
        );
    }

    #[tokio::test]
    async fn a_valid_push_never_spawns_pct_under_test() {
        let res = execute_privileged_lxc_push(LxcPushOp {
            vmid: 113,
            path: "/etc/orca-test".into(),
            contents: b"x".to_vec(),
            mode: None,
            owner: None,
            ..Default::default()
        })
        .await;
        assert!(!res.ok);
        assert!(
            res.error.contains("refusing to run host-mutating `pct`"),
            "{}",
            res.error
        );
    }
}

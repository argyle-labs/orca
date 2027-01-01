use contract::OrcaError;
use std::time::Duration;
use tokio::process::Command;

use utils::privileged::{LXC_EXEC_HELPER_GRACE, LXC_EXEC_TIMEOUT};

const LXC_UPDATE_TIMEOUT: Duration = Duration::from_hours(1);

pub const LXC_EXEC_OUTPUT_CAP: usize = 1024 * 1024;

pub const ALLOWED_COMMANDS: &[&str] = &[
    "apt-get",
    "apt",
    "dpkg",
    "dpkg-query",
    "rpm",
    "systemctl",
    "true",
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

#[orca::object(no_schema, eq, verbatim)]
pub struct LxcExecOp {
    pub vmid: u32,
    pub argv: Vec<String>,
}

#[orca::object(no_schema, default, verbatim, no_clone)]
pub struct LxcExecResult {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    #[orca(optional)]
    pub error: Option<OrcaError>,
    pub stdout_b64: String,
    pub stderr_b64: String,
    pub stdout_len: usize,
    pub stderr_len: usize,
    #[orca(flatten)]
    pub truncation: Truncation,
}

pub use plugin_toolkit::lxc_exec::Truncation;

impl LxcExecResult {
    fn refused(msg: impl Into<OrcaError>) -> Self {
        Self {
            error: Some(msg.into()),
            ..Default::default()
        }
    }

    fn from_run(status: std::process::ExitStatus, stdout: &Captured, stderr: &Captured) -> Self {
        Self {
            success: status.success(),
            exit_code: status.code(),
            stdout: String::from_utf8_lossy(&stdout.bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr.bytes).into_owned(),
            error: None,
            stdout_b64: utils::encoding::base64_encode(&stdout.bytes),
            stderr_b64: utils::encoding::base64_encode(&stderr.bytes),
            stdout_len: stdout.bytes.len(),
            stderr_len: stderr.bytes.len(),
            truncation: Truncation {
                stdout_truncated: stdout.truncated,
                stderr_truncated: stderr.truncated,
            },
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
        .take(u64::try_from(cap).unwrap_or(u64::MAX))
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
        Ok((Ok(out), Ok(err), Ok(status))) => LxcExecResult::from_run(status, &out, &err),
        Ok((Err(e), _, _) | (_, Err(e), _)) => {
            LxcExecResult::refused(format!("read {what} output: {e}"))
        }
        Ok((_, _, Err(e))) => LxcExecResult::refused(format!("wait {what}: {e}")),
        Err(_) => {
            drop(child.start_kill());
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

fn resolve_command(prog: &str) -> Result<&'static str, OrcaError> {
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
        contract::refusal::denied(
            "lxc-exec",
            &format!(
                "refused command '{prog}': not on the lxc-exec allowlist ({})",
                ALLOWED_COMMANDS.join(", ")
            ),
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

fn refuse(cmd: &str, arg: &str) -> Result<(), OrcaError> {
    Err(OrcaError::invalid(format!(
        "refused {cmd} argument '{arg}'"
    )))
}

fn check_apt(cmd: &str, args: &[String]) -> Result<(), OrcaError> {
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
        } else if arg.contains('/') || has_extension(arg, "deb") {
            return refuse(cmd, arg);
        }
    }
    Ok(())
}

fn check_dpkg(args: &[String]) -> Result<(), OrcaError> {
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
        Err(OrcaError::invalid(
            "refused dpkg: only read-only query actions are allowed",
        ))
    }
}

fn check_dpkg_query(args: &[String]) -> Result<(), OrcaError> {
    args.iter()
        .find(|arg| DPKG_DENIED_LONG.contains(&long_name(arg)))
        .map_or(Ok(()), |arg| refuse("dpkg-query", arg))
}

pub const RPM_QA_FORMAT: &str = "%{NAME}\t%{EPOCH}:%{VERSION}-%{RELEASE}\n";

fn check_rpm(args: &[String]) -> Result<(), OrcaError> {
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["-qa"] => Ok(()),
        ["-qa", "--qf", format] if *format == RPM_QA_FORMAT => Ok(()),
        _ => Err(contract::refusal::denied(
            "lxc-exec",
            &format!(
                "refused rpm {}: only `rpm -qa` (optionally with the package-list --qf) is allowed",
                args.join(" ")
            ),
        )),
    }
}

fn check_systemctl(args: &[String]) -> Result<(), OrcaError> {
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

fn check_apk(args: &[String]) -> Result<(), OrcaError> {
    let mut subcommand = None;
    for arg in args {
        if is_option(arg) {
            if !APK_OPTIONS.contains(&arg.as_str()) {
                return refuse("apk", arg);
            }
        } else if let Some(sub) = subcommand {
            if sub == "update" || arg.contains('/') || has_extension(arg, "apk") {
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
        None => Err(OrcaError::invalid("refused apk: needs a subcommand")),
    }
}

fn is_rc_name(arg: &str) -> bool {
    !arg.is_empty() && !arg.contains('/') && !arg.starts_with('.')
}

fn check_rc_service(args: &[String]) -> Result<(), OrcaError> {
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
        _ => Err(contract::refusal::denied(
            "lxc-exec",
            &format!(
                "refused rc-service {}: needs <service> <{}>",
                args.join(" "),
                RC_SERVICE_ACTIONS.join("|")
            ),
        )),
    }
}

fn check_rc_update(args: &[String]) -> Result<(), OrcaError> {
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

fn check_rc_status(args: &[String]) -> Result<(), OrcaError> {
    args.iter()
        .find(|arg| {
            if is_option(arg) {
                !RC_STATUS_OPTIONS.contains(&arg.as_str())
            } else {
                !is_rc_name(arg)
            }
        })
        .map_or(Ok(()), |arg| refuse("rc-status", arg))
}

fn check_find(args: &[String]) -> Result<(), OrcaError> {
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
                return Err(OrcaError::invalid(format!(
                    "refused find path '{arg}': sensitive"
                )));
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
        if !arg.starts_with('/') || is_sensitive_path(arg) {
            return Err(OrcaError::invalid(format!(
                "refused find path '{arg}': must be absolute and not sensitive"
            )));
        }
    }
    Ok(())
}

fn check_update(prog: &str, args: &[String]) -> Result<(), OrcaError> {
    if prog != COMMUNITY_UPDATER {
        return Err(contract::refusal::denied(
            "lxc-exec",
            &format!("refused command '{prog}': the updater runs only as {COMMUNITY_UPDATER}"),
        ));
    }
    args.first().map_or(Ok(()), |arg| refuse("update", arg))
}

fn has_extension(arg: &str, ext: &str) -> bool {
    arg.rsplit_once('.').is_some_and(|(_, found)| found == ext)
}

const IN_GUEST_DEADLINE_GRACE: Duration = Duration::from_secs(5);

const DEADLINE_PREFIX: [&str; 3] = ["timeout", "-s", "KILL"];

fn split_deadline(argv: &[String]) -> Result<(Option<u64>, &[String]), OrcaError> {
    let Some(head) = argv.get(..DEADLINE_PREFIX.len()) else {
        return Ok((None, argv));
    };
    if head.first().map(String::as_str) != Some(DEADLINE_PREFIX[0]) {
        return Ok((None, argv));
    }
    let secs = argv
        .get(DEADLINE_PREFIX.len())
        .filter(|_| head.iter().zip(DEADLINE_PREFIX).all(|(a, b)| a == b))
        .and_then(|n| {
            n.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| n.parse::<u64>().ok())
        })
        .flatten()
        .filter(|n| (1..=LXC_UPDATE_TIMEOUT.as_secs()).contains(n))
        .ok_or_else(|| {
            OrcaError::invalid(
                "refused deadline prefix: only `timeout -s KILL <seconds>` is allowed",
            )
        })?;
    Ok((
        Some(secs),
        argv.get(DEADLINE_PREFIX.len() + 1..).unwrap_or_default(),
    ))
}

fn exec_timeout(op: &LxcExecOp) -> Duration {
    let (deadline, argv) = split_deadline(&op.argv).unwrap_or((None, &op.argv));
    let default = match argv.first().map(|p| resolve_command(p)) {
        Some(Ok("apk" | "update")) => LXC_UPDATE_TIMEOUT,
        _ => LXC_EXEC_TIMEOUT,
    };
    deadline.map_or(default, |secs| {
        default.min(Duration::from_secs(secs) + IN_GUEST_DEADLINE_GRACE)
    })
}

fn is_sensitive_path(path: &str) -> bool {
    path.split('/').any(|seg| seg == ".." || seg == ".ssh")
        || SENSITIVE_PATHS.iter().any(|p| {
            path.strip_prefix(p)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '.', '-']))
        })
        || (path.starts_with("/etc/ssh/") && path.contains("_key") && !has_extension(path, "pub"))
}

fn check_read(cmd: &str, args: &[String]) -> Result<(), OrcaError> {
    let path = args.iter().find(|arg| {
        !is_option(arg)
            && arg.as_str() != "--"
            && arg.parse::<u64>().is_err()
            && (!arg.starts_with('/') || is_sensitive_path(arg))
    });
    path.map_or(Ok(()), |arg| {
        Err(OrcaError::invalid(format!(
            "refused {cmd} path '{arg}': must be absolute and not sensitive"
        )))
    })
}

pub fn validate(op: &LxcExecOp) -> Result<(), OrcaError> {
    let (_, argv) = split_deadline(&op.argv)?;
    let prog = argv
        .first()
        .ok_or_else(|| "empty argv: no command to run".to_owned())?;
    let cmd = resolve_command(prog)?;
    let args = argv.get(1..).unwrap_or_default();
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

pub async fn execute_privileged_lxc(op: LxcExecOp) -> LxcExecResult {
    if let Err(e) = validate(&op) {
        return LxcExecResult::refused(e);
    }
    let mut cmd = match utils::privileged::host_command("pct") {
        Ok(c) => c,
        Err(e) => return LxcExecResult::refused(e.to_string()),
    };

    let mut pct_argv: Vec<String> = vec!["exec".to_owned(), op.vmid.to_string(), "--".to_owned()];
    pct_argv.extend(op.argv.iter().cloned());

    cmd.args(&pct_argv);
    run_capped(cmd, "pct exec", exec_timeout(&op), LXC_EXEC_OUTPUT_CAP).await
}

const LXC_PUSH_MAX_BYTES: usize = 8 * 1024 * 1024;

const LXC_PUSH_TIMEOUT: Duration = Duration::from_mins(1);

#[orca::object(no_schema, eq, verbatim, no_debug)]
pub struct LxcPushOp {
    pub vmid: u32,
    pub path: String,
    pub contents: Vec<u8>,
    pub mode: Option<String>,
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

#[orca::object(no_schema, default, verbatim, no_clone)]
pub struct LxcPushResult {
    pub ok: bool,
    #[orca(optional)]
    pub error: Option<OrcaError>,
}

impl LxcPushResult {
    const fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }
    fn refused(msg: impl Into<OrcaError>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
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

const PUSH_SYSTEMD_AUTOLOGIN: &str =
    "/etc/systemd/system/container-getty@.service.d/autologin.conf";

fn split_owner(owner: Option<&str>) -> Option<(String, Option<String>)> {
    let raw = owner?.trim();
    if raw.is_empty() {
        return None;
    }
    match raw.split_once(':') {
        Some((u, g)) if !g.trim().is_empty() => {
            Some((u.trim().to_owned(), Some(g.trim().to_owned())))
        }
        Some((u, _)) => Some((u.trim().to_owned(), None)),
        None => Some((raw.to_owned(), None)),
    }
}

fn validate_push_path(path: &str) -> Result<(), OrcaError> {
    if !path.starts_with('/') {
        return Err(OrcaError::invalid(format!(
            "guest path '{path}' is not absolute"
        )));
    }
    if path.split('/').any(|seg| seg == "..") {
        return Err(OrcaError::invalid(format!(
            "guest path '{path}' contains a '..' component"
        )));
    }
    let path = normalize_guest_path(path);
    let path = path.as_str();
    if path == PUSH_SYSTEMD_AUTOLOGIN {
        return Ok(());
    }
    if !PUSH_ALLOWED_PREFIXES.iter().any(|p| path.starts_with(p))
        && !PUSH_ALLOWED_FILES.contains(&path)
    {
        return Err(contract::refusal::denied(
            "lxc-push",
            &format!(
                "guest path '{path}' is outside the lxc-push allowlist ({})",
                PUSH_ALLOWED_PREFIXES.join(", ")
            ),
        ));
    }
    let denied = PUSH_DENIED_PREFIXES
        .iter()
        .any(|p| path.starts_with(p) || path == p.trim_end_matches('/'));
    if is_sensitive_path(path) || denied {
        return Err(OrcaError::invalid(format!(
            "guest path '{path}' is a protected location"
        )));
    }
    Ok(())
}

fn normalize_guest_path(path: &str) -> String {
    let segs: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    format!("/{}", segs.join("/"))
}

fn push_staging_dir() -> Result<std::path::PathBuf, String> {
    let dir = contract::config::paths::state_dir()
        .map_err(|e| format!("resolve orca state dir: {e}"))?
        .join("lxc-push");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create staging dir: {e}"))?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .map_err(|e| format!("chmod staging dir: {e}"))?;
    Ok(dir)
}

struct TempFileGuard(std::path::PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0) {
            tracing::warn!(path = %self.0.display(), error = %e, "unlink lxc-push host temp");
        }
    }
}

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

async fn guest_path_is_symlink(vmid: u32, path: &str) -> bool {
    let Ok(mut cmd) = utils::privileged::host_command("pct") else {
        return true;
    };
    let probe = cmd
        .args([
            "exec",
            &vmid.to_string(),
            "--",
            "stat",
            "-c",
            "%F",
            "--",
            path,
        ])
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output();
    match tokio::time::timeout(LXC_PUSH_TIMEOUT, probe).await {
        Ok(Ok(out)) => String::from_utf8_lossy(&out.stdout).trim() == "symbolic link",
        _ => false,
    }
}

pub async fn execute_privileged_lxc_push(op: LxcPushOp) -> LxcPushResult {
    match push_into_guest(&op).await {
        Ok(()) => LxcPushResult::ok(),
        Err(refusal) => LxcPushResult::refused(refusal),
    }
}

async fn push_into_guest(op: &LxcPushOp) -> Result<(), OrcaError> {
    validate_push_path(&op.path)?;
    if op.contents.len() > LXC_PUSH_MAX_BYTES {
        return Err(format!(
            "contents {} bytes exceeds the {LXC_PUSH_MAX_BYTES}-byte push cap",
            op.contents.len()
        )
        .into());
    }
    let push = utils::privileged::host_command("pct").map_err(|e| e.to_string())?;
    if guest_path_is_symlink(op.vmid, &op.path).await {
        return Err(format!(
            "guest path '{}' is a symlink; refusing to follow it",
            op.path
        )
        .into());
    }
    let staged = stage_push_contents(&push_staging_dir()?, &op.contents)?;
    run_pct_push(push, &pct_push_argv(op, &staged.0))
        .await
        .map_err(OrcaError::from)
}

fn stage_push_contents(dir: &std::path::Path, contents: &[u8]) -> Result<TempFileGuard, String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let name = format!(
        "push-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let host_tmp = dir.join(name);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&host_tmp)
        .map_err(|e| format!("create host temp file: {e}"))?;
    let guard = TempFileGuard(host_tmp);
    f.write_all(contents)
        .and_then(|()| f.flush())
        .map_err(|e| format!("write host temp file: {e}"))?;
    Ok(guard)
}

fn pct_push_argv(op: &LxcPushOp, host_tmp: &std::path::Path) -> Vec<String> {
    let mut argv: Vec<String> = vec![
        "push".to_owned(),
        op.vmid.to_string(),
        host_tmp.to_string_lossy().into_owned(),
        op.path.clone(),
    ];
    if let Some(mode) = op.mode.as_deref().filter(|m| !m.trim().is_empty()) {
        argv.push("--perms".to_owned());
        argv.push(mode.trim().to_owned());
    }
    if let Some((user, group)) = split_owner(op.owner.as_deref()) {
        argv.push("--user".to_owned());
        argv.push(user);
        if let Some(group) = group {
            argv.push("--group".to_owned());
            argv.push(group);
        }
    }
    argv
}

async fn run_pct_push(mut push: Command, argv: &[String]) -> Result<(), String> {
    let child = push
        .args(argv)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn pct: {e}"))?;
    match tokio::time::timeout(LXC_PUSH_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) if out.status.success() => Ok(()),
        Ok(Ok(out)) => Err(format!(
            "pct push exit {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Ok(Err(e)) => Err(format!("wait pct: {e}")),
        Err(_) => Err(format!(
            "pct push timed out after {}s — killed",
            LXC_PUSH_TIMEOUT.as_secs()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(error: Option<&OrcaError>) -> &str {
        error.map_or("", |e| e.message.as_str())
    }

    fn sh(script: &str) -> Command {
        let mut cmd = Command::from(utils::command::new("sh"));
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
        assert_eq!(r.truncation, Truncation::default());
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
        assert!(r.truncation.stdout_truncated);
        assert_eq!(r.stderr_len, 10);
        assert!(!r.truncation.stderr_truncated);
    }

    #[tokio::test]
    async fn a_timeout_kills_the_child() {
        let started = std::time::Instant::now();
        let r = run_capped(sh("sleep 30"), "sh", Duration::from_millis(200), 1024).await;
        assert!(why(r.error.as_ref()).contains("timed out"), "{r:?}");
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
        assert!(err.message.contains("find"), "{err}");

        let err = validate(&LxcExecOp {
            vmid: 100,
            argv: vec!["find".into(), "/tmp".into(), "-delete".into()],
        })
        .unwrap_err();
        assert!(err.message.contains("find"), "{err}");

        let err = validate(&LxcExecOp {
            vmid: 100,
            argv: vec!["find".into(), "/root".into(), "-name".into(), "*".into()],
        })
        .unwrap_err();
        assert!(err.message.contains("sensitive"), "{err}");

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
        assert!(err.message.contains("sensitive"), "{err}");
    }

    #[test]
    fn allowlist_rejects_arbitrary_and_empty() {
        let err = validate(&LxcExecOp {
            vmid: 113,
            argv: vec!["/bin/sh".into(), "-c".into(), "rm -rf /".into()],
        })
        .unwrap_err();
        assert!(err.message.contains("permission denied (ref "), "{err}");

        let err = validate(&LxcExecOp {
            vmid: 113,
            argv: vec![],
        })
        .unwrap_err();
        assert!(err.message.contains("empty argv"), "{err}");
    }

    fn check(argv: &[&str]) -> Result<(), OrcaError> {
        validate(&LxcExecOp {
            vmid: 100,
            argv: argv.iter().map(ToString::to_string).collect(),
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
    fn only_the_fixed_deadline_prefix_is_accepted() {
        assert!(check(&["timeout", "-s", "KILL", "30", "cat", "/etc/os-release"]).is_ok());
        assert!(check(&["timeout", "-s", "KILL", "30", "sh", "-c", "x"]).is_err());
        assert!(check(&["timeout", "-s", "TERM", "30", "cat", "/etc/os-release"]).is_err());
        assert!(check(&["timeout", "-s", "KILL", "0", "cat", "/etc/os-release"]).is_err());
        assert!(check(&["timeout", "-s", "KILL", "+3", "cat", "/etc/os-release"]).is_err());
        assert!(check(&["timeout", "-s", "KILL", "30"]).is_err());
        assert!(check(&["timeout", "30", "cat", "/etc/os-release"]).is_err());
    }

    #[test]
    fn a_deadline_prefix_bounds_the_host_side_timeout() {
        let op = |argv: &[&str]| LxcExecOp {
            vmid: 100,
            argv: argv.iter().map(ToString::to_string).collect(),
        };
        assert_eq!(
            exec_timeout(&op(&["timeout", "-s", "KILL", "10", "apk", "upgrade"])),
            Duration::from_secs(10) + IN_GUEST_DEADLINE_GRACE
        );
        assert_eq!(
            exec_timeout(&op(&["timeout", "-s", "KILL", "99999", "curl"])),
            LXC_EXEC_TIMEOUT
        );
    }

    #[test]
    fn updaters_get_the_long_timeout() {
        let op = |argv: &[&str]| LxcExecOp {
            vmid: 100,
            argv: argv.iter().map(ToString::to_string).collect(),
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

    #[test]
    fn split_owner_variants() {
        assert_eq!(
            split_owner(Some("root:root")),
            Some(("root".to_owned(), Some("root".to_owned())))
        );
        assert_eq!(split_owner(Some("root")), Some(("root".to_owned(), None)));
        assert_eq!(split_owner(Some("root:")), Some(("root".to_owned(), None)));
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
        assert!(
            why(res.error.as_ref()).contains("not absolute"),
            "{}",
            why(res.error.as_ref())
        );
    }

    #[tokio::test]
    async fn refused_command_never_spawns_pct() {
        let res = execute_privileged_lxc(LxcExecOp {
            vmid: 113,
            argv: vec!["curl".into(), "evil.example".into()],
        })
        .await;
        assert!(!res.success);
        assert!(
            why(res.error.as_ref()).contains("permission denied (ref "),
            "{}",
            why(res.error.as_ref())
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
            why(res.error.as_ref()).contains("refusing to run host-mutating `pct`"),
            "{}",
            why(res.error.as_ref())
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
        })
        .await;
        assert!(!res.ok);
        assert!(
            why(res.error.as_ref()).contains("refusing to run host-mutating `pct`"),
            "{}",
            why(res.error.as_ref())
        );
    }
}

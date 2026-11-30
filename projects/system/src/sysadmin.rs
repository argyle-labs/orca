//! Host-level lifecycle helpers backing `system.uninstall{action=kill}` (this
//! file) and the service-user bootstrap path used by
//! `system.install{action=install}` (in `commands.rs`).
//!
//! Service-user creation / group management / linger / SSH key install are
//! exposed as `pub(crate)` helpers so the create tool can drive them.
//! There is no dedicated `system.bootstrap` orca_tool — create owns that
//! responsibility now.

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;
use colored::Colorize;
use contract::config::APP_NAME;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SystemKillOutput {
    pub killed_patterns: Vec<String>,
}

/// Kill stale orca runtime processes (mcp-serve, daemon start) so a binary
/// swap is picked up by their clients on next call. Safe to run before any
/// deploy; no-op when nothing matches. Backs `system.uninstall{action=kill}`.
pub(crate) fn kill_stale() -> SystemKillOutput {
    let mut killed = Vec::new();
    for pat in STALE_PATTERNS {
        let status = Command::new("pkill").arg("-f").arg(pat).status();
        match status {
            Ok(s) if s.success() => {
                println!("→ killed processes matching '{pat}'");
                killed.push((*pat).to_string());
            }
            Ok(_) => {}
            Err(e) => eprintln!("warn: pkill '{pat}' failed: {e}"),
        }
    }
    SystemKillOutput {
        killed_patterns: killed,
    }
}

const STALE_PATTERNS: &[&str] = &["orca mcp-serve", "orca daemon"];

/// Result of a selective `mcp-serve` reap: which pids were signalled and how
/// many same-binary instances were intentionally left running.
pub(crate) struct ReapOutcome {
    /// Pids that were sent SIGTERM (stale — started before the deploy boundary).
    pub killed: Vec<u32>,
    /// Count of matching `mcp-serve` processes left alone because they started
    /// at/after the boundary (i.e. already on the freshly-installed binary, or
    /// a client that reconnected mid-deploy).
    pub spared: usize,
}

/// True when `(cmd, name)` identifies an `orca mcp-serve` stdio server.
///
/// Matches on the binary identity (process name is `orca`, or argv[0]'s
/// basename is `orca`) plus an `mcp-serve` argument — mirrors the
/// `"orca mcp-serve"` entry in [`STALE_PATTERNS`] but as a structured
/// predicate so the deploy reap can be selective rather than a blanket
/// `pkill`. Pure and platform-independent so it is unit-testable.
fn is_mcp_serve(cmd: &[String], name: &str) -> bool {
    let looks_like_orca = name == APP_NAME
        || cmd
            .first()
            .and_then(|arg0| arg0.rsplit('/').next())
            .is_some_and(|base| base == APP_NAME);
    looks_like_orca && cmd.iter().any(|arg| arg == "mcp-serve")
}

/// Terminate `orca mcp-serve` processes that started before `boundary_unix`
/// (epoch seconds) — i.e. instances running a binary image from before the
/// just-completed deploy. Their MCP clients (Claude Code) respawn a fresh
/// server on the new binary at the next reconnect.
///
/// Same-binary instances (start time at/after the boundary) and this process
/// itself are left untouched, so a deploy never severs a session that already
/// reconnected, and the daemon — which carries `daemon`, not `mcp-serve` — is
/// out of scope here (it is restarted separately by the supervisor reinstall).
#[cfg(unix)]
pub(crate) fn reap_stale_mcp_serve(boundary_unix: u64) -> ReapOutcome {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};

    let self_pid = std::process::id();
    let mut sys = System::new_with_specifics(
        RefreshKind::new().with_processes(ProcessRefreshKind::everything()),
    );
    sys.refresh_processes(ProcessesToUpdate::All, true);

    let mut killed = Vec::new();
    let mut spared = 0;
    for proc in sys.processes().values() {
        let pid = proc.pid().as_u32();
        if pid == self_pid {
            continue;
        }
        let name = proc.name().to_string_lossy();
        let cmd: Vec<String> = proc
            .cmd()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        if !is_mcp_serve(&cmd, &name) {
            continue;
        }
        if proc.start_time() >= boundary_unix {
            spared += 1;
            continue;
        }
        if send_sigterm(pid) {
            killed.push(pid);
        }
    }
    ReapOutcome { killed, spared }
}

#[cfg(not(unix))]
pub(crate) fn reap_stale_mcp_serve(_boundary_unix: u64) -> ReapOutcome {
    ReapOutcome {
        killed: Vec::new(),
        spared: 0,
    }
}

#[cfg(unix)]
fn send_sigterm(pid: u32) -> bool {
    Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Default home directory when `system.install --service-user <u>` is
/// called without an explicit `--home-dir`. The user name itself is
/// already required at the call site, so no default constant is needed.
pub(crate) const DEFAULT_SERVICE_HOME: &str = "/var/lib/orca";

/// Create the orca service user and configure SSH access. Idempotent.
/// Designed to run as root immediately after the binary is placed, before
/// `daemon install --service-user orca`. Driven by `system.install` —
/// there is no standalone `system.bootstrap` orca_tool.
#[cfg(target_os = "linux")]
pub(crate) fn bootstrap(admin_pubkey: Option<String>, user: &str, home_dir: &str) -> Result<()> {
    validate_shell_safe("--service-user", user)?;
    validate_shell_safe("--home-dir", home_dir)?;

    let user_exists = utils::user::uid_for_name(user)?.is_some();

    if user_exists {
        println!("{} user '{user}' already exists", "-".dimmed());
    } else {
        create_service_user(user, home_dir)?;
        add_to_groups(user);
    }

    // A matching primary group MUST exist for the later `chown <user>:<user>`
    // in `daemon::install`. `useradd` (Debian/Arch) creates it implicitly, but
    // BusyBox `adduser` (Alpine) does not — and on a re-install where the user
    // already exists we skip `create_service_user` entirely, so the group can
    // be permanently absent. Ensure it unconditionally (idempotent).
    ensure_service_group(user);

    enable_linger(user);

    // Grant the daemon its scoped privileged helpers: applying autofs config
    // (write /etc/auto.* + restart autofs) and running verified plugins'
    // privileged ops. Without these the storage self-heal / failover surface
    // and plugin root ops are inert (the daemon runs unprivileged). Best-effort:
    // a failure here shouldn't abort the whole install.
    if let Err(e) = install_autofs_sudoers(user) {
        eprintln!(
            "{} sudoers drop-in NOT installed; privileged helpers stay inert: {e:#}",
            "!".yellow()
        );
    }

    if let Some(pk) = admin_pubkey {
        install_ssh_key(user, home_dir, &pk)?;
    }

    println!("{} bootstrap: user={user}, home={home_dir}", "✓".green());
    Ok(())
}

/// Install `/etc/sudoers.d/orca`: NOPASSWD grants letting the service user run
/// exactly `<orca> admin storage-apply` and `<orca> admin plugin-apply` (plus
/// the LXC helpers on Proxmox, and `admin cron-apply` when the
/// `/etc/orca/cron-users` allow-list exists) as root, where `<orca>` is this binary's real
/// path, the same one the daemon invokes. No argument wildcards: payloads ride
/// on stdin. The drop-in is validated with `visudo -cf` before it is moved into
/// place, so a broken one can never wedge sudo. On Unraid, where `/etc` is
/// RAM-backed, the validated drop-in is also kept on the flash drive and
/// re-installed at boot from a marked block in `/boot/config/go`.
#[cfg(target_os = "linux")]
fn install_autofs_sudoers(user: &str) -> Result<()> {
    require_service_user(user)?;
    if !is_root() {
        anyhow::bail!("must be root to write /etc/sudoers.d");
    }

    refresh_privileged_copy()?;
    let (binary, is_proxmox, cron) = sudoers_inputs()?;
    check_binary_trust(std::path::Path::new(&binary))?;
    let contents = sudoers_contents(user, &binary, is_proxmox, cron);
    install_sudoers_drop_in(&contents)?;

    if crate::update::is_unraid()
        && let Err(e) = persist_sudoers_on_unraid(&contents)
    {
        eprintln!(
            "{} sudoers will not survive a reboot on this Unraid host: {e:#}",
            "!".yellow()
        );
    }

    println!(
        "{} sudoers: {user} may run '{binary} admin storage-apply' + 'admin plugin-apply' + 'admin plugin-trust-signed' + 'admin unit-migrate'{}{}",
        "✓".green(),
        if cron { " + 'admin cron-apply'" } else { "" },
        if is_proxmox {
            " + 'admin lxc-exec' + 'admin lxc-push' + 'admin lxc-dev-passthrough'"
        } else {
            ""
        }
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn sudoers_inputs() -> Result<(String, bool, bool)> {
    let is_proxmox = std::path::Path::new("/etc/pve").is_dir();
    let cron = std::path::Path::new(crate::cron::CRON_USERS_ALLOWLIST).exists();
    Ok((utils::path::PRIVILEGED_BIN.to_string(), is_proxmox, cron))
}

#[cfg(target_os = "linux")]
fn privileged_source() -> Result<Option<Vec<u8>>> {
    let exe = crate::update::current_binary_path()?;
    let exe = exe
        .canonicalize()
        .with_context(|| format!("canonicalize {}", exe.display()))?;
    if exe == std::path::Path::new(utils::path::PRIVILEGED_BIN) {
        return Ok(None);
    }
    std::fs::read(&exe)
        .map(Some)
        .with_context(|| format!("read {}", exe.display()))
}

#[cfg(target_os = "linux")]
fn privileged_copy_stale(unraid: bool) -> Result<bool> {
    let Some(source) = privileged_source()? else {
        return Ok(false);
    };
    let mut copies = vec![std::fs::read(utils::path::PRIVILEGED_BIN).ok()];
    if unraid {
        copies.push(std::fs::read(UNRAID_PRIVILEGED_COPY).ok());
    }
    Ok(copies_stale(&source, &copies))
}

#[cfg(any(target_os = "linux", test))]
fn copies_stale(source: &[u8], copies: &[Option<Vec<u8>>]) -> bool {
    copies.iter().any(|c| c.as_deref() != Some(source))
}

#[cfg(target_os = "linux")]
fn refresh_privileged_copy() -> Result<()> {
    let Some(source) = privileged_source()? else {
        return Ok(());
    };
    if std::fs::read(utils::path::PRIVILEGED_BIN).ok().as_deref() == Some(source.as_slice()) {
        return Ok(());
    }
    install_privileged_copy(&source)
}

#[cfg(target_os = "linux")]
fn install_privileged_copy(bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let bin = std::path::Path::new(utils::path::PRIVILEGED_BIN);
    let dir = bin
        .parent()
        .context("privileged binary path has no parent")?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    std::os::unix::fs::chown(dir, Some(0), Some(0))
        .with_context(|| format!("chown {}", dir.display()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("chmod {}", dir.display()))?;
    write_atomic(bin, bytes, 0o755)?;
    std::os::unix::fs::chown(bin, Some(0), Some(0))
        .with_context(|| format!("chown {}", bin.display()))?;
    println!(
        "{} privileged copy installed at {}",
        "✓".green(),
        bin.display()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn privileged_copy_after_update(bytes: &[u8]) {
    let bin = std::path::Path::new(utils::path::PRIVILEGED_BIN);
    if !bin.exists() {
        return;
    }
    if !is_root() {
        if std::fs::read(bin).ok().as_deref() != Some(bytes) {
            println!(
                "[orca] privileged copy {} stale — run `sudo orca identity privilege repair`",
                bin.display()
            );
        }
        return;
    }
    let refreshed = install_privileged_copy(bytes).and_then(|()| {
        if crate::update::is_unraid() {
            persist_privileged_on_unraid(bytes)
        } else {
            Ok(())
        }
    });
    if let Err(e) = refreshed {
        eprintln!(
            "[orca] privileged copy {} NOT refreshed: {e:#}; run `sudo orca identity privilege repair`",
            bin.display()
        );
    }
}

#[cfg(target_os = "linux")]
fn install_sudoers_drop_in(contents: &str) -> Result<()> {
    let path = std::path::Path::new(SUDOERS_DROP_IN);
    // sudo skips drop-in names containing '.', so the staged file is inert
    // until the rename.
    let staged = std::path::PathBuf::from(format!(
        "/etc/sudoers.d/.orca.incoming.{}",
        std::process::id()
    ));
    write_validated_sudoers(&staged, contents)?;
    std::fs::rename(&staged, path).with_context(|| format!("install {}", path.display()))
}

#[cfg(any(target_os = "linux", test))]
const SUDOERS_KEYWORDS: &[&str] = &[
    "all",
    "defaults",
    "user_alias",
    "runas_alias",
    "host_alias",
    "cmnd_alias",
    "cmd_alias",
];

#[cfg(any(target_os = "linux", test))]
fn validate_service_user(user: &str) -> Result<()> {
    let mut chars = user.chars();
    let shape_ok = user.len() <= 32
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if !shape_ok {
        anyhow::bail!("service user '{user}' must match ^[a-z_][a-z0-9_-]{{0,31}}$");
    }
    if SUDOERS_KEYWORDS.contains(&user) {
        anyhow::bail!("service user '{user}' is a sudoers keyword");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn require_service_user(user: &str) -> Result<()> {
    validate_service_user(user)?;
    if utils::user::uid_for_name(user)?.is_none() {
        anyhow::bail!("service user '{user}' does not exist on this host");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_binary_trust(binary: &std::path::Path) -> Result<()> {
    utils::privileged::check_trusted(binary).map_err(|e| {
        anyhow::anyhow!(
            "refusing a NOPASSWD grant on {}: {e}, so a non-root user could replace it; \
             run `sudo orca identity privilege repair` to install the root-owned copy at {}",
            binary.display(),
            utils::path::PRIVILEGED_BIN
        )
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct SudoersRepairPlan {
    pub user: String,
    pub path: String,
    pub current: Option<String>,
    pub rendered: String,
    pub diff: Vec<String>,
    pub up_to_date: bool,
    pub unraid: bool,
    pub flash_copy_current: bool,
    pub go_block_current: bool,
    pub privileged_copy_current: bool,
    pub executed: bool,
}

impl SudoersRepairPlan {
    pub fn needs_repair(&self) -> bool {
        !(self.up_to_date
            && self.flash_copy_current
            && self.go_block_current
            && self.privileged_copy_current)
    }
}

#[cfg(any(target_os = "linux", test))]
fn sudoers_grant(line: &str) -> Option<(&str, &str)> {
    let (user, rest) = line.trim().split_once(' ')?;
    validate_service_user(user).ok()?;
    let rest = rest.strip_prefix("ALL=(root) NOPASSWD: ")?;
    let binary = rest.split(' ').next().filter(|b| b.starts_with('/'))?;
    Some((user, binary))
}

#[cfg(any(target_os = "linux", test))]
fn sudoers_user(drop_in: &str) -> Option<String> {
    drop_in
        .lines()
        .find_map(sudoers_grant)
        .map(|(u, _)| u.to_string())
}

#[cfg(any(target_os = "linux", test))]
fn sudoers_granted_binary(drop_in: &str) -> Option<String> {
    drop_in
        .lines()
        .find_map(sudoers_grant)
        .map(|(_, b)| b.to_string())
}

#[cfg(any(target_os = "linux", test))]
fn sudoers_diff(current: &str, rendered: &str) -> Vec<String> {
    let removed = current
        .lines()
        .filter(|l| !rendered.lines().any(|r| r == *l))
        .map(|l| format!("-{l}"));
    let added = rendered
        .lines()
        .filter(|l| !current.lines().any(|c| c == *l))
        .map(|l| format!("+{l}"));
    removed.chain(added).collect()
}

#[cfg(any(target_os = "linux", test))]
fn plan_sudoers(
    user: &str,
    current: Option<String>,
    rendered: String,
    unraid: bool,
    flash: Option<&str>,
    go: Option<&str>,
    privileged_copy_current: bool,
) -> SudoersRepairPlan {
    SudoersRepairPlan {
        user: user.to_string(),
        path: SUDOERS_DROP_IN.to_string(),
        diff: sudoers_diff(current.as_deref().unwrap_or(""), &rendered),
        up_to_date: current.as_deref() == Some(rendered.as_str()),
        unraid,
        flash_copy_current: !unraid || flash == Some(rendered.as_str()),
        go_block_current: !unraid || go.is_some_and(|g| with_go_block(g).is_none()),
        privileged_copy_current,
        current,
        rendered,
        executed: false,
    }
}

#[cfg(target_os = "linux")]
fn read_drop_in() -> Result<Option<String>> {
    match std::fs::read_to_string(SUDOERS_DROP_IN) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| {
            format!(
                "read {SUDOERS_DROP_IN}: run `sudo orca identity privilege repair` as root from the CLI"
            )
        }),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn sudoers_repair(user: Option<String>, execute: bool) -> Result<SudoersRepairPlan> {
    let current = read_drop_in()?;
    let Some(user) = user.or_else(|| current.as_deref().and_then(sudoers_user)) else {
        anyhow::bail!("{SUDOERS_DROP_IN} does not name a service user; pass --service-user");
    };
    require_service_user(&user)?;
    let (binary, is_proxmox, cron) = sudoers_inputs()?;
    let rendered = sudoers_contents(&user, &binary, is_proxmox, cron);
    let unraid = crate::update::is_unraid();
    let flash = std::fs::read_to_string(UNRAID_SUDOERS_COPY).ok();
    let go = std::fs::read_to_string(UNRAID_GO).ok();
    let mut plan = plan_sudoers(
        &user,
        current,
        rendered,
        unraid,
        flash.as_deref(),
        go.as_deref(),
        !privileged_copy_stale(unraid)?,
    );
    if !execute || !plan.needs_repair() {
        return Ok(plan);
    }
    if !is_root() {
        anyhow::bail!("must be root to write /etc/sudoers.d");
    }
    refresh_privileged_copy()?;
    check_binary_trust(std::path::Path::new(&binary))?;
    if !plan.up_to_date {
        install_sudoers_drop_in(&plan.rendered)?;
    }
    if unraid && !(plan.flash_copy_current && plan.go_block_current && plan.privileged_copy_current)
    {
        persist_sudoers_on_unraid(&plan.rendered)?;
    }
    plan.executed = true;
    Ok(plan)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn sudoers_repair(_user: Option<String>, _execute: bool) -> Result<SudoersRepairPlan> {
    anyhow::bail!("the orca sudoers drop-in is only managed on Linux")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum SudoersCheck {
    Drift { user: String, diff: Vec<String> },
    UnsafeBinary { user: String, reason: String },
    StalePrivilegedCopy { user: String },
    Unreadable { reason: String },
}

#[cfg(target_os = "linux")]
pub(crate) fn sudoers_drift() -> Vec<SudoersCheck> {
    let current = match read_drop_in() {
        Ok(Some(c)) => c,
        Ok(None) => return Vec::new(),
        Err(e) => {
            return vec![SudoersCheck::Unreadable {
                reason: format!("{e:#}"),
            }];
        }
    };
    let Some(user) = sudoers_user(&current) else {
        return Vec::new();
    };
    let mut checks = Vec::new();
    if let Some(granted) = sudoers_granted_binary(&current)
        && let Err(e) = check_binary_trust(std::path::Path::new(&granted))
    {
        checks.push(SudoersCheck::UnsafeBinary {
            user: user.clone(),
            reason: format!("{e:#}"),
        });
    }
    if let Ok(true) = privileged_copy_stale(false) {
        checks.push(SudoersCheck::StalePrivilegedCopy { user: user.clone() });
    }
    if let Ok((binary, is_proxmox, cron)) = sudoers_inputs() {
        let rendered = sudoers_contents(&user, &binary, is_proxmox, cron);
        if current != rendered {
            checks.push(SudoersCheck::Drift {
                diff: sudoers_diff(&current, &rendered),
                user,
            });
        }
    }
    checks
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn sudoers_drift() -> Vec<SudoersCheck> {
    Vec::new()
}

#[cfg(any(target_os = "linux", test))]
const SUDOERS_DROP_IN: &str = "/etc/sudoers.d/orca";
/// Flash-backed copy of the drop-in on Unraid.
#[cfg(any(target_os = "linux", test))]
const UNRAID_SUDOERS_COPY: &str = "/boot/config/plugins/orca/sudoers.d/orca";
#[cfg(any(target_os = "linux", test))]
const UNRAID_PRIVILEGED_COPY: &str = "/boot/config/plugins/orca/bin/orca";
#[cfg(target_os = "linux")]
const UNRAID_GO: &str = "/boot/config/go";
#[cfg(any(target_os = "linux", test))]
const GO_BLOCK_BEGIN: &str =
    "# >>> orca sudoers: managed by orca; delete through the end marker to remove >>>";
#[cfg(any(target_os = "linux", test))]
const GO_BLOCK_END: &str = "# <<< orca sudoers <<<";

/// The drop-in body for `user` and the orca binary at `binary`.
#[cfg(any(target_os = "linux", test))]
fn sudoers_contents(user: &str, binary: &str, is_proxmox: bool, cron: bool) -> String {
    let mut contents = format!(
        "# Managed by orca — do not edit.\n\
         # Scoped privileged helpers for the unprivileged orca daemon. Each\n\
         # takes its payload on stdin, so no argument wildcard is needed.\n\
         # Autofs config (write /etc/auto.* + restart autofs).\n\
         {user} ALL=(root) NOPASSWD: {binary} admin storage-apply\n\
         # Plugin privileged ops: verified installed plugins, closed op sets.\n\
         {user} ALL=(root) NOPASSWD: {binary} admin plugin-apply\n\
         # Record a just-installed plugin as trusted once its signature verifies.\n\
         # The name arrives on stdin: sudo `*` would also match `--unsigned`.\n\
         {user} ALL=(root) NOPASSWD: {binary} admin plugin-trust-signed\n\
         # Move orca's own legacy orca.service onto orca-daemon.service.\n\
         {user} ALL=(root) NOPASSWD: {binary} admin unit-migrate\n"
    );
    if cron {
        contents.push_str(&format!(
            "# Crontabs of the users listed in {}.\n\
             {user} ALL=(root) NOPASSWD: {binary} admin cron-apply\n",
            crate::cron::CRON_USERS_ALLOWLIST
        ));
    }
    if is_proxmox {
        contents.push_str(&format!(
            "# Proxmox host: scoped in-container exec for LXC deployment updates.\n\
             {user} ALL=(root) NOPASSWD: {binary} admin lxc-exec\n\
             # Proxmox host: scoped file push (write_file) into a managed LXC.\n\
             {user} ALL=(root) NOPASSWD: {binary} admin lxc-push\n\
             # Proxmox host: scoped LXC device passthrough (e.g. /dev/net/tun for a container's own Tailscale client).\n\
             {user} ALL=(root) NOPASSWD: {binary} admin lxc-dev-passthrough\n"
        ));
    }
    contents
}

/// Write `contents` to `path` as 0440 and check it with `visudo -cf`,
/// removing it if visudo rejects it.
#[cfg(target_os = "linux")]
fn write_validated_sudoers(path: &std::path::Path, contents: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o440)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    if let Err(e) = f.write_all(contents.as_bytes()).and_then(|()| f.sync_all()) {
        _ = std::fs::remove_file(path);
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    let ok = match Command::new("visudo").arg("-cf").arg(path).output() {
        Ok(o) => o.status.success(),
        Err(e) => {
            _ = std::fs::remove_file(path);
            return Err(e).context("run visudo to validate the sudoers drop-in");
        }
    };
    if !ok {
        _ = std::fs::remove_file(path);
        anyhow::bail!("visudo rejected {} (removed)", path.display());
    }
    Ok(())
}

/// Keep the validated drop-in on the flash drive and make `/boot/config/go`
/// re-install it at every boot.
#[cfg(target_os = "linux")]
fn persist_sudoers_on_unraid(contents: &str) -> Result<()> {
    let copy = std::path::Path::new(UNRAID_SUDOERS_COPY);
    if let Some(dir) = copy.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    write_atomic(copy, contents, 0o600)?;
    let privileged = std::fs::read(utils::path::PRIVILEGED_BIN)
        .with_context(|| format!("read {}", utils::path::PRIVILEGED_BIN))?;
    persist_privileged_on_unraid(&privileged)?;
    let go_path = std::path::Path::new(UNRAID_GO);
    let go = std::fs::read_to_string(go_path).unwrap_or_default();
    if let Some(updated) = with_go_block(&go) {
        write_atomic(go_path, &updated, 0o755)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn persist_privileged_on_unraid(bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let copy = std::path::Path::new(UNRAID_PRIVILEGED_COPY);
    let dir = copy
        .parent()
        .context("flash privileged copy has no parent")?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    write_atomic(copy, bytes, 0o700)
}

#[cfg(target_os = "linux")]
fn write_atomic(path: &std::path::Path, contents: impl AsRef<[u8]>, mode: u32) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = path.parent().context("atomic write target has no parent")?;
    let name = path
        .file_name()
        .context("atomic write target has no file name")?
        .to_string_lossy();
    let tmp = dir.join(format!(".{name}.orca.{}", std::process::id()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .and_then(|mut f| {
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
            f.write_all(contents.as_ref())?;
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    Ok(())
}

/// The boot block that re-installs the flash copy of the drop-in.
#[cfg(any(target_os = "linux", test))]
fn go_block() -> String {
    format!(
        "{GO_BLOCK_BEGIN}\n\
         if [ -f {UNRAID_PRIVILEGED_COPY} ]; then\n\
         \x20 install -D -m 0755 -o root -g root {UNRAID_PRIVILEGED_COPY} {PRIVILEGED_BIN}\n\
         fi\n\
         if [ -f {UNRAID_SUDOERS_COPY} ] && visudo -cf {UNRAID_SUDOERS_COPY} >/dev/null 2>&1; then\n\
         \x20 install -m 0440 -o root -g root {UNRAID_SUDOERS_COPY} {SUDOERS_DROP_IN}\n\
         fi\n\
         {GO_BLOCK_END}\n",
        PRIVILEGED_BIN = utils::path::PRIVILEGED_BIN
    )
}

/// `go` with exactly one current orca block: any existing block (complete or
/// truncated) is replaced, otherwise one is appended. `None` when `go` already
/// holds exactly the current block.
#[cfg(any(target_os = "linux", test))]
fn with_go_block(go: &str) -> Option<String> {
    let mut kept = String::with_capacity(go.len());
    let mut in_block = false;
    for line in go.split_inclusive('\n') {
        let trimmed = line.trim_end();
        if trimmed == GO_BLOCK_BEGIN {
            in_block = true;
        } else if in_block && trimmed == GO_BLOCK_END {
            in_block = false;
        } else if !in_block {
            kept.push_str(line);
        }
    }
    if !kept.is_empty() && !kept.ends_with('\n') {
        kept.push('\n');
    }
    kept.push_str(&go_block());
    (kept != go).then_some(kept)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn bootstrap(admin_pubkey: Option<String>, _user: &str, home_dir: &str) -> Result<()> {
    if let Some(pk) = admin_pubkey {
        install_ssh_key("", home_dir, &pk)?;
    }
    println!(
        "{} service user management not applicable on this OS",
        "-".dimmed()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn create_service_user(user: &str, home_dir: &str) -> Result<()> {
    let shell = if std::path::Path::new("/bin/bash").exists() {
        "/bin/bash"
    } else {
        "/bin/sh"
    };

    let ok = if utils::path::which("useradd").is_some() {
        Command::new("useradd")
            .args([
                "--system",
                "--create-home",
                "--home-dir",
                home_dir,
                "--shell",
                shell,
                user,
            ])
            .status()?
            .success()
    } else if utils::path::which("adduser").is_some() {
        Command::new("adduser")
            .args(["-S", "-D", "-h", home_dir, "-s", shell, user])
            .status()?
            .success()
    } else {
        anyhow::bail!("neither useradd nor adduser found — cannot create user '{user}'");
    };

    if !ok {
        anyhow::bail!("failed to create service user '{user}'");
    }
    println!(
        "{} created service user '{user}' (home: {home_dir})",
        "✓".green()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn add_to_groups(user: &str) {
    // `www-data` is the Proxmox pmxcfs read group — /etc/pve/{lxc,qemu-server}/*.conf
    // are mode 640 root:www-data. Without it the proxmox topology collector
    // silently returns no claims and the systems tree never nests VMs under
    // their host. Best-effort like the others — non-Proxmox hosts won't have
    // the group, which is fine.
    for grp in &["docker", "systemd-journal", "www-data"] {
        let exists = Command::new("getent")
            .args(["group", grp])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !exists {
            continue;
        }

        let ok = if utils::path::which("usermod").is_some() {
            Command::new("usermod")
                .args(["-aG", grp, user])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else if utils::path::which("addgroup").is_some() {
            Command::new("addgroup")
                .args([user, grp])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else {
            false
        };

        if ok {
            println!("{} added '{user}' to group '{grp}'", "✓".green());
        } else {
            eprintln!("warn: could not add '{user}' to group '{grp}'");
        }
    }
}

/// Ensure a group named `user` exists and the service user belongs to it, so
/// `chown <user>:<user>` succeeds during daemon install. Idempotent,
/// best-effort — every step tolerates already-present state.
#[cfg(target_os = "linux")]
fn ensure_service_group(user: &str) {
    let group_exists = Command::new("getent")
        .args(["group", user])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if !group_exists {
        let made = if utils::path::which("groupadd").is_some() {
            Command::new("groupadd")
                .args(["-r", user])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else if utils::path::which("addgroup").is_some() {
            // BusyBox addgroup: `-S` creates a system group.
            Command::new("addgroup")
                .args(["-S", user])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else {
            false
        };
        if made {
            println!("{} created service group '{user}'", "✓".green());
        } else {
            eprintln!("warn: could not create service group '{user}'");
        }
    }

    // Make the user a member (harmless if already a member / primary group).
    let ok = if utils::path::which("usermod").is_some() {
        Command::new("usermod")
            .args(["-aG", user, user])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else if utils::path::which("addgroup").is_some() {
        // BusyBox 2-arg form: `addgroup USER GROUP`.
        Command::new("addgroup")
            .args([user, user])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        false
    };
    if !ok {
        eprintln!("warn: could not add '{user}' to group '{user}' (non-fatal if already a member)");
    }
}

#[cfg(target_os = "linux")]
fn enable_linger(user: &str) {
    if !std::path::Path::new("/run/systemd/system").exists() {
        return;
    }
    let ok = Command::new("loginctl")
        .args(["enable-linger", user])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("{} enabled linger for '{user}'", "✓".green());
    } else {
        eprintln!("warn: loginctl enable-linger failed (non-fatal on non-systemd hosts)");
    }
}

#[cfg(unix)]
fn install_ssh_key(user: &str, home_dir: &str, pubkey: &str) -> Result<()> {
    use rustix::fs::{Mode, OFlags, fchmod, mkdirat, openat};
    use rustix::io::Errno;
    let pubkey = crate::authorized_keys::validate_public_key(pubkey)?;
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let refused = |what: &str, e: Errno| -> anyhow::Error {
        if e == Errno::LOOP || e == Errno::NOTDIR {
            anyhow::anyhow!(
                "{home_dir}/{what} is a symlink or not a directory; refusing to write through it"
            )
        } else {
            anyhow::anyhow!("open {home_dir}/{what}: {e}")
        }
    };
    let home =
        openat(rustix::fs::CWD, home_dir, dir_flags, Mode::empty()).map_err(|e| refused("", e))?;
    match mkdirat(&home, ".ssh", Mode::from_raw_mode(0o700)) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(anyhow::anyhow!("create {home_dir}/.ssh: {e}")),
    }
    let ssh = openat(&home, ".ssh", dir_flags, Mode::empty()).map_err(|e| refused(".ssh", e))?;
    let auth = openat(
        &ssh,
        "authorized_keys",
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(|e| refused(".ssh/authorized_keys", e))?;
    let mut file = std::fs::File::from(auth);
    if !file.metadata()?.is_file() {
        anyhow::bail!("{home_dir}/.ssh/authorized_keys is not a regular file; refusing");
    }
    let mut existing = String::new();
    std::io::Read::read_to_string(&mut file, &mut existing)?;
    if let Some(merged) = crate::authorized_keys::merge(&existing, &pubkey) {
        file.set_len(0)?;
        std::io::Seek::rewind(&mut file)?;
        std::io::Write::write_all(&mut file, merged.as_bytes())?;
    }
    fchmod(&ssh, Mode::from_raw_mode(0o700))?;
    fchmod(&file, Mode::from_raw_mode(0o600))?;

    #[cfg(target_os = "linux")]
    if !user.is_empty() && is_root() {
        let uid = utils::user::uid_for_name(user)?
            .ok_or_else(|| anyhow::anyhow!("user '{user}' does not exist"))?;
        let uid = Some(rustix::fs::Uid::from_raw(uid));
        rustix::fs::fchown(&ssh, uid, None)
            .with_context(|| format!("chown {home_dir}/.ssh to {user}"))?;
        rustix::fs::fchown(&file, uid, None)
            .with_context(|| format!("chown {home_dir}/.ssh/authorized_keys to {user}"))?;
    }

    println!("{} installed SSH key for '{user}'", "✓".green());
    Ok(())
}

#[cfg(not(unix))]
fn install_ssh_key(_user: &str, _home_dir: &str, _pubkey: &str) -> Result<()> {
    anyhow::bail!("installing an SSH key is only supported on unix hosts")
}

#[cfg(target_os = "linux")]
fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(target_os = "linux")]
fn validate_shell_safe(label: &str, s: &str) -> Result<()> {
    if s.is_empty() {
        anyhow::bail!("{label} must not be empty");
    }
    if s.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.' | '@'))
    {
        Ok(())
    } else {
        anyhow::bail!(
            "{label} '{s}' contains characters not safe to interpolate into a shell script \
             (allowed: alphanumeric, _, -, /, ., @)"
        )
    }
}

#[cfg(test)]
mod sudoers_tests {
    use super::*;

    #[test]
    fn sudoers_grants_name_the_real_binary_path() {
        let bin = "/mnt/user/appdata/orca/bin/orca";
        let c = sudoers_contents("orca", bin, false, false);
        assert!(c.contains(&format!(
            "orca ALL=(root) NOPASSWD: {bin} admin storage-apply\n"
        )));
        assert!(c.contains(&format!(
            "orca ALL=(root) NOPASSWD: {bin} admin plugin-apply\n"
        )));
        assert!(c.contains(&format!(
            "orca ALL=(root) NOPASSWD: {bin} admin plugin-trust-signed\n"
        )));
        assert!(c.contains(&format!(
            "orca ALL=(root) NOPASSWD: {bin} admin unit-migrate\n"
        )));
        assert!(!c.contains("cron-apply"), "no allow-list, no cron grant");
        let cron = sudoers_contents("orca", bin, false, true);
        assert!(cron.contains(&format!(
            "orca ALL=(root) NOPASSWD: {bin} admin cron-apply\n"
        )));
        assert!(!c.contains("/var/lib/orca/.local/bin/orca"));
        assert!(!c.contains("lxc-exec"));
        assert!(!c.contains("lxc-dev-passthrough"));
        let pve = sudoers_contents("orca", bin, true, true);
        assert!(pve.contains(&format!("{bin} admin lxc-exec\n")));
        assert!(pve.contains(&format!("{bin} admin lxc-push\n")));
        assert!(pve.contains(&format!("{bin} admin lxc-dev-passthrough\n")));
        assert!(
            pve.lines()
                .filter(|l| !l.starts_with('#'))
                .all(|l| !l.contains('*')),
            "no argument wildcards"
        );
    }

    /// sudo matches a grant's argv exactly when it lists arguments, so the only
    /// trust command the daemon can run is the bare `plugin-trust-signed`; the
    /// `plugin-trust` verb (which has `--unsigned`) is never granted.
    #[test]
    fn the_trust_grant_cannot_reach_the_unsigned_override() {
        let bin = "/usr/local/bin/orca";
        let c = sudoers_contents("orca", bin, true, true);
        let grants: Vec<&str> = c.lines().filter(|l| !l.starts_with('#')).collect();
        let trust: Vec<&&str> = grants
            .iter()
            .filter(|l| l.contains("plugin-trust"))
            .collect();
        assert_eq!(
            trust,
            [&format!("orca ALL=(root) NOPASSWD: {bin} admin plugin-trust-signed").as_str()]
        );
        assert!(
            grants
                .iter()
                .all(|l| !l.contains('*') && !l.contains("unsigned"))
        );
    }

    #[test]
    fn sudoers_user_is_the_first_grant_principal() {
        let c = sudoers_contents("orca", "/usr/local/bin/orca", false, false);
        assert_eq!(sudoers_user(&c).as_deref(), Some("orca"));
        assert_eq!(sudoers_user("# only comments\n\n"), None);
        assert_eq!(
            sudoers_granted_binary(&c).as_deref(),
            Some("/usr/local/bin/orca")
        );
    }

    #[test]
    fn sudoers_user_only_accepts_the_scoped_grant_shape() {
        assert_eq!(
            sudoers_user("ALL ALL=(root) NOPASSWD: /bin/x admin a\n"),
            None
        );
        assert_eq!(sudoers_user("Defaults env_reset\n"), None);
        assert_eq!(sudoers_user("orca ALL=(ALL) NOPASSWD: ALL\n"), None);
        assert_eq!(
            sudoers_user("%orca ALL=(root) NOPASSWD: /bin/x admin a\n"),
            None
        );
        assert_eq!(sudoers_user("orca ALL=(root) NOPASSWD: ALL\n"), None);
        assert_eq!(
            sudoers_user("Defaults x\nsvc ALL=(root) NOPASSWD: /usr/local/bin/orca admin a\n")
                .as_deref(),
            Some("svc")
        );
    }

    #[test]
    fn service_user_validator_rejects_keywords_and_bad_shapes() {
        for ok in ["orca", "_svc", "svc-1", "a"] {
            assert!(validate_service_user(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "ALL",
            "all",
            "Defaults",
            "defaults",
            "User_Alias",
            "runas_alias",
            "host_alias",
            "cmnd_alias",
            "ORCA",
            "1orca",
            "-x",
            "or ca",
            "or.ca",
            "%wheel",
            "abcdefghijklmnopqrstuvwxyz0123456",
        ] {
            assert!(validate_service_user(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_current_drop_in_plans_no_repair() {
        let c = sudoers_contents("orca", "/usr/local/bin/orca", false, false);
        let plan = plan_sudoers("orca", Some(c.clone()), c, false, None, None, true);
        assert!(plan.up_to_date);
        assert!(plan.diff.is_empty());
        assert!(!plan.needs_repair());
    }

    #[test]
    fn a_stale_binary_path_shows_in_the_diff() {
        let old = sudoers_contents("orca", "/old/orca", false, false);
        let new = sudoers_contents("orca", "/usr/local/bin/orca", false, false);
        let plan = plan_sudoers("orca", Some(old), new, false, None, None, true);
        assert!(!plan.up_to_date);
        assert!(plan.needs_repair());
        assert!(
            plan.diff
                .contains(&"-orca ALL=(root) NOPASSWD: /old/orca admin plugin-apply".to_string())
        );
        assert!(plan.diff.contains(
            &"+orca ALL=(root) NOPASSWD: /usr/local/bin/orca admin plugin-apply".to_string()
        ));
        assert!(plan.diff.iter().all(|l| !l.contains("Managed by orca")));
    }

    #[test]
    fn a_missing_drop_in_adds_every_line() {
        let new = sudoers_contents("orca", "/usr/local/bin/orca", false, false);
        let plan = plan_sudoers("orca", None, new.clone(), false, None, None, true);
        assert_eq!(plan.diff.len(), new.lines().count());
        assert!(plan.diff.iter().all(|l| l.starts_with('+')));
    }

    #[test]
    fn unraid_flash_copy_and_go_block_are_checked() {
        let c = sudoers_contents("orca", "/usr/local/bin/orca", false, false);
        let go = with_go_block("#!/bin/bash\n").unwrap();
        let ok = plan_sudoers(
            "orca",
            Some(c.clone()),
            c.clone(),
            true,
            Some(&c),
            Some(&go),
            true,
        );
        assert!(ok.flash_copy_current && ok.go_block_current && !ok.needs_repair());

        let missing = plan_sudoers(
            "orca",
            Some(c.clone()),
            c.clone(),
            true,
            None,
            Some("#!/bin/bash\n"),
            true,
        );
        assert!(!missing.flash_copy_current);
        assert!(!missing.go_block_current);
        assert!(missing.needs_repair());
    }

    #[test]
    fn the_go_block_is_appended_once_and_is_idempotent() {
        let go = "#!/bin/bash\n# Start the Management Utility\n/usr/local/sbin/emhttp &\n";
        let once = with_go_block(go).expect("first run adds the block");
        assert!(once.starts_with(go));
        assert!(once.ends_with(&go_block()));
        assert_eq!(with_go_block(&once), None, "second run changes nothing");
        assert_eq!(once.matches(GO_BLOCK_BEGIN).count(), 1);
    }

    #[test]
    fn a_stale_or_truncated_go_block_is_replaced_in_place() {
        let stale = format!(
            "#!/bin/bash\n{GO_BLOCK_BEGIN}\ncp /old /etc/sudoers.d/orca\n{GO_BLOCK_END}\n\
             /usr/local/sbin/emhttp &\n"
        );
        let fixed = with_go_block(&stale).unwrap();
        assert!(!fixed.contains("/old"));
        assert!(fixed.contains("/usr/local/sbin/emhttp &\n"));
        assert_eq!(fixed.matches(GO_BLOCK_BEGIN).count(), 1);
        assert_eq!(with_go_block(&fixed), None);

        let no_newline = "/usr/local/sbin/emhttp &";
        let added = with_go_block(no_newline).unwrap();
        assert!(added.starts_with("/usr/local/sbin/emhttp &\n#"));
    }

    #[test]
    fn the_go_block_installs_the_flash_copy_root_owned_0440() {
        let b = go_block();
        assert!(b.contains(&format!(
            "install -m 0440 -o root -g root {UNRAID_SUDOERS_COPY} {SUDOERS_DROP_IN}"
        )));
        assert!(b.starts_with(GO_BLOCK_BEGIN) && b.trim_end().ends_with(GO_BLOCK_END));
        // The .plg remove script deletes the block by these markers.
        assert!(GO_BLOCK_BEGIN.starts_with("# >>> orca sudoers:"));
        assert_eq!(GO_BLOCK_END, "# <<< orca sudoers <<<");
    }

    #[test]
    fn the_go_block_installs_the_privileged_binary_before_the_grants() {
        let b = go_block();
        let bin = b
            .find(&format!(
                "install -D -m 0755 -o root -g root {UNRAID_PRIVILEGED_COPY} {}",
                utils::path::PRIVILEGED_BIN
            ))
            .expect("binary install line");
        let grants = b.find(UNRAID_SUDOERS_COPY).expect("sudoers install line");
        assert!(bin < grants);
    }

    #[test]
    fn grants_name_the_privileged_copy() {
        let c = sudoers_contents("orca", utils::path::PRIVILEGED_BIN, false, false);
        assert_eq!(
            sudoers_granted_binary(&c).as_deref(),
            Some(utils::path::PRIVILEGED_BIN)
        );
    }

    #[test]
    fn a_stale_privileged_copy_needs_repair() {
        let c = sudoers_contents("orca", utils::path::PRIVILEGED_BIN, false, false);
        let plan = plan_sudoers("orca", Some(c.clone()), c, false, None, None, false);
        assert!(plan.up_to_date);
        assert!(plan.needs_repair());
    }

    #[test]
    fn any_missing_or_differing_copy_is_stale() {
        let src = b"orca-v2".to_vec();
        assert!(!copies_stale(&src, &[Some(src.clone())]));
        assert!(!copies_stale(&src, &[Some(src.clone()), Some(src.clone())]));
        assert!(copies_stale(&src, &[None]));
        assert!(copies_stale(&src, &[Some(b"orca-v1".to_vec())]));
        assert!(copies_stale(&src, &[Some(src.clone()), None]));
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::*;

    #[test]
    fn validate_shell_safe_accepts_valid() {
        validate_shell_safe("user", "orca").unwrap();
        validate_shell_safe("user", "my-service_user").unwrap();
        validate_shell_safe("home", "/var/lib/orca").unwrap();
    }

    #[test]
    fn validate_shell_safe_rejects_metacharacters() {
        for bad in ["orca; rm -rf /", "orca$(id)", "orca user", "orca\nnewline"] {
            assert!(
                validate_shell_safe("test", bad).is_err(),
                "expected err for: {bad}"
            );
        }
    }

    #[test]
    fn validate_shell_safe_rejects_empty() {
        assert!(validate_shell_safe("f", "").is_err());
    }
}

#[cfg(test)]
mod reap_tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn matches_bare_orca_mcp_serve() {
        assert!(is_mcp_serve(&args(&["orca", "mcp-serve"]), "orca"));
    }

    #[test]
    fn matches_absolute_path_argv0() {
        assert!(is_mcp_serve(
            &args(&["/Users/dev/.local/bin/orca", "mcp-serve"]),
            "orca",
        ));
    }

    #[test]
    fn ignores_the_daemon() {
        assert!(!is_mcp_serve(
            &args(&["orca", "daemon", "--port", "12000"]),
            "orca"
        ));
    }

    #[test]
    fn ignores_other_orca_subcommands() {
        assert!(!is_mcp_serve(&args(&["orca", "system", "install"]), "orca"));
    }

    #[test]
    fn ignores_unrelated_process_that_merely_has_an_mcp_serve_arg() {
        // A non-orca binary carrying an `mcp-serve` argument must not match.
        assert!(!is_mcp_serve(
            &args(&["/usr/bin/python3", "mcp-serve"]),
            "python3"
        ));
    }

    #[test]
    fn matches_when_name_is_orca_even_if_argv0_is_a_wrapper() {
        // sysinfo reports the executable name as `orca`; argv[0] may be a
        // login-shell wrapper. The name check carries the match.
        assert!(is_mcp_serve(&args(&["-orca", "mcp-serve"]), "orca"));
    }

    #[test]
    fn empty_cmd_with_orca_name_but_no_arg_does_not_match() {
        // Name is orca but there is no `mcp-serve` argument at all.
        assert!(!is_mcp_serve(&args(&["orca"]), "orca"));
        assert!(!is_mcp_serve(&[], "orca"));
    }

    #[test]
    fn mcp_serve_arg_alone_without_orca_identity_does_not_match() {
        // Neither the process name nor argv[0] basename is orca.
        assert!(!is_mcp_serve(&args(&["mcp-serve"]), "mcp-serve"));
    }
}

#[cfg(test)]
mod misc_tests {
    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOrcaTestKeyOnlyForUnitTests op@example";

    #[test]
    fn install_ssh_key_appends_and_is_idempotent() {
        let home = tempfile::tempdir().unwrap();
        let auth = home.path().join(".ssh/authorized_keys");
        std::fs::create_dir_all(auth.parent().unwrap()).unwrap();
        std::fs::write(
            &auth,
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExistingKeyStays x\n",
        )
        .unwrap();
        let h = home.path().to_str().unwrap();
        install_ssh_key("", h, KEY).unwrap();
        install_ssh_key("", h, KEY).unwrap();
        let body = std::fs::read_to_string(&auth).unwrap();
        assert_eq!(body.lines().count(), 2, "{body}");
        assert!(body.contains("ExistingKeyStays"));
    }

    #[test]
    fn install_ssh_key_refuses_a_symlinked_authorized_keys() {
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("elsewhere");
        std::fs::write(&target, "").unwrap();
        std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
        std::os::unix::fs::symlink(&target, home.path().join(".ssh/authorized_keys")).unwrap();
        let err = install_ssh_key("", home.path().to_str().unwrap(), KEY).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "");
    }

    #[test]
    fn install_ssh_key_refuses_a_symlinked_ssh_dir() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = home.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, home.path().join(".ssh")).unwrap();
        let err = install_ssh_key("", home.path().to_str().unwrap(), KEY).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        assert!(!elsewhere.join("authorized_keys").exists());
    }

    #[test]
    fn install_ssh_key_refuses_an_invalid_key() {
        let home = tempfile::tempdir().unwrap();
        assert!(install_ssh_key("", home.path().to_str().unwrap(), "not a key").is_err());
        assert!(!home.path().join(".ssh").exists());
    }

    #[test]
    fn default_service_home_is_var_lib_orca() {
        assert_eq!(DEFAULT_SERVICE_HOME, "/var/lib/orca");
    }

    #[test]
    fn stale_patterns_cover_mcp_serve_and_daemon() {
        assert!(STALE_PATTERNS.contains(&"orca mcp-serve"));
        assert!(STALE_PATTERNS.contains(&"orca daemon"));
        assert_eq!(STALE_PATTERNS.len(), 2);
    }

    #[test]
    fn system_kill_output_serde_roundtrips() {
        let out = SystemKillOutput {
            killed_patterns: vec!["orca mcp-serve".into(), "orca daemon".into()],
        };
        let json = serde_json::to_string(&out).unwrap();
        let back: SystemKillOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(back.killed_patterns, out.killed_patterns);
    }

    #[test]
    fn reap_outcome_fields_constructable() {
        let o = ReapOutcome {
            killed: vec![10, 20],
            spared: 3,
        };
        assert_eq!(o.killed, vec![10, 20]);
        assert_eq!(o.spared, 3);
    }
}

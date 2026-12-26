#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;
use colored::Colorize;
use contract::config::APP_NAME;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "linux", test))]
use std::fmt::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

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
        let status = utils::command::new("pkill").arg("-f").arg(pat).status();
        match status {
            Ok(s) if s.success() => {
                crate::console::say!("→ killed processes matching '{pat}'");
                killed.push((*pat).to_owned());
            }
            Ok(_) => {}
            Err(e) => crate::console::say_err!("warn: pkill '{pat}' failed: {e}"),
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
        RefreshKind::nothing().with_processes(ProcessRefreshKind::everything()),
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
    utils::command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .is_ok_and(|s| s.success())
}

/// Default home directory when `system.install --service-user <u>` is
/// called without an explicit `--home-dir`. The user name itself is
/// already required at the call site, so no default constant is needed.
pub(crate) const DEFAULT_SERVICE_HOME: &str = "/var/lib/orca";

#[cfg(target_os = "linux")]
pub(crate) fn bootstrap(admin_pubkey: Option<String>, user: &str, home_dir: &str) -> Result<()> {
    validate_shell_safe("--service-user", user)?;
    validate_shell_safe("--home-dir", home_dir)?;

    let user_exists = system::user::uid_for_name(user)?.is_some();

    if user_exists {
        crate::console::say!("{} user '{user}' already exists", "-".dimmed());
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
        crate::console::say_err!(
            "{} sudoers drop-in NOT installed; privileged helpers stay inert: {e:#}",
            "!".yellow()
        );
    }

    match validate_service_user(user).and_then(|()| mesh::power::grants::install(user)) {
        Ok(grants) => {
            for g in grants.granted {
                crate::console::say!("{} power: {g}", "✓".green());
            }
            for g in grants.not_granted {
                crate::console::say_err!("{} power: {g}", "!".yellow());
            }
        }
        Err(e) => crate::console::say_err!(
            "{} workstation power grants NOT installed; wake-on-LAN and idle sleep may be refused: {e:#}",
            "!".yellow()
        ),
    }

    if let Some(pk) = admin_pubkey {
        install_ssh_key(user, home_dir, &pk)?;
    }

    crate::console::say!("{} bootstrap: user={user}, home={home_dir}", "✓".green());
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
    let (binary, extras) = sudoers_inputs();
    check_binary_trust(std::path::Path::new(&binary))?;
    let contents = sudoers_contents(user, &binary, &extras);
    install_sudoers_drop_in(&contents)?;
    let cron = extras.contains(&ExtraGrant::Cron);
    let is_proxmox = extras.contains(&ExtraGrant::Proxmox);

    if system::update::is_unraid()
        && let Err(e) = persist_sudoers_on_unraid(&contents)
    {
        crate::console::say_err!(
            "{} sudoers will not survive a reboot on this Unraid host: {e:#}",
            "!".yellow()
        );
    }

    crate::console::say!(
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
fn sudoers_inputs() -> (String, Vec<ExtraGrant>) {
    let mut extras = Vec::new();
    if std::path::Path::new(crate::cron::CRON_USERS_ALLOWLIST).exists() {
        extras.push(ExtraGrant::Cron);
    }
    if mesh::power::grants::this_is_a_workstation() {
        extras.push(ExtraGrant::Workstation);
    }
    if std::path::Path::new("/etc/pve").is_dir() {
        extras.push(ExtraGrant::Proxmox);
    }
    (utils::path::PRIVILEGED_BIN.to_owned(), extras)
}

#[cfg(target_os = "linux")]
fn privileged_source() -> Result<Option<Vec<u8>>> {
    let exe = system::update::current_binary_path()?;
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
    crate::console::say!(
        "{} privileged copy installed at {}",
        "✓".green(),
        bin.display()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
inventory::submit! {
    system::update::PostApplyHook(privileged_copy_after_update)
}

#[cfg(target_os = "linux")]
fn privileged_copy_after_update(bytes: &[u8]) {
    let bin = std::path::Path::new(utils::path::PRIVILEGED_BIN);
    if !bin.exists() {
        return;
    }
    if !is_root() {
        if std::fs::read(bin).ok().as_deref() != Some(bytes) {
            crate::console::say!(
                "[orca] privileged copy {} stale — run `sudo orca identity privilege repair`",
                bin.display()
            );
        }
        return;
    }
    let refreshed = install_privileged_copy(bytes).and_then(|()| {
        if system::update::is_unraid() {
            persist_privileged_on_unraid(bytes)
        } else {
            Ok(())
        }
    });
    if let Err(e) = refreshed {
        crate::console::say_err!(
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
    if system::user::uid_for_name(user)?.is_none() {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub enum Freshness {
    Current,
    #[default]
    Stale,
}

impl Freshness {
    #[must_use]
    pub const fn of(current: bool) -> Self {
        if current { Self::Current } else { Self::Stale }
    }

    #[must_use]
    pub const fn is_stale(self) -> bool {
        matches!(self, Self::Stale)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct UnraidPersistence {
    pub flash_copy: Freshness,
    pub go_block: Freshness,
}

impl UnraidPersistence {
    #[must_use]
    pub const fn is_stale(self) -> bool {
        self.flash_copy.is_stale() || self.go_block.is_stale()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub enum SudoersRepairOutcome {
    #[default]
    Planned,
    Executed,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct SudoersRepairPlan {
    pub user: String,
    pub path: String,
    pub current: Option<String>,
    pub rendered: String,
    pub diff: Vec<String>,
    pub drop_in: Freshness,
    pub unraid: Option<UnraidPersistence>,
    pub privileged_copy: Freshness,
    pub outcome: SudoersRepairOutcome,
}

impl SudoersRepairPlan {
    #[must_use]
    pub const fn needs_repair(&self) -> bool {
        self.drop_in.is_stale()
            || self.privileged_copy.is_stale()
            || matches!(self.unraid, Some(u) if u.is_stale())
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
        .map(|(u, _)| u.to_owned())
}

#[cfg(any(target_os = "linux", test))]
fn sudoers_granted_binary(drop_in: &str) -> Option<String> {
    drop_in
        .lines()
        .find_map(sudoers_grant)
        .map(|(_, b)| b.to_owned())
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
#[derive(Clone, Copy)]
struct UnraidCopies<'a> {
    flash: Option<&'a str>,
    go: Option<&'a str>,
}

#[cfg(any(target_os = "linux", test))]
fn plan_sudoers(
    user: &str,
    current: Option<String>,
    rendered: String,
    unraid: Option<UnraidCopies<'_>>,
    privileged_copy_current: bool,
) -> SudoersRepairPlan {
    let unraid = unraid.map(|copies| UnraidPersistence {
        flash_copy: Freshness::of(copies.flash == Some(rendered.as_str())),
        go_block: Freshness::of(copies.go.is_some_and(|g| with_go_block(g).is_none())),
    });
    SudoersRepairPlan {
        user: user.to_owned(),
        path: SUDOERS_DROP_IN.to_owned(),
        diff: sudoers_diff(current.as_deref().unwrap_or(""), &rendered),
        drop_in: Freshness::of(current.as_deref() == Some(rendered.as_str())),
        unraid,
        privileged_copy: Freshness::of(privileged_copy_current),
        current,
        rendered,
        outcome: SudoersRepairOutcome::Planned,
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
    let (binary, extras) = sudoers_inputs();
    let rendered = sudoers_contents(&user, &binary, &extras);
    let unraid = system::update::is_unraid();
    let flash = std::fs::read_to_string(UNRAID_SUDOERS_COPY).ok();
    let go = std::fs::read_to_string(UNRAID_GO).ok();
    let mut plan = plan_sudoers(
        &user,
        current,
        rendered,
        unraid.then_some(UnraidCopies {
            flash: flash.as_deref(),
            go: go.as_deref(),
        }),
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
    if plan.drop_in.is_stale() {
        install_sudoers_drop_in(&plan.rendered)?;
    }
    if let Some(persistence) = plan.unraid
        && (persistence.is_stale() || plan.privileged_copy.is_stale())
    {
        persist_sudoers_on_unraid(&plan.rendered)?;
    }
    plan.outcome = SudoersRepairOutcome::Executed;
    Ok(plan)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn sudoers_repair(_user: Option<String>, _execute: bool) -> Result<SudoersRepairPlan> {
    anyhow::bail!("the orca sudoers drop-in is only managed on Linux")
}

#[cfg(target_os = "linux")]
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
    if matches!(privileged_copy_stale(false), Ok(true)) {
        checks.push(SudoersCheck::StalePrivilegedCopy { user: user.clone() });
    }
    let (binary, extras) = sudoers_inputs();
    let rendered = sudoers_contents(&user, &binary, &extras);
    if current != rendered {
        checks.push(SudoersCheck::Drift {
            diff: sudoers_diff(&current, &rendered),
            user,
        });
    }
    checks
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

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtraGrant {
    Cron,
    Workstation,
    Proxmox,
}

#[cfg(any(target_os = "linux", test))]
fn sudoers_contents(user: &str, binary: &str, extras: &[ExtraGrant]) -> String {
    let cron = extras.contains(&ExtraGrant::Cron);
    let workstation = extras.contains(&ExtraGrant::Workstation);
    let is_proxmox = extras.contains(&ExtraGrant::Proxmox);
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
        _ = write!(
            contents,
            "# Crontabs of the users listed in {}.\n\
             {user} ALL=(root) NOPASSWD: {binary} admin cron-apply\n",
            crate::cron::CRON_USERS_ALLOWLIST
        );
    }
    if workstation {
        _ = write!(
            contents,
            "# Workstation: write the wake-on-LAN .link file. MACs arrive on stdin.\n\
             {user} ALL=(root) NOPASSWD: {} persist\n",
            mesh::power::grants::WOL_HELPER_PATH
        );
    }
    if is_proxmox {
        _ = write!(
            contents,
            "# Proxmox host: scoped in-container exec for LXC deployment updates.\n\
             {user} ALL=(root) NOPASSWD: {binary} admin lxc-exec\n\
             # Proxmox host: scoped file push (write_file) into a managed LXC.\n\
             {user} ALL=(root) NOPASSWD: {binary} admin lxc-push\n\
             # Proxmox host: scoped LXC device passthrough (e.g. /dev/net/tun for a container's own Tailscale client).\n\
             {user} ALL=(root) NOPASSWD: {binary} admin lxc-dev-passthrough\n"
        );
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
        remove_partial(path);
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    let ok = match utils::command::new("visudo").arg("-cf").arg(path).output() {
        Ok(o) => o.status.success(),
        Err(e) => {
            remove_partial(path);
            return Err(e).context("run visudo to validate the sudoers drop-in");
        }
    };
    if !ok {
        remove_partial(path);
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
    if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
        tracing::warn!("restrict {}: {e}", dir.display());
    }
    write_atomic(copy, bytes, 0o700)
}

#[cfg(target_os = "linux")]
fn remove_partial(path: &std::path::Path) {
    if let Err(e) = std::fs::remove_file(path) {
        tracing::debug!("remove partial {}: {e}", path.display());
    }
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
        remove_partial(&tmp);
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
    crate::console::say!(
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
        utils::command::new("useradd")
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
        utils::command::new("adduser")
            .args(["-S", "-D", "-h", home_dir, "-s", shell, user])
            .status()?
            .success()
    } else {
        anyhow::bail!("neither useradd nor adduser found — cannot create user '{user}'");
    };

    if !ok {
        anyhow::bail!("failed to create service user '{user}'");
    }
    crate::console::say!(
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
        let exists = utils::command::new("getent")
            .args(["group", grp])
            .output()
            .is_ok_and(|o| o.status.success());
        if !exists {
            continue;
        }

        let ok = if utils::path::which("usermod").is_some() {
            utils::command::new("usermod")
                .args(["-aG", grp, user])
                .status()
                .is_ok_and(|s| s.success())
        } else if utils::path::which("addgroup").is_some() {
            utils::command::new("addgroup")
                .args([user, grp])
                .status()
                .is_ok_and(|s| s.success())
        } else {
            false
        };

        if ok {
            crate::console::say!("{} added '{user}' to group '{grp}'", "✓".green());
        } else {
            crate::console::say_err!("warn: could not add '{user}' to group '{grp}'");
        }
    }
}

/// Ensure a group named `user` exists and the service user belongs to it, so
/// `chown <user>:<user>` succeeds during daemon install. Idempotent,
/// best-effort — every step tolerates already-present state.
#[cfg(target_os = "linux")]
fn ensure_service_group(user: &str) {
    let group_exists = utils::command::new("getent")
        .args(["group", user])
        .output()
        .is_ok_and(|o| o.status.success());

    if !group_exists {
        let made = if utils::path::which("groupadd").is_some() {
            utils::command::new("groupadd")
                .args(["-r", user])
                .status()
                .is_ok_and(|s| s.success())
        } else if utils::path::which("addgroup").is_some() {
            // BusyBox addgroup: `-S` creates a system group.
            utils::command::new("addgroup")
                .args(["-S", user])
                .status()
                .is_ok_and(|s| s.success())
        } else {
            false
        };
        if made {
            crate::console::say!("{} created service group '{user}'", "✓".green());
        } else {
            crate::console::say_err!("warn: could not create service group '{user}'");
        }
    }

    // Make the user a member (harmless if already a member / primary group).
    let ok = if utils::path::which("usermod").is_some() {
        utils::command::new("usermod")
            .args(["-aG", user, user])
            .status()
            .is_ok_and(|s| s.success())
    } else if utils::path::which("addgroup").is_some() {
        // BusyBox 2-arg form: `addgroup USER GROUP`.
        utils::command::new("addgroup")
            .args([user, user])
            .status()
            .is_ok_and(|s| s.success())
    } else {
        false
    };
    if !ok {
        crate::console::say_err!(
            "warn: could not add '{user}' to group '{user}' (non-fatal if already a member)"
        );
    }
}

#[cfg(target_os = "linux")]
fn enable_linger(user: &str) {
    if !std::path::Path::new("/run/systemd/system").exists() {
        return;
    }
    let ok = utils::command::new("loginctl")
        .args(["enable-linger", user])
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        crate::console::say!("{} enabled linger for '{user}'", "✓".green());
    } else {
        crate::console::say_err!(
            "warn: loginctl enable-linger failed (non-fatal on non-systemd hosts)"
        );
    }
}

fn install_ssh_key(user: &str, home_dir: &str, pubkey: &str) -> Result<()> {
    let ssh_dir = std::path::PathBuf::from(home_dir).join(".ssh");
    std::fs::create_dir_all(&ssh_dir)?;
    let auth = ssh_dir.join("authorized_keys");
    std::fs::write(&auth, format!("{pubkey}\n"))?;

    #[cfg(unix)]
    {
        std::fs::set_permissions(&ssh_dir, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600))?;
    }

    #[cfg(target_os = "linux")]
    if !user.is_empty() && is_root() {
        let chown = utils::privileged::host_command_sync("chown")?
            .args(["-R", user])
            .arg(&ssh_dir)
            .status()
            .with_context(|| format!("invoking chown -R {user} on {}", ssh_dir.display()))?;
        if !chown.success() {
            anyhow::bail!(
                "chown -R {user} {} failed with status {chown} — SSH key would be unreadable to {user}",
                ssh_dir.display()
            );
        }
    }

    crate::console::say!("{} installed SSH key for '{user}'", "✓".green());
    Ok(())
}

#[cfg(target_os = "linux")]
fn is_root() -> bool {
    rustix::process::geteuid().is_root()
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
    fn only_a_workstation_may_persist_wake_on_lan_and_only_with_stdin() {
        let bin = utils::path::PRIVILEGED_BIN;
        let line = format!(
            "orca ALL=(root) NOPASSWD: {} persist\n",
            mesh::power::grants::WOL_HELPER_PATH
        );
        assert!(sudoers_contents("orca", bin, &[ExtraGrant::Workstation]).contains(&line));
        assert!(!sudoers_contents("orca", bin, &[]).contains("orca-wol"));
        let ws = sudoers_contents("orca", bin, &[ExtraGrant::Workstation]);
        let helper_lines: Vec<&str> = ws.lines().filter(|l| l.contains("orca-wol")).collect();
        assert_eq!(
            helper_lines.len(),
            1,
            "arm runs on its file capability, not sudo"
        );
        assert!(!helper_lines[0].contains('*'));
    }

    #[test]
    fn sudoers_grants_name_the_real_binary_path() {
        let bin = "/mnt/user/appdata/orca/bin/orca";
        let c = sudoers_contents("orca", bin, &[]);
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
        let cron = sudoers_contents("orca", bin, &[ExtraGrant::Cron]);
        assert!(cron.contains(&format!(
            "orca ALL=(root) NOPASSWD: {bin} admin cron-apply\n"
        )));
        assert!(!c.contains("/var/lib/orca/.local/bin/orca"));
        assert!(!c.contains("lxc-exec"));
        assert!(!c.contains("lxc-dev-passthrough"));
        let pve = sudoers_contents("orca", bin, &[ExtraGrant::Cron, ExtraGrant::Proxmox]);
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
        let c = sudoers_contents("orca", bin, &[ExtraGrant::Cron, ExtraGrant::Proxmox]);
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
        let c = sudoers_contents("orca", "/usr/local/bin/orca", &[]);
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
        let c = sudoers_contents("orca", "/usr/local/bin/orca", &[]);
        let plan = plan_sudoers("orca", Some(c.clone()), c, None, true);
        assert_eq!(plan.drop_in, Freshness::Current);
        assert!(plan.diff.is_empty());
        assert!(!plan.needs_repair());
    }

    #[test]
    fn a_stale_binary_path_shows_in_the_diff() {
        let old = sudoers_contents("orca", "/old/orca", &[]);
        let new = sudoers_contents("orca", "/usr/local/bin/orca", &[]);
        let plan = plan_sudoers("orca", Some(old), new, None, true);
        assert_eq!(plan.drop_in, Freshness::Stale);
        assert!(plan.needs_repair());
        assert!(
            plan.diff
                .contains(&"-orca ALL=(root) NOPASSWD: /old/orca admin plugin-apply".to_owned())
        );
        assert!(plan.diff.contains(
            &"+orca ALL=(root) NOPASSWD: /usr/local/bin/orca admin plugin-apply".to_owned()
        ));
        assert!(plan.diff.iter().all(|l| !l.contains("Managed by orca")));
    }

    #[test]
    fn a_missing_drop_in_adds_every_line() {
        let new = sudoers_contents("orca", "/usr/local/bin/orca", &[]);
        let plan = plan_sudoers("orca", None, new.clone(), None, true);
        assert_eq!(plan.diff.len(), new.lines().count());
        assert!(plan.diff.iter().all(|l| l.starts_with('+')));
    }

    #[test]
    fn unraid_flash_copy_and_go_block_are_checked() {
        let c = sudoers_contents("orca", "/usr/local/bin/orca", &[]);
        let go = with_go_block("#!/bin/bash\n").unwrap();
        let ok = plan_sudoers(
            "orca",
            Some(c.clone()),
            c.clone(),
            Some(UnraidCopies {
                flash: Some(&c),
                go: Some(&go),
            }),
            true,
        );
        assert_eq!(
            ok.unraid,
            Some(UnraidPersistence {
                flash_copy: Freshness::Current,
                go_block: Freshness::Current,
            })
        );
        assert!(!ok.needs_repair());

        let missing = plan_sudoers(
            "orca",
            Some(c.clone()),
            c,
            Some(UnraidCopies {
                flash: None,
                go: Some("#!/bin/bash\n"),
            }),
            true,
        );
        assert_eq!(
            missing.unraid,
            Some(UnraidPersistence {
                flash_copy: Freshness::Stale,
                go_block: Freshness::Stale,
            })
        );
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
        let c = sudoers_contents("orca", utils::path::PRIVILEGED_BIN, &[]);
        assert_eq!(
            sudoers_granted_binary(&c).as_deref(),
            Some(utils::path::PRIVILEGED_BIN)
        );
    }

    #[test]
    fn a_stale_privileged_copy_needs_repair() {
        let c = sudoers_contents("orca", utils::path::PRIVILEGED_BIN, &[]);
        let plan = plan_sudoers("orca", Some(c.clone()), c, None, false);
        assert_eq!(plan.drop_in, Freshness::Current);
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
        parts.iter().map(ToString::to_string).collect()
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

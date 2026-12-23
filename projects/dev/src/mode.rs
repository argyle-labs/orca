use anyhow::{Context, Result};
use contract::config::OrcaEnv;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use utils::path::chmod_dir_owner_only;

const DEV_REPO_SUBDIR: &str = "dev/orca";

/// Isolated dev instance lives here — a full, independent `ORCA_HOME` nested
/// under the prod home so it's discoverable and easy to purge, yet carries its
/// OWN state.json / orca.db / pki / vault. NEVER the prod DB or PKI.
const DEV_INSTANCE_SUBDIR: &str = "dev-instance";

/// The overlay-state file, written into the PROD home so `disable`/`status`/
/// `exec` can find the running dev instance regardless of `$ORCA_HOME` churn.
const DEV_OVERLAY_FILE: &str = "dev-overlay.json";

#[derive(Debug, Clone, Default)]
pub struct DevEnv {
    pub orca_home: Option<PathBuf>,
    pub state_file: PathBuf,
    pub home: Option<PathBuf>,
    pub cargo: Option<PathBuf>,
    pub cargo_home: Option<PathBuf>,
    pub path: Option<OsString>,
    pub cargo_build_target: Option<String>,
}

impl DevEnv {
    #[must_use]
    pub fn from_env(env: &OrcaEnv) -> Self {
        let homes = utils::home::HomeEnv {
            orca_home: env.orca_home.clone(),
            home: env.home.clone(),
            cargo_test: utils::home::under_cargo_test(env.cargo_manifest_dir.is_some()),
        };
        let state_dir = homes
            .orca_home
            .clone()
            .or_else(|| homes.home_state_dir())
            .unwrap_or_else(|| PathBuf::from("/tmp").join(utils::home::APP_STATE_DIR));
        Self {
            orca_home: homes.orca_home(),
            state_file: utils::state::state_path_in(&state_dir),
            home: homes.home,
            cargo: env.cargo.clone(),
            cargo_home: env.cargo_home.clone(),
            path: env.path.clone(),
            cargo_build_target: env.cargo_build_target.clone(),
        }
    }

    fn read_state(&self) -> Result<Option<utils::state::DaemonState>> {
        utils::state::read_from(&self.state_file)
    }

    fn git(&self) -> std::process::Command {
        let mut cmd = utils::command::new("git");
        if let Some(path) = &self.path {
            cmd.env("PATH", path);
        }
        for inherited in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
        ] {
            cmd.env_remove(inherited);
        }
        cmd
    }
}

fn dev_repo_path(env: &DevEnv) -> Option<PathBuf> {
    Some(env.orca_home.as_ref()?.join(DEV_REPO_SUBDIR))
}

fn dev_pid_path(env: &DevEnv) -> Option<PathBuf> {
    Some(env.orca_home.as_ref()?.join("dev.pid"))
}

/// Find `cargo` for `dev_enable` — daemon-inherited PATH typically lacks
/// `~/.cargo/bin` because rustup's env hook only runs in interactive shells.
fn resolve_cargo_bin(env: &DevEnv) -> Option<PathBuf> {
    if let Some(p) = &env.cargo
        && p.is_file()
    {
        return Some(p.clone());
    }
    if let Some(home) = &env.cargo_home {
        let p = home.join("bin").join("cargo");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(home) = &env.home {
        let p = home.join(".cargo/bin/cargo");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path) = &env.path {
        for dir in std::env::split_paths(path) {
            let candidate = dir.join("cargo");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for candidate in [
        "/var/lib/orca/.cargo/bin/cargo",
        "/home/orca/.cargo/bin/cargo",
        "/root/.cargo/bin/cargo",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn read_dev_pid(env: &DevEnv) -> Option<u32> {
    std::fs::read_to_string(dev_pid_path(env)?)
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn write_dev_pid(env: &DevEnv, pid: u32) -> Result<()> {
    let path = dev_pid_path(env).context("no ORCA_HOME or HOME set")?;
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&path, format!("{pid}\n"))?;
    Ok(())
}

fn clear_dev_pid(env: &DevEnv) {
    if let Some(p) = dev_pid_path(env) {
        drop(std::fs::remove_file(p));
    }
}

fn pid_alive(pid: u32) -> bool {
    utils::command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .is_ok_and(|s| s.success())
}

#[derive(Debug)]
pub struct DevEnableResult {
    pub repo_path: String,
    pub cloned: bool,
    pub daemon_parked: bool,
}

pub fn cmd_dev_enable(env: &OrcaEnv, github_token: &str) -> Result<DevEnableResult> {
    dev_enable(&DevEnv::from_env(env), github_token)
}

fn dev_enable(env: &DevEnv, github_token: &str) -> Result<DevEnableResult> {
    let repo = dev_repo_path(env).context("no ORCA_HOME or HOME")?;

    if let Ok(Some(s)) = env.read_state()
        && matches!(s.mode, utils::state::DaemonMode::Dev)
        && pid_alive(s.daemon_pid)
    {
        return Ok(DevEnableResult {
            repo_path: repo.to_string_lossy().into(),
            cloned: false,
            daemon_parked: false,
        });
    }

    if let Some(pid) = read_dev_pid(env)
        && pid_alive(pid)
    {
        let daemon_state = env.read_state()?;
        let daemon_parked = daemon_state.as_ref().is_some_and(|s| {
            s.mode == utils::state::DaemonMode::Parked || s.mode == utils::state::DaemonMode::Dev
        });
        return Ok(DevEnableResult {
            repo_path: repo.to_string_lossy().into(),
            cloned: false,
            daemon_parked,
        });
    }

    let cloned = clone_dev_repo(env, &repo, github_token)?;
    let daemon_parked = park_daemon(env)?;

    let cargo_bin = resolve_cargo_bin(env)
        .context("locate cargo binary (install rustup and ensure ~/.cargo/bin is reachable)")?;
    let augmented_path = path_with_cargo(env, &cargo_bin)?;
    // Child is intentionally dropped without wait/kill: std::process::Child does
    // NOT kill on drop, so the cargo-watch process outlives this call by design.
    // Lifecycle is owned via the PID file written below; teardown happens via
    // explicit `kill` in the dev disable path, not Drop.
    let child = utils::command::new(&cargo_bin)
        .args(["watch", "-x", "run -- daemon"])
        .current_dir(&repo)
        .env("PATH", &augmented_path)
        .env("ORCA_DEV_PARENT_PID", "0")
        // Dev is a STATE, signalled by this env var (see `update::is_dev`).
        // The hot-reloaded daemon inherits it, so it reports mode=dev and the
        // updater won't pull a GitHub release over the local build.
        .env("ORCA_DEV", "1")
        .spawn()?;

    let watch_pid = child.id();
    write_dev_pid(env, watch_pid)?;

    if daemon_parked && let Ok(Some(mut s)) = env.read_state() {
        s.active_pid = watch_pid;
        drop(utils::state::write_to(&env.state_file, &s));
    }

    Ok(DevEnableResult {
        repo_path: repo.to_string_lossy().into(),
        cloned,
        daemon_parked,
    })
}

fn clone_dev_repo(env: &DevEnv, repo: &Path, github_token: &str) -> Result<bool> {
    use contract::config::APP_REPO_URL;

    if repo.exists() {
        return Ok(false);
    }
    if let Some(parent) = repo.parent() {
        std::fs::create_dir_all(parent)?;
        chmod_dir_owner_only(parent)
            .with_context(|| format!("chmod 0700 on dev dir {}", parent.display()))?;
    }
    let clone_url = if github_token.is_empty() {
        APP_REPO_URL.to_owned()
    } else if let Some(rest) = APP_REPO_URL.strip_prefix("https://") {
        format!("https://x-access-token:{github_token}@{rest}")
    } else {
        APP_REPO_URL.to_owned()
    };
    let status = env
        .git()
        .args([
            "clone",
            "--depth=1",
            &clone_url,
            repo.to_str().unwrap_or("."),
        ])
        .status()?;
    anyhow::ensure!(
        status.success(),
        "git clone failed (private repo — ensure `orca.github_token` secret is set on this host)"
    );
    Ok(true)
}

fn park_daemon(env: &DevEnv) -> Result<bool> {
    match env.read_state()? {
        Some(s) if s.mode == utils::state::DaemonMode::Daemon => {
            utils::command::new("kill")
                .args(["-USR1", &s.daemon_pid.to_string()])
                .status()?;
            wait_for_park(env, s.daemon_pid)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn path_with_cargo(env: &DevEnv, cargo_bin: &Path) -> Result<OsString> {
    let cargo_dir = cargo_bin.parent().unwrap_or_else(|| Path::new("/"));
    env.path.as_ref().map_or_else(
        || Ok(cargo_dir.as_os_str().to_owned()),
        |p| {
            let mut paths = vec![cargo_dir.to_path_buf()];
            paths.extend(std::env::split_paths(p));
            std::env::join_paths(paths).context("join PATH")
        },
    )
}

fn wait_for_park(env: &DevEnv, daemon_pid: u32) -> Result<()> {
    let deadline = std::time::Instant::now() + PARK_WAIT;
    let (wake, wakeups) = std::sync::mpsc::channel::<()>();
    let state_dir = env
        .state_file
        .parent()
        .context("state file has no parent dir")?;
    let on_change = wake.clone();
    let mut watcher = notify::recommended_watcher(move |_: notify::Result<notify::Event>| {
        on_change.send(()).ok();
    })?;
    notify::Watcher::watch(&mut watcher, state_dir, notify::RecursiveMode::NonRecursive)?;
    std::thread::spawn(move || {
        if utils::procs::wait_exit(daemon_pid, PARK_WAIT).unwrap_or(false) {
            wake.send(()).ok();
        }
    });
    loop {
        if parked_or_gone(env, daemon_pid) {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if wakeups.recv_timeout(left).is_err() {
            break;
        }
    }
    anyhow::bail!("daemon did not park within 5 s")
}

const PARK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const TERMINATE_GRACE: std::time::Duration = std::time::Duration::from_millis(2500);

fn parked_or_gone(env: &DevEnv, daemon_pid: u32) -> bool {
    if let Ok(Some(s)) = env.read_state()
        && (s.daemon_pid != daemon_pid || s.mode == utils::state::DaemonMode::Parked)
    {
        return true;
    }
    !pid_alive(daemon_pid)
}

#[derive(Debug, Clone, Copy)]
pub struct DevDisableResult {
    pub dev_process_stopped: bool,
    pub daemon_reclaimed: bool,
}

pub fn cmd_dev_disable(env: &OrcaEnv) -> Result<DevDisableResult> {
    dev_disable(&DevEnv::from_env(env))
}

fn dev_disable(env: &DevEnv) -> Result<DevDisableResult> {
    let dev_process_stopped = if let Some(pid) = read_dev_pid(env)
        && pid_alive(pid)
    {
        drop(
            utils::command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status(),
        );
        clear_dev_pid(env);
        true
    } else {
        clear_dev_pid(env);
        false
    };

    let daemon_reclaimed = match env.read_state()? {
        Some(s) if s.mode != utils::state::DaemonMode::Daemon => utils::command::new("kill")
            .args(["-USR2", &s.daemon_pid.to_string()])
            .status()
            .is_ok_and(|st| st.success()),
        _ => false,
    };

    Ok(DevDisableResult {
        dev_process_stopped,
        daemon_reclaimed,
    })
}

#[derive(Debug)]
pub struct DevSyncResult {
    pub commits_pulled: u32,
    pub already_up_to_date: bool,
    pub detail: String,
}

pub fn cmd_dev_sync(env: &OrcaEnv) -> Result<DevSyncResult> {
    dev_sync(&DevEnv::from_env(env))
}

fn dev_sync(env: &DevEnv) -> Result<DevSyncResult> {
    let repo = dev_repo_path(env).context("no ORCA_HOME or HOME")?;
    anyhow::ensure!(
        repo.exists(),
        "dev repo not found at {} — run `orca dev enable` first",
        repo.display()
    );

    let out = env
        .git()
        .args(["pull", "--ff-only"])
        .current_dir(&repo)
        .output()?;

    let detail = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    let combined = if stderr.is_empty() {
        detail.clone()
    } else {
        format!("{detail}\n{stderr}")
    };

    anyhow::ensure!(out.status.success(), "git pull failed: {combined}");

    let already_up_to_date = detail.contains("Already up to date");
    let commits_pulled = if already_up_to_date {
        0
    } else {
        u32::try_from(detail.lines().filter(|l| l.starts_with("   ")).count()).unwrap_or(u32::MAX)
    };

    Ok(DevSyncResult {
        commits_pulled,
        already_up_to_date,
        detail: combined,
    })
}

// ── isolated working-checkout overlay (Slice 1) ───────────────────────────────
//
// A LOCAL build from the developer's WORKING CHECKOUT (uncommitted changes and
// all) that supersedes the installed release for live verification — WITHOUT
// endangering prod. It runs under an isolated `ORCA_HOME` (`dev-instance`) on
// its own port block, so the prod daemon keeps running untouched: no park, no
// reclaim, no shared state. This is distinct from `cmd_dev_enable` above, which
// clones HEAD and parks prod for a fleet-style hot-reload.

/// Persisted description of the running dev overlay. Round-trips through
/// `<prod ORCA_HOME>/dev-overlay.json` so lifecycle verbs can find the child.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevOverlay {
    /// Working-checkout repo root the dev daemon builds from.
    pub checkout: PathBuf,
    /// Where the dev build writes `orca`, resolved at enable time in the
    /// build's own environment.
    pub bin_dir: PathBuf,
    /// Isolated `ORCA_HOME` for the dev instance.
    pub dev_home: PathBuf,
    pub http_port: u16,
    pub https_port: u16,
    pub mesh_port: u16,
    /// PID of the spawned supervisor (cargo-watch or cargo run).
    pub pid: u32,
    /// Process-group id of the supervisor. The supervisor is spawned as its own
    /// group leader (`process_group(0)`), so `pgid == pid` and the whole tree
    /// (cargo-watch → cargo run → dev daemon) shares it — killing `-pgid` reaps
    /// the grandchild daemon even during the initial build/boot window, before it
    /// has registered a pid in `dev_home/state.json`.
    #[serde(default)]
    pub pgid: u32,
    pub started_at: utils::time::Timestamp,
}

fn overlay_path(env: &DevEnv) -> Option<PathBuf> {
    Some(env.orca_home.as_ref()?.join(DEV_OVERLAY_FILE))
}

fn read_overlay(env: &DevEnv) -> Result<Option<DevOverlay>> {
    let Some(path) = overlay_path(env) else {
        return Ok(None);
    };
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path)?;
    // A torn/corrupt overlay must not wedge enable/disable/status: warn, drop
    // the bad file, and self-heal by treating it as no overlay.
    match serde_json::from_str(&raw) {
        Ok(overlay) => Ok(Some(overlay)),
        Err(e) => {
            tracing::warn!("ignoring corrupt dev overlay at {}: {e}", path.display());
            clear_overlay(env);
            Ok(None)
        }
    }
}

fn write_overlay(env: &DevEnv, overlay: &DevOverlay) -> Result<()> {
    let path = overlay_path(env).context("no ORCA_HOME or HOME set")?;
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    // Write to a temp sibling then atomically rename, so a crash mid-write can't
    // leave a torn overlay that later reads would choke on.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(overlay)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

fn clear_overlay(env: &DevEnv) {
    if let Some(p) = overlay_path(env) {
        drop(std::fs::remove_file(p));
    }
}

const DEV_OVERLAY_ENV: &str = "ORCA_DEV_OVERLAY";

#[must_use]
pub const fn is_dev_overlay_instance(env: &OrcaEnv) -> bool {
    env.dev_overlay
}

/// Default isolated dev home: `<prod ORCA_HOME>/dev-instance`.
fn default_dev_home(env: &DevEnv) -> Option<PathBuf> {
    Some(env.orca_home.as_ref()?.join(DEV_INSTANCE_SUBDIR))
}

/// The prod REST port this host would resolve, used as the base for dev ports.
/// Reads the port the prod daemon published at bind time, else the const.
fn prod_http_base(env: &DevEnv) -> u16 {
    if let Some(home) = &env.orca_home
        && let Ok(raw) = std::fs::read_to_string(home.join("http.port"))
        && let Ok(p) = raw.trim().parse::<u16>()
    {
        return p;
    }
    contract::config::APP_REST_HTTP_PORT
}

fn port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn allocate_dev_ports(base: u16) -> Result<(u16, u16, u16)> {
    let start = base.saturating_add(1000);
    let mut http = start;
    for _ in 0..64 {
        // Guard the triple against a high base port wrapping/overflowing u16.
        let (Some(https), Some(mesh)) = (http.checked_add(1), http.checked_add(2)) else {
            anyhow::bail!("dev port base {http} too high for a contiguous triple");
        };
        if port_is_free(http) && port_is_free(https) && port_is_free(mesh) {
            return Ok((http, https, mesh));
        }
        http = http
            .checked_add(10)
            .context("ran out of u16 port space scanning for a free dev port triple")?;
    }
    anyhow::bail!("no free dev port triple found near {start}")
}

/// Resolve the working-checkout repo root. `--path` if given, else the git
/// toplevel of the cwd. Errors clearly if it's not a git repo or not an orca
/// checkout.
fn resolve_checkout_root(env: &DevEnv, path: Option<&Path>) -> Result<PathBuf> {
    let start = match path {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir().context("resolve current dir")?,
    };
    let start_str = start.to_str().context("checkout path is not valid UTF-8")?;
    let out = env
        .git()
        .args(["-C", start_str, "rev-parse", "--show-toplevel"])
        .output()
        .context("run git rev-parse")?;
    anyhow::ensure!(
        out.status.success(),
        "{} is not inside a git repository",
        start.display()
    );
    let root = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    anyhow::ensure!(
        root.join("Cargo.toml").exists() && root.join("projects/server/Cargo.toml").exists(),
        "{} is not an orca checkout (missing projects/server)",
        root.display()
    );
    Ok(root)
}

/// Does `cargo watch` resolve? Falls back to a one-shot `cargo run` if not.
fn has_cargo_watch(cargo_bin: &Path) -> bool {
    utils::command::new(cargo_bin)
        .args(["watch", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Bootstrap the isolated instance's own vault dirs + PKI + CLI cert under
/// `dev_home`. The DB itself is created by the dev daemon on first boot
/// (migrations run against `dev_home/orca.db`). Idempotent; returns whether a
/// fresh CA had to be minted. NEVER touches prod PKI — `dev_home` is a distinct
/// state root.
fn bootstrap_dev_home(dev_home: &Path) -> Result<bool> {
    std::fs::create_dir_all(dev_home)?;
    chmod_dir_owner_only(dev_home)
        .with_context(|| format!("chmod 0700 on dev home {}", dev_home.display()))?;
    for sub in ["memory", "logs/sessions"] {
        std::fs::create_dir_all(dev_home.join(sub))?;
    }
    let pki_dir = dev_home.join(contract::config::APP_PKI_DIR);
    let fresh = !utils::pki::ca_cert_path(&pki_dir).exists();
    utils::pki::init(&pki_dir).context("init dev PKI")?;
    if !utils::pki::cli_client_cert_path(&pki_dir).exists() {
        utils::pki::issue_cli_client_cert(&pki_dir, "dev").context("issue dev CLI cert")?;
    }
    Ok(fresh)
}

#[derive(Debug)]
pub struct DevOverlayResult {
    pub checkout: String,
    pub dev_home: String,
    pub http_port: u16,
    pub pid: u32,
    pub used_cargo_watch: bool,
    pub bootstrapped: bool,
}

/// Bring up the isolated dev daemon from the working checkout. Prod is left
/// running and untouched — a different port block + home means no park.
pub fn cmd_dev_overlay_enable(env: &OrcaEnv, path: Option<&Path>) -> Result<DevOverlayResult> {
    dev_overlay_enable(&DevEnv::from_env(env), path)
}

fn dev_overlay_enable(env: &DevEnv, path: Option<&Path>) -> Result<DevOverlayResult> {
    if let Some(existing) = read_overlay(env)?
        && pid_alive(existing.pid)
    {
        anyhow::bail!(
            "dev overlay already running (pid {}, port {}) — run `orca dev disable` first",
            existing.pid,
            existing.http_port
        );
    }

    let checkout = resolve_checkout_root(env, path)?;
    let dev_home = default_dev_home(env).context("no ORCA_HOME or HOME to place dev-instance")?;
    // TOCTOU: `allocate_dev_ports` scans for a free triple, but the child binds
    // them a moment later — a racing process could grab one in between. Acceptable
    // on a single-user dev box; a lost race surfaces as a child bind failure that
    // crashes the dev daemon (not prod), which `disable` then cleans up.
    let (http, https, mesh) = allocate_dev_ports(prod_http_base(env))?;
    let bootstrapped = bootstrap_dev_home(&dev_home)?;

    let cargo_bin = resolve_cargo_bin(env)
        .context("locate cargo binary (install rustup and ensure ~/.cargo/bin is reachable)")?;
    let bin_dir = checkout_bin_dir(
        &checkout_target_dir(&cargo_bin, &checkout)?,
        configured_build_target(
            env.cargo_build_target.clone(),
            &cargo_config_files(env, &checkout),
        )?
        .as_deref(),
    );
    let augmented_path = path_with_cargo(env, &cargo_bin)?;

    let used_cargo_watch = has_cargo_watch(&cargo_bin);
    // Child is intentionally dropped without wait/kill (std::process::Child does
    // NOT kill on drop): the supervisor outlives this call by design and is torn
    // down via the overlay pgid in `cmd_dev_overlay_disable`, not Drop.
    let mut cmd = utils::command::new(&cargo_bin);
    if used_cargo_watch {
        cmd.args(["watch", "-x", "run -- daemon"]);
    } else {
        cmd.args(["run", "--", "daemon"]);
    }
    let child = cmd
        .current_dir(&checkout)
        // Own process group (leader pgid == child pid): lets `disable` signal the
        // whole tree (cargo-watch → cargo run → dev daemon) at once, reaping the
        // grandchild daemon even before it registers in dev_home/state.json.
        .process_group(0)
        .env("PATH", &augmented_path)
        // Isolated home + own port block ⇒ the dev daemon reads/writes its OWN
        // state.json, orca.db and http.port and binds only its own ports.
        .env("ORCA_HOME", &dev_home)
        .env("ORCA_HTTP_PORT", http.to_string())
        .env("ORCA_HTTPS_PORT", https.to_string())
        .env("ORCA_MESH_PORT", mesh.to_string())
        // Dev is a STATE (see `update::is_dev`): the updater won't pull a GitHub
        // release over the local build.
        .env("ORCA_DEV", "1")
        .env(DEV_OVERLAY_ENV, "1")
        .spawn()
        .context("spawn dev daemon supervisor")?;
    let pid = child.id();
    let group_leader = pid;

    // Persist the overlay AFTER spawn (pid is only known now). If that write
    // fails, never leave an untracked running supervisor: reap the whole group
    // before returning the error.
    if let Err(e) = write_overlay(
        env,
        &DevOverlay {
            checkout: checkout.clone(),
            bin_dir,
            dev_home: dev_home.clone(),
            http_port: http,
            https_port: https,
            mesh_port: mesh,
            pid,
            pgid: group_leader,
            started_at: utils::time::now(),
        },
    ) {
        terminate_group(group_leader);
        terminate(pid);
        return Err(e).context("record dev overlay (supervisor reaped)");
    }

    Ok(DevOverlayResult {
        checkout: checkout.to_string_lossy().into(),
        dev_home: dev_home.to_string_lossy().into(),
        http_port: http,
        pid,
        used_cargo_watch,
        bootstrapped,
    })
}

fn terminate_group(pgid: u32) {
    if pgid == 0 {
        return;
    }
    let members = utils::procs::group_members(pgid).unwrap_or_default();
    signal_group(pgid, "-TERM");
    let deadline = std::time::Instant::now() + TERMINATE_GRACE;
    let all_exited = members.iter().all(|&pid| {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        utils::procs::wait_exit(pid, left).unwrap_or(false)
    });
    if !all_exited {
        signal_group(pgid, "-KILL");
    }
}

fn signal_group(pgid: u32, signal: &str) {
    drop(
        utils::command::new("kill")
            .args([signal, &format!("-{pgid}")])
            .status(),
    );
}

fn terminate(pid: u32) {
    drop(
        utils::command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status(),
    );
    if !utils::procs::wait_exit(pid, TERMINATE_GRACE).unwrap_or(false) {
        drop(
            utils::command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status(),
        );
    }
}

#[derive(Debug)]
pub struct DevOverlayDisableResult {
    pub stopped: bool,
    pub purged: bool,
    pub dev_home: Option<String>,
}

pub fn cmd_dev_overlay_disable(env: &OrcaEnv, purge: bool) -> Result<DevOverlayDisableResult> {
    dev_overlay_disable(&DevEnv::from_env(env), purge)
}

fn dev_overlay_disable(env: &DevEnv, purge: bool) -> Result<DevOverlayDisableResult> {
    let Some(overlay) = read_overlay(env)? else {
        return Ok(DevOverlayDisableResult {
            stopped: false,
            purged: false,
            dev_home: None,
        });
    };

    let stopped = pid_alive(overlay.pid);
    // Kill the whole process group first: reaps cargo-watch, cargo run, and the
    // grandchild daemon in one shot — even mid-build, before it writes state.json.
    // Fall back to the leader pid for overlays written before pgid was tracked.
    if overlay.pgid != 0 {
        terminate_group(overlay.pgid);
    } else if stopped {
        terminate(overlay.pid);
    }
    // Belt-and-suspenders: if cargo-watch orphaned the daemon out of the group,
    // kill the real daemon via the dev home's own state.json so nothing survives
    // holding the dev port.
    if let Ok(Some(s)) = utils::state::read_from(&overlay.dev_home.join("state.json")) {
        terminate(s.daemon_pid);
        if s.active_pid != s.daemon_pid {
            terminate(s.active_pid);
        }
    }
    clear_overlay(env);

    let purged = purge && std::fs::remove_dir_all(&overlay.dev_home).is_ok();

    Ok(DevOverlayDisableResult {
        stopped,
        purged,
        dev_home: Some(overlay.dev_home.to_string_lossy().into()),
    })
}

#[derive(Default, Debug)]
pub struct DevOverlayStatus {
    pub running: bool,
    pub checkout: Option<String>,
    pub dev_home: Option<String>,
    pub http_port: Option<u16>,
    pub pid: Option<u32>,
    pub git_rev: Option<String>,
    pub dirty: Option<bool>,
}

/// Short git rev + dirty flag for a checkout, or `(None, None)` if git fails.
fn git_rev_dirty(env: &DevEnv, checkout: &Path) -> (Option<String>, Option<bool>) {
    let Some(dir) = checkout.to_str() else {
        return (None, None);
    };
    let rev = env
        .git()
        .args(["-C", dir, "rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    let dirty = env
        .git()
        .args(["-C", dir, "status", "--porcelain"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty());
    (rev, dirty)
}

pub fn cmd_dev_overlay_status(env: &OrcaEnv) -> Result<DevOverlayStatus> {
    dev_overlay_status(&DevEnv::from_env(env))
}

fn dev_overlay_status(env: &DevEnv) -> Result<DevOverlayStatus> {
    let Some(overlay) = read_overlay(env)? else {
        return Ok(DevOverlayStatus::default());
    };
    let (git_rev, dirty) = git_rev_dirty(env, &overlay.checkout);
    Ok(DevOverlayStatus {
        running: pid_alive(overlay.pid),
        checkout: Some(overlay.checkout.to_string_lossy().into()),
        dev_home: Some(overlay.dev_home.to_string_lossy().into()),
        http_port: Some(overlay.http_port),
        pid: Some(overlay.pid),
        git_rev,
        dirty,
    })
}

/// Env pairs that point a command at the dev instance (`orca dev exec`).
pub fn dev_overlay_exec_env(env: &OrcaEnv) -> Result<Vec<(String, String)>> {
    overlay_exec_env_for(&DevEnv::from_env(env))
}

fn overlay_exec_env_for(env: &DevEnv) -> Result<Vec<(String, String)>> {
    let overlay =
        read_overlay(env)?.context("no dev overlay running — run `orca dev enable` first")?;
    overlay_exec_env(&overlay, env.path.clone())
}

fn overlay_exec_env(
    overlay: &DevOverlay,
    inherited_path: Option<OsString>,
) -> Result<Vec<(String, String)>> {
    let bin_dir = &overlay.bin_dir;
    anyhow::ensure!(
        bin_dir.join("orca").is_file(),
        "no orca binary in {} — build the checkout first",
        bin_dir.display()
    );
    let inherited = inherited_path.unwrap_or_default();
    let rest = std::env::split_paths(&inherited).filter(|p| p != bin_dir);
    let path = std::env::join_paths(std::iter::once(bin_dir.clone()).chain(rest))
        .context("join PATH with the checkout's build dir")?;
    Ok(vec![
        ("PATH".into(), path.to_string_lossy().into()),
        (
            "ORCA_HOME".into(),
            overlay.dev_home.to_string_lossy().into(),
        ),
        ("ORCA_HTTP_PORT".into(), overlay.http_port.to_string()),
        ("ORCA_HTTPS_PORT".into(), overlay.https_port.to_string()),
        ("ORCA_MESH_PORT".into(), overlay.mesh_port.to_string()),
    ])
}

fn checkout_bin_dir(target_dir: &Path, build_target: Option<&str>) -> PathBuf {
    match build_target {
        Some(triple) if !triple.is_empty() => target_dir.join(triple).join("debug"),
        _ => target_dir.join("debug"),
    }
}

fn cargo_config_files(env: &DevEnv, checkout: &Path) -> Vec<PathBuf> {
    let cargo_home = env
        .cargo_home
        .clone()
        .or_else(|| env.home.as_ref().map(|h| h.join(".cargo")));
    checkout
        .ancestors()
        .map(|dir| dir.join(".cargo"))
        .chain(cargo_home)
        .flat_map(|dir| [dir.join("config.toml"), dir.join("config")])
        .collect()
}

fn configured_build_target(
    env_target: Option<String>,
    config_files: &[PathBuf],
) -> Result<Option<String>> {
    if let Some(target) = env_target.filter(|t| !t.is_empty()) {
        return Ok(Some(target));
    }
    for file in config_files.iter().filter(|f| f.is_file()) {
        let raw = std::fs::read_to_string(file)
            .with_context(|| format!("read cargo config {}", file.display()))?;
        let config: toml::Table = toml::from_str(&raw)
            .with_context(|| format!("parse cargo config {}", file.display()))?;
        let target = match config.get("build").and_then(|b| b.get("target")) {
            Some(toml::Value::String(triple)) => Some(triple.clone()),
            Some(toml::Value::Array(triples)) => triples
                .first()
                .and_then(toml::Value::as_str)
                .map(str::to_owned),
            _ => None,
        };
        if target.is_some() {
            return Ok(target);
        }
    }
    Ok(None)
}

fn checkout_target_dir(cargo_bin: &Path, checkout: &Path) -> Result<PathBuf> {
    #[derive(Deserialize)]
    struct Metadata {
        target_directory: PathBuf,
    }
    let out = utils::command::new(cargo_bin)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(checkout)
        .output()
        .context("run cargo metadata")?;
    anyhow::ensure!(
        out.status.success(),
        "cargo metadata in {} failed: {}",
        checkout.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let meta: Metadata = serde_json::from_slice(&out.stdout).context("parse cargo metadata")?;
    Ok(meta.target_directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn env_at(home: &Path) -> DevEnv {
        DevEnv {
            orca_home: Some(home.to_path_buf()),
            state_file: home.join("state.json"),
            ..DevEnv::default()
        }
    }

    fn clean_git() -> std::process::Command {
        let mut cmd = utils::command::new("git");
        for inherited in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
        ] {
            cmd.env_remove(inherited);
        }
        cmd
    }

    #[test]
    fn dev_repo_parent_is_chmoded_to_0700() {
        let dir = tempfile::tempdir().unwrap();
        let dev_dir = dir.path().join("dev");
        std::fs::create_dir_all(&dev_dir).unwrap();
        chmod_dir_owner_only(&dev_dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = std::fs::metadata(&dev_dir).unwrap().mode() & 0o777;
            assert_eq!(mode, 0o700, "dev dir should be 0700, got {mode:o}");
        }
    }

    #[test]
    fn dev_repo_path_uses_orca_home_and_subdir() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());

        let repo = dev_repo_path(&env).expect("repo path with ORCA_HOME set");
        assert_eq!(repo, home.path().join("dev").join("orca"));
        assert!(repo.ends_with("dev/orca"));
    }

    #[test]
    fn dev_repo_path_composes_onto_the_resolved_state_dir() {
        let home = tempfile::tempdir().unwrap();
        let orca_home = home.path().join("state");
        let env = DevEnv::from_env(&OrcaEnv {
            orca_home: Some(orca_home.clone()),
            ..OrcaEnv::default()
        });
        assert_eq!(
            dev_repo_path(&env).unwrap(),
            orca_home.join("dev").join("orca")
        );
        assert_eq!(env.state_file, orca_home.join("state.json"));

        let env = DevEnv::from_env(&OrcaEnv {
            home: Some(home.path().to_path_buf()),
            ..OrcaEnv::default()
        });
        assert_eq!(env.home.as_deref(), Some(home.path()));
        assert_eq!(env.state_file, home.path().join(".orca").join("state.json"));
        assert!(dev_repo_path(&env).unwrap().ends_with("dev/orca"));
    }

    #[test]
    fn dev_pid_path_is_dev_pid_under_orca_home() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());

        let pid = dev_pid_path(&env).expect("pid path with ORCA_HOME set");
        assert_eq!(pid, home.path().join("dev.pid"));
    }

    #[test]
    fn path_helpers_return_none_without_home() {
        let env = DevEnv::default();
        assert!(dev_repo_path(&env).is_none());
        assert!(dev_pid_path(&env).is_none());
    }

    #[test]
    fn write_then_read_dev_pid_roundtrips() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());

        write_dev_pid(&env, 4242).unwrap();
        // Parent dir must exist and file must carry a trailing newline.
        let raw = std::fs::read_to_string(home.path().join("dev.pid")).unwrap();
        assert_eq!(raw, "4242\n");
        assert_eq!(read_dev_pid(&env), Some(4242));
    }

    #[test]
    fn write_dev_pid_creates_missing_parent() {
        let home = tempfile::tempdir().unwrap();
        let nested = home.path().join("a").join("b");
        let env = env_at(&nested);

        write_dev_pid(&env, 7).unwrap();
        assert!(nested.join("dev.pid").is_file());
        assert_eq!(read_dev_pid(&env), Some(7));
    }

    #[test]
    fn write_dev_pid_errors_without_home() {
        let env = DevEnv::default();
        let err = write_dev_pid(&env, 1).unwrap_err();
        assert!(err.to_string().contains("ORCA_HOME") || err.to_string().contains("HOME"));
    }

    #[test]
    fn read_dev_pid_none_when_file_absent() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        assert_eq!(read_dev_pid(&env), None);
    }

    #[test]
    fn read_dev_pid_none_on_garbage_contents() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        std::fs::write(home.path().join("dev.pid"), "not-a-pid\n").unwrap();
        assert_eq!(read_dev_pid(&env), None);
    }

    #[test]
    fn read_dev_pid_trims_whitespace() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        std::fs::write(home.path().join("dev.pid"), "  915  \n").unwrap();
        assert_eq!(read_dev_pid(&env), Some(915));
    }

    #[test]
    fn clear_dev_pid_removes_file_and_is_idempotent() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let pid_file = home.path().join("dev.pid");
        std::fs::write(&pid_file, "5\n").unwrap();
        assert!(pid_file.exists());

        clear_dev_pid(&env);
        assert!(!pid_file.exists());
        // Second call on an already-absent file must not panic or error.
        clear_dev_pid(&env);
        assert!(!pid_file.exists());
    }

    #[test]
    fn resolve_cargo_bin_prefers_valid_cargo_env() {
        let dir = tempfile::tempdir().unwrap();
        let fake_cargo = dir.path().join("cargo");
        std::fs::write(&fake_cargo, b"#!/bin/sh\n").unwrap();
        let env = DevEnv {
            cargo: Some(fake_cargo.clone()),
            ..DevEnv::default()
        };

        assert_eq!(resolve_cargo_bin(&env), Some(fake_cargo));
    }

    #[test]
    fn resolve_cargo_bin_ignores_nonfile_cargo_and_uses_cargo_home() {
        let dir = tempfile::tempdir().unwrap();
        let cargo_home = tempfile::tempdir().unwrap();
        let bin = cargo_home.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let cargo = bin.join("cargo");
        std::fs::write(&cargo, b"x").unwrap();
        let env = DevEnv {
            cargo: Some(dir.path().to_path_buf()),
            cargo_home: Some(cargo_home.path().to_path_buf()),
            ..DevEnv::default()
        };

        assert_eq!(resolve_cargo_bin(&env), Some(cargo));
    }

    #[test]
    fn resolve_cargo_bin_finds_cargo_on_path() {
        let dir = tempfile::tempdir().unwrap();
        let cargo = dir.path().join("cargo");
        std::fs::write(&cargo, b"x").unwrap();
        let env = DevEnv {
            path: Some(dir.path().as_os_str().to_owned()),
            ..DevEnv::default()
        };

        assert_eq!(resolve_cargo_bin(&env), Some(cargo));
    }

    #[test]
    fn pid_alive_true_for_current_process() {
        assert!(pid_alive(std::process::id()));
    }

    #[test]
    fn pid_alive_false_for_unused_pid() {
        // Very high PID is not in use on any realistic system.
        assert!(!pid_alive(4_294_967_294));
    }

    #[test]
    fn cmd_dev_sync_errors_when_repo_missing() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        // DevSyncResult has no Debug impl, so `.err()` rather than `unwrap_err()`.
        let err = dev_sync(&env).expect_err("expected repo-missing error");
        assert!(
            err.to_string().contains("dev repo not found"),
            "unexpected error: {err}"
        );
    }

    /// Runs `git args...` in `dir` with deterministic identity, asserting success.
    fn git_in(dir: &Path, args: &[&str]) {
        let status = clean_git()
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .expect("git spawns");
        assert!(status.success(), "git {args:?} failed in {}", dir.display());
    }

    fn setup_synced_repo(home: &Path) -> (tempfile::TempDir, PathBuf) {
        let origin_td = tempfile::tempdir().unwrap();
        let origin = origin_td.path().to_path_buf();
        git_in(&origin, &["init", "-q"]);
        git_in(&origin, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let dev_orca = home.join("dev").join("orca");
        std::fs::create_dir_all(dev_orca.parent().unwrap()).unwrap();
        git_in(
            home,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                dev_orca.to_str().unwrap(),
            ],
        );
        (origin_td, origin)
    }

    #[test]
    fn cmd_dev_sync_already_up_to_date_pulls_zero_commits() {
        let home = tempfile::tempdir().unwrap();
        let env = DevEnv {
            path: Some("/usr/bin:/bin:/usr/local/bin".into()),
            ..env_at(home.path())
        };
        let _origin = setup_synced_repo(home.path());

        let r = dev_sync(&env).err();
        // Should be Ok, not an error.
        assert!(r.is_none(), "sync should succeed, got {r:?}");
        let r = dev_sync(&env).expect("second sync Ok");
        assert!(r.already_up_to_date, "no new commits → already up to date");
        assert_eq!(r.commits_pulled, 0);
        assert!(
            r.detail.contains("up to date") || r.detail.contains("up-to-date"),
            "detail should note up-to-date, got {:?}",
            r.detail
        );
    }

    #[test]
    fn cmd_dev_sync_fast_forwards_new_commit() {
        let home = tempfile::tempdir().unwrap();
        let env = DevEnv {
            path: Some("/usr/bin:/bin:/usr/local/bin".into()),
            ..env_at(home.path())
        };
        let (_origin_td, origin) = setup_synced_repo(home.path());

        // Add a new commit on origin so the clone can fast-forward.
        std::fs::write(origin.join("f.txt"), "hello\n").unwrap();
        git_in(&origin, &["add", "f.txt"]);
        git_in(&origin, &["commit", "-q", "-m", "add f"]);

        let r = dev_sync(&env).expect("fast-forward sync Ok");
        assert!(!r.already_up_to_date, "a new commit was pulled");
        assert!(
            r.detail.contains("Fast-forward") || r.detail.contains("Updating"),
            "detail should reflect a fast-forward, got {:?}",
            r.detail
        );
    }

    #[test]
    fn cmd_dev_sync_errors_without_home() {
        let env = DevEnv::default();
        // DevSyncResult has no Debug impl, so `.err()` rather than `unwrap_err()`.
        let err = dev_sync(&env).expect_err("expected no-home error");
        assert!(
            err.to_string().contains("ORCA_HOME") || err.to_string().contains("HOME"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn cmd_dev_disable_with_no_pid_and_no_state_is_clean_noop() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        // No dev.pid file and no daemon state file under this ORCA_HOME.
        let r = dev_disable(&env).expect("disable with nothing running is Ok");
        assert!(!r.dev_process_stopped, "no pid file → nothing to stop");
        assert!(!r.daemon_reclaimed, "no daemon state → nothing to reclaim");
    }

    #[test]
    fn cmd_dev_disable_clears_stale_pid_file_for_dead_pid() {
        // A pid file pointing at a dead pid: dev_process_stopped stays false
        // (pid not alive) but the stale file is cleared as a side effect.
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        std::fs::write(home.path().join("dev.pid"), "4294967294\n").unwrap();
        let r = dev_disable(&env).expect("disable Ok");
        assert!(!r.dev_process_stopped, "dead pid → not stopped");
        assert!(
            !home.path().join("dev.pid").exists(),
            "stale pid file must be cleared"
        );
    }

    #[test]
    fn resolve_cargo_bin_uses_home_dot_cargo_when_env_absent() {
        let home = tempfile::tempdir().unwrap();
        let cargo = home.path().join(".cargo").join("bin").join("cargo");
        std::fs::create_dir_all(cargo.parent().unwrap()).unwrap();
        std::fs::write(&cargo, b"x").unwrap();
        let env = DevEnv {
            home: Some(home.path().to_path_buf()),
            ..DevEnv::default()
        };

        assert_eq!(resolve_cargo_bin(&env), Some(cargo));
    }

    #[test]
    fn resolve_cargo_bin_returns_none_when_nothing_resolves() {
        let home = tempfile::tempdir().unwrap();
        let env = DevEnv {
            home: Some(home.path().to_path_buf()),
            ..DevEnv::default()
        };
        assert_eq!(resolve_cargo_bin(&env), None);
    }

    fn state_with(mode: utils::state::DaemonMode, daemon_pid: u32) -> utils::state::DaemonState {
        utils::state::DaemonState {
            daemon_pid,
            active_pid: daemon_pid,
            port: 12000,
            mode,
            binary: "/usr/local/bin/orca".to_owned(),
            version: "0.1.0".to_owned(),
            started_at: utils::time::now(),
        }
    }

    #[test]
    fn cmd_dev_enable_returns_early_when_dev_daemon_already_alive() {
        // State says mode=Dev with a live daemon_pid (this process): the first
        // early-return fires, so nothing is cloned or parked and no cargo-watch
        // is spawned.
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let me = std::process::id();
        utils::state::write_to(
            &env.state_file,
            &state_with(utils::state::DaemonMode::Dev, me),
        )
        .unwrap();

        let r = dev_enable(&env, "").expect("enable is Ok on already-dev state");
        assert!(!r.cloned, "existing repo/state → not cloned");
        assert!(!r.daemon_parked, "already dev → nothing parked");
        assert!(
            r.repo_path.ends_with("dev/orca"),
            "repo_path should point at the dev repo, got {}",
            r.repo_path
        );
    }

    #[test]
    fn cmd_dev_enable_returns_early_on_live_dev_pid_with_parked_daemon() {
        // No live Dev daemon in state (mode=Parked), but a live dev.pid file
        // exists → second early-return fires and reports the daemon as parked.
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let me = std::process::id();
        // Daemon state is Parked (not Dev), so the first branch is skipped.
        utils::state::write_to(
            &env.state_file,
            &state_with(utils::state::DaemonMode::Parked, me),
        )
        .unwrap();
        // A live dev-process pid triggers the second early return.
        std::fs::write(home.path().join("dev.pid"), format!("{me}\n")).unwrap();

        let r = dev_enable(&env, "").expect("enable Ok on live dev pid");
        assert!(!r.cloned);
        assert!(r.daemon_parked, "parked state → daemon_parked true");
    }

    #[test]
    fn cmd_dev_enable_live_dev_pid_reports_unparked_for_plain_daemon() {
        // Live dev.pid but state mode=Daemon → second branch reports
        // daemon_parked=false (daemon still owns the port).
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let me = std::process::id();
        utils::state::write_to(
            &env.state_file,
            &state_with(utils::state::DaemonMode::Daemon, me),
        )
        .unwrap();
        std::fs::write(home.path().join("dev.pid"), format!("{me}\n")).unwrap();

        let r = dev_enable(&env, "").expect("enable Ok");
        assert!(!r.cloned);
        assert!(!r.daemon_parked, "plain daemon → not parked");
    }

    #[test]
    fn dev_enable_result_fields_are_addressable() {
        // Guards the public result struct shape used by the CLI layer.
        let r = DevEnableResult {
            repo_path: "/tmp/x".into(),
            cloned: true,
            daemon_parked: false,
        };
        assert_eq!(r.repo_path, "/tmp/x");
        assert!(r.cloned);
        assert!(!r.daemon_parked);

        let d = DevDisableResult {
            dev_process_stopped: true,
            daemon_reclaimed: false,
        };
        assert!(d.dev_process_stopped);
        assert!(!d.daemon_reclaimed);

        let s = DevSyncResult {
            commits_pulled: 3,
            already_up_to_date: false,
            detail: "pulled".into(),
        };
        assert_eq!(s.commits_pulled, 3);
        assert!(!s.already_up_to_date);
        assert_eq!(s.detail, "pulled");
    }

    // ── isolated overlay (Slice 1) ────────────────────────────────────────────

    #[test]
    fn overlay_path_is_under_orca_home() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        assert_eq!(
            overlay_path(&env).unwrap(),
            home.path().join("dev-overlay.json")
        );
    }

    #[test]
    fn default_dev_home_is_dev_instance_under_orca_home() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        assert_eq!(
            default_dev_home(&env).unwrap(),
            home.path().join("dev-instance")
        );
    }

    #[test]
    fn overlay_roundtrips_through_disk() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());

        let overlay = DevOverlay {
            checkout: PathBuf::from("/src/orca"),
            bin_dir: PathBuf::from("/src/orca/target/debug"),
            dev_home: home.path().join("dev-instance"),
            http_port: 13000,
            https_port: 13001,
            mesh_port: 13002,
            pid: 4242,
            pgid: 4242,
            started_at: utils::time::now(),
        };
        write_overlay(&env, &overlay).unwrap();
        let read = read_overlay(&env).unwrap().expect("overlay present");
        assert_eq!(read.checkout, overlay.checkout);
        assert_eq!(read.http_port, 13000);
        assert_eq!(read.https_port, 13001);
        assert_eq!(read.mesh_port, 13002);
        assert_eq!(read.pid, 4242);
        assert_eq!(read.pgid, 4242, "process-group id must round-trip");
    }

    #[test]
    fn read_overlay_self_heals_on_corrupt_file() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let path = home.path().join("dev-overlay.json");
        // Garbage that is not valid DevOverlay JSON.
        std::fs::write(&path, "{ not json").unwrap();
        // Must not error — treated as no overlay and the bad file removed.
        assert!(read_overlay(&env).unwrap().is_none());
        assert!(!path.exists(), "corrupt overlay should be cleared");
    }

    #[test]
    fn write_overlay_leaves_no_temp_file() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        write_overlay(
            &env,
            &DevOverlay {
                checkout: PathBuf::from("/src/orca"),
                bin_dir: PathBuf::from("/src/orca/target/debug"),
                dev_home: home.path().join("dev-instance"),
                http_port: 13000,
                https_port: 13001,
                mesh_port: 13002,
                pid: 7,
                pgid: 7,
                started_at: utils::time::now(),
            },
        )
        .unwrap();
        // Atomic rename must not leave the temp sibling behind.
        assert!(home.path().join("dev-overlay.json").exists());
        assert!(!home.path().join("dev-overlay.json.tmp").exists());
        assert!(read_overlay(&env).unwrap().is_some());
    }

    #[test]
    fn allocate_dev_ports_errors_on_overflowing_base() {
        // Base near u16::MAX: base+1000 saturates to u16::MAX, so no contiguous
        // triple fits and the checked arithmetic must bail rather than wrap.
        let err = allocate_dev_ports(u16::MAX).unwrap_err();
        assert!(
            err.to_string().contains("too high"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn read_overlay_none_when_absent() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        assert!(read_overlay(&env).unwrap().is_none());
    }

    #[test]
    fn clear_overlay_removes_file_and_is_idempotent() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let path = home.path().join("dev-overlay.json");
        std::fs::write(&path, "{}").unwrap();
        clear_overlay(&env);
        assert!(!path.exists());
        clear_overlay(&env);
    }

    #[test]
    fn prod_http_base_reads_published_port_else_const() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        // No http.port file → compile-time const.
        assert_eq!(prod_http_base(&env), contract::config::APP_REST_HTTP_PORT);
        // With a published port → that wins.
        std::fs::write(home.path().join("http.port"), "12345\n").unwrap();
        assert_eq!(prod_http_base(&env), 12345);
    }

    // These two allocate REAL ports, and nextest runs each test in its own
    // process concurrently. Scanning from a shared base made them race: one
    // process bound the triple the other had just validated, so whichever lost
    // failed — a flake that hit roughly 1 run in 5, on a different test each
    // time. Distinct bases keep their scans from ever meeting.
    const BASE_FREE_TRIPLE: u16 = 12000;
    const BASE_SKIP_OCCUPIED: u16 = 13500;

    #[test]
    fn allocate_dev_ports_returns_free_contiguous_triple() {
        // Base+1000 offset, contiguous (http, http+1, http+2), all bindable.
        let (http, https, mesh) = allocate_dev_ports(BASE_FREE_TRIPLE).unwrap();
        assert!(
            http >= BASE_FREE_TRIPLE + 1000,
            "dev port is one 1000-block above prod"
        );
        assert_eq!(https, http + 1);
        assert_eq!(mesh, http + 2);
        // Prove bindability by BINDING, not by asking again: re-probing with
        // `port_is_free` re-opens the very window the allocator just closed, so
        // the assertion could fail without the allocator being wrong. Holding
        // the listeners is the actual guarantee callers depend on.
        let mut held = Vec::with_capacity(3);
        for p in [http, https, mesh] {
            held.push(
                std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, p))
                    .unwrap_or_else(|e| panic!("allocator returned unbindable port {p}: {e}")),
            );
        }
        assert_eq!(held.len(), 3);
    }

    #[test]
    fn allocate_dev_ports_skips_occupied_triple() {
        // Occupy the primary http slot so allocation advances to a later block.
        let (http, _, _) = allocate_dev_ports(BASE_SKIP_OCCUPIED).unwrap();
        let _held = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, http)).unwrap();
        let (http2, _, _) = allocate_dev_ports(BASE_SKIP_OCCUPIED).unwrap();
        assert_ne!(http2, http, "must not reuse the bound port");
    }

    #[test]
    fn resolve_checkout_root_errors_outside_git_repo() {
        let dir = tempfile::tempdir().unwrap();
        let err = resolve_checkout_root(&DevEnv::default(), Some(dir.path())).unwrap_err();
        assert!(
            err.to_string().contains("not inside a git repository"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn resolve_checkout_root_errors_when_not_orca_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        // A git repo, but with no projects/server → not an orca checkout.
        let ok = clean_git()
            .args(["-C", root.to_str().unwrap(), "init", "-q"])
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let err = resolve_checkout_root(&DevEnv::default(), Some(&root)).unwrap_err();
        assert!(
            err.to_string().contains("not an orca checkout"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn resolve_checkout_root_accepts_orca_shaped_repo() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        clean_git()
            .args(["-C", root.to_str().unwrap(), "init", "-q"])
            .status()
            .unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::create_dir_all(root.join("projects/server")).unwrap();
        std::fs::write(root.join("projects/server/Cargo.toml"), "[package]\n").unwrap();
        assert_eq!(
            resolve_checkout_root(&DevEnv::default(), Some(&root)).unwrap(),
            root
        );
    }

    #[test]
    fn cmd_dev_overlay_disable_noop_without_overlay() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let r = dev_overlay_disable(&env, false).expect("disable Ok with no overlay");
        assert!(!r.stopped);
        assert!(!r.purged);
        assert!(r.dev_home.is_none());
    }

    #[test]
    fn cmd_dev_overlay_status_reports_not_running_without_overlay() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let s = dev_overlay_status(&env).expect("status Ok");
        assert!(!s.running);
        assert!(s.pid.is_none());
        assert!(s.checkout.is_none());
    }

    #[test]
    fn dev_overlay_exec_env_errors_without_overlay() {
        let home = tempfile::tempdir().unwrap();
        let env = env_at(home.path());
        let err = overlay_exec_env_for(&env).unwrap_err();
        assert!(err.to_string().contains("no dev overlay running"));
    }

    fn overlay_with_bin(bin_dir: &Path) -> DevOverlay {
        DevOverlay {
            checkout: PathBuf::from("/src/orca"),
            bin_dir: bin_dir.to_path_buf(),
            dev_home: PathBuf::from("/dev/home"),
            http_port: 13000,
            https_port: 13001,
            mesh_port: 13002,
            pid: 1,
            pgid: 1,
            started_at: utils::time::now(),
        }
    }

    fn bin_dir_with_orca() -> tempfile::TempDir {
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("orca"), b"").unwrap();
        bin
    }

    #[test]
    fn overlay_exec_env_projects_home_and_ports() {
        let bin = bin_dir_with_orca();
        let pairs = overlay_exec_env(&overlay_with_bin(bin.path()), None).unwrap();
        let map: std::collections::HashMap<_, _> = pairs.into_iter().collect();
        assert_eq!(map["ORCA_HOME"], "/dev/home");
        assert_eq!(map["ORCA_HTTP_PORT"], "13000");
        assert_eq!(map["ORCA_MESH_PORT"], "13002");
    }

    #[test]
    fn overlay_exec_env_leads_path_with_the_recorded_bin_dir_once() {
        let bin = bin_dir_with_orca();
        let inherited = std::env::join_paths([
            PathBuf::from("/usr/bin"),
            bin.path().to_path_buf(),
            PathBuf::from("/bin"),
        ])
        .unwrap();
        let pairs = overlay_exec_env(&overlay_with_bin(bin.path()), Some(inherited)).unwrap();
        let map: std::collections::HashMap<_, _> = pairs.into_iter().collect();
        let path: Vec<PathBuf> = std::env::split_paths(&map["PATH"]).collect();
        assert_eq!(
            path,
            [
                bin.path().to_path_buf(),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin")
            ]
        );
    }

    #[test]
    fn overlay_exec_env_errors_without_a_built_orca() {
        let empty = tempfile::tempdir().unwrap();
        let err = overlay_exec_env(&overlay_with_bin(empty.path()), None).unwrap_err();
        assert!(err.to_string().contains("no orca binary"), "{err}");
    }

    fn cargo_config(dir: &Path, body: &str) -> PathBuf {
        let file = dir.join("config.toml");
        std::fs::write(&file, body).unwrap();
        file
    }

    #[test]
    fn build_target_comes_from_the_nearest_cargo_config() {
        let near = tempfile::tempdir().unwrap();
        let far = tempfile::tempdir().unwrap();
        let files = vec![
            near.path().join("missing.toml"),
            cargo_config(
                near.path(),
                "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n",
            ),
            cargo_config(far.path(), "[build]\ntarget = \"aarch64-apple-darwin\"\n"),
        ];
        assert_eq!(
            configured_build_target(None, &files).unwrap().as_deref(),
            Some("x86_64-unknown-linux-gnu")
        );
    }

    #[test]
    fn cargo_build_target_env_overrides_cargo_config() {
        let dir = tempfile::tempdir().unwrap();
        let files = vec![cargo_config(
            dir.path(),
            "[build]\ntarget = \"aarch64-apple-darwin\"\n",
        )];
        assert_eq!(
            configured_build_target(Some("wasm32-wasip1".into()), &files)
                .unwrap()
                .as_deref(),
            Some("wasm32-wasip1")
        );
    }

    #[test]
    fn a_target_list_builds_into_its_first_triple() {
        let dir = tempfile::tempdir().unwrap();
        let files = vec![cargo_config(
            dir.path(),
            "[build]\ntarget = [\"aarch64-apple-darwin\", \"x86_64-apple-darwin\"]\n",
        )];
        assert_eq!(
            configured_build_target(None, &files).unwrap().as_deref(),
            Some("aarch64-apple-darwin")
        );
    }

    #[test]
    fn no_configured_target_builds_into_the_host_dir() {
        let dir = tempfile::tempdir().unwrap();
        let files = vec![cargo_config(dir.path(), "[build]\njobs = 4\n")];
        assert_eq!(
            configured_build_target(Some(String::new()), &files).unwrap(),
            None
        );
    }

    #[test]
    fn checkout_bin_dir_nests_under_the_build_target_triple() {
        let target = Path::new("/t");
        assert_eq!(checkout_bin_dir(target, None), Path::new("/t/debug"));
        assert_eq!(checkout_bin_dir(target, Some("")), Path::new("/t/debug"));
        assert_eq!(
            checkout_bin_dir(target, Some("aarch64-apple-darwin")),
            Path::new("/t/aarch64-apple-darwin/debug")
        );
    }

    #[test]
    fn only_the_overlay_flag_marks_the_overlay_instance() {
        let with = |pairs: &[(&str, &str)]| {
            OrcaEnv::from_vars(
                contract::config::EntryPoint::Tool,
                pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())),
            )
            .unwrap()
        };
        assert!(is_dev_overlay_instance(&with(&[(DEV_OVERLAY_ENV, "1")])));
        assert!(!is_dev_overlay_instance(&with(&[(DEV_OVERLAY_ENV, "0")])));
        assert!(!is_dev_overlay_instance(&with(&[])));
        assert!(!is_dev_overlay_instance(&with(&[("ORCA_DEV", "1")])));
    }

    #[test]
    fn bootstrap_dev_home_creates_isolated_vault_and_pki() {
        let _lock = crate::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let dev_home = dir.path().join("dev-instance");
        let fresh = bootstrap_dev_home(&dev_home).expect("bootstrap Ok");
        assert!(fresh, "first bootstrap mints a fresh CA");
        assert!(dev_home.join("memory").is_dir());
        assert!(dev_home.join("logs/sessions").is_dir());
        assert!(utils::pki::ca_cert_path(&dev_home.join(contract::config::APP_PKI_DIR)).exists());
        // Idempotent: second run must not re-mint.
        assert!(!bootstrap_dev_home(&dev_home).expect("second bootstrap Ok"));
    }
}

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::io::Write as _;

#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

use contract::config::{Config, DevMode, EntryPoint, OrcaEnv};
use dev::dev_serve as dev_serve_cmd;
use dev::mode as dev_mode;
use orca::mcp;
use orca::serve;
use orca::serve::openapi::orca_spec_json;
use system_lifecycle::hook::{self as hook_cmd, HookAction};

#[derive(Parser)]
#[command(
    name = "orca",
    about = "Manage a fleet of machines from one CLI, REST API and MCP server",
    after_help = "Fleet and plugin verbs run as `orca <domain> <verb>`; plugin domains appear once the plugin is loaded (`orca plugin list`).",
    version = env!("ORCA_VERSION"),
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(
        about = "Interactive viewer for the daemon log (`~/.orca/logs/daemon.jsonl`).",
        long_about = "Interactive viewer for the daemon log (`~/.orca/logs/daemon.jsonl`).\n\nToggle levels and targets live, search, and copy a line exactly."
    )]
    Logs {
        #[arg(long, value_name = "FILE")]
        #[arg(help = "Log file to open. Default: `$ORCA_HOME/logs/daemon.jsonl`.")]
        path: Option<std::path::PathBuf>,
        #[arg(long = "tail-bytes", value_name = "N")]
        #[arg(
            help = "How much of the tail to load, in bytes. The file is unrotated and can reach hundreds of MB, so the viewer reads a window, not all."
        )]
        tail_bytes: Option<u64>,
    },

    #[command(about = "Start the MCP stdio server exposing orca tools to MCP clients")]
    McpServe,

    #[command(about = "Start the orca web server (docs + services UI)")]
    Serve {
        #[arg(long)]
        #[arg(help = "Dev mode: spawn Vite dev server for hot reload")]
        dev: bool,
        #[arg(short, long)]
        #[arg(
            help = "HTTP port to bind. Unset ⇒ resolved per-instance via `db::ports::http_port()` (env `ORCA_HTTP_PORT` > persisted DB port > const `APP_REST_HTTP_PORT`). An explicit `--port` overrides all."
        )]
        port: Option<u16>,
    },

    #[command(
        about = "Run the orca daemon (REST, MCP and mesh) in the foreground.",
        long_about = "Run the orca daemon (REST, MCP and mesh) in the foreground.\n\nSIGUSR1 parks the port for a dev server; SIGUSR2 reclaims it. Manage the installed service with `orca system daemon <status|stop|install|uninstall>`."
    )]
    Daemon {
        #[arg(short, long)]
        #[arg(
            help = "HTTP port to bind. Unset ⇒ resolved per-instance via `db::ports::http_port()` (env > persisted DB port > const)."
        )]
        port: Option<u16>,
    },

    #[command(
        about = "Dev mode. With no subcommand: start an in-process dev server that parks the stable daemon on the port and reclaims on exit. Subcommands manage an ISOLATED working-checkout overlay that runs alongside prod (own home + port), leaving the prod daemon untouched."
    )]
    Dev {
        #[command(subcommand)]
        action: Option<DevAction>,
        #[arg(short, long)]
        #[arg(
            help = "HTTP port for the in-process parking dev server (no-subcommand form). Unset ⇒ resolved per-instance via `db::ports::http_port()` (env > persisted DB port > const)."
        )]
        port: Option<u16>,
    },

    #[command(
        about = "Serve a locally built linux binary so fleet members can hot-reload it.",
        long_about = "Serve a locally built linux binary so fleet members can hot-reload it.\n\nRun this on the dev machine after `cargo build --release --target x86_64-unknown-linux-gnu`. On each peer: `orca system update --dev-source http://<dev-ip>:12009` The daemon auto-polls and restarts when a new build lands."
    )]
    DevServe {
        #[arg(long, value_name = "PATH")]
        #[arg(
            help = "Path to the binary to serve (default: target/x86_64-unknown-linux-gnu/release/orca)"
        )]
        binary: Option<std::path::PathBuf>,
        #[arg(long, default_value_t = 12009)]
        #[arg(help = "Port to listen on (default: 12009)")]
        port: u16,
    },

    #[command(about = "Mesh networking — bootstrap, pairing, trust, peer management")]
    Mesh {
        #[command(subcommand)]
        action: MeshAction,
    },

    #[command(
        about = "Handlers invoked by Claude Code hooks (session-start, bash-guard, pii-scan, …)"
    )]
    Hook {
        #[command(subcommand)]
        action: HookAction,
    },

    #[command(about = "Print orca's OpenAPI 3 spec to stdout as raw JSON, with no envelope")]
    Openapi {
        #[command(subcommand)]
        action: OpenapiAction,
    },

    #[command(
        about = "Local-only administration: user recovery and the root-only privileged appliers the daemon calls via `sudo -n`. Never exposed over REST/MCP."
    )]
    Admin {
        #[command(subcommand)]
        action: AdminAction,
    },

    #[command(external_subcommand)]
    #[command(about = "Any first argument that is not a command above and not a known domain")]
    Op(Vec<String>),
}

#[derive(Subcommand)]
enum DevAction {
    #[command(
        about = "Bring up an isolated dev daemon built from your WORKING CHECKOUT (uncommitted changes included) on its own port + home. Prod keeps running untouched — no park, no shared state."
    )]
    Enable {
        #[arg(long, value_name = "DIR")]
        #[arg(help = "Working-checkout repo root. Default: git toplevel of the cwd.")]
        path: Option<std::path::PathBuf>,
    },
    #[command(about = "Stop the isolated dev daemon. State is preserved unless `--purge`.")]
    Disable {
        #[arg(long)]
        #[arg(help = "Also remove the isolated dev home (fresh state on next enable)")]
        purge: bool,
    },
    #[command(about = "Show the isolated dev instance: running, home, port, pid, git rev/dirty")]
    Status,
    #[command(
        about = "Run a command against the dev instance (`ORCA_HOME`/`ORCA_HTTP_PORT` set), e.g. `orca dev exec -- orca system list`."
    )]
    Exec {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "CMD"
        )]
        cmd: Vec<String>,
    },
    #[command(about = "`git pull --ff-only` the cloned `$ORCA_HOME/dev/orca` repo")]
    Sync,
    #[command(hide = true)]
    #[command(
        about = "DEV-ONLY: live terminal client for `/api/subscribe/fleet-update`, proving the wire format against a real WebSocket before any real frontend touches it. Hidden — not a first-class CLI feature."
    )]
    SubscribeTui {
        #[arg(long)]
        #[arg(
            help = "WS endpoint. Default: `ws://127.0.0.1:<this host's REST port>/api/subscribe/fleet-update`."
        )]
        url: Option<String>,
        #[arg(long)]
        #[arg(
            help = "Bearer token presented to `require_auth` (e.g. from `orca auth token create`)."
        )]
        token: String,
    },
}

#[derive(Subcommand)]
enum MeshAction {
    #[command(
        about = "Founder bootstrap. Creates the mesh CA + this host's mesh cert. Idempotent."
    )]
    Init,
    #[command(about = "Show orcas seen on the network (mDNS-discovered)")]
    Discover,
    #[command(about = "Show pending mesh-membership offers awaiting `orca mesh accept`")]
    Pending,
    #[command(about = "Accept an inbound offer by pairing code (printed on the inviter's CLI)")]
    Accept { code: String },
    #[command(
        about = "Manual fallback when mDNS doesn't see the inviter — point at a specific addr `host[:port]`. Alias for `orca mesh join`."
    )]
    Connect {
        addr: String,
        #[arg(long)]
        #[arg(help = "Join token; `-` reads it from stdin. Falls back to `ORCA_JOIN_TOKEN`.")]
        token: Option<String>,
    },
    #[command(
        about = "Joiner-initiated handshake. Dials the inviter over the bootstrap channel (TOFU first contact, then signed-echo fp check) and lands a pending inbound offer ready for `orca mesh accept`. Requires a join token from `orca mesh token` on the inviter."
    )]
    Join {
        addr: String,
        #[arg(long)]
        #[arg(help = "Join token; `-` reads it from stdin. Falls back to `ORCA_JOIN_TOKEN`.")]
        token: Option<String>,
    },
    #[command(about = "Issue a single-use, short-lived join token for one joiner")]
    Token,
    #[command(
        about = "Manually push an offer to a known address (inviter side, when mDNS doesn't see the joiner)"
    )]
    Offer { addr: String },
    #[command(
        about = "One-shot inviter flow: push an offer to `addr`, print the pairing code, and block until the joiner accepts (or the offer expires). Wraps `orca mesh offer` + the wait the operator would otherwise do manually."
    )]
    Pair { addr: String },
    #[command(about = "List known peers")]
    List,
    #[command(about = "Show days-remaining + rotation status for every cert on this host")]
    CertStatus,
    #[command(
        about = "Rotate the mesh CA. Both old (`previous`) and new (`current`) CAs are trusted during the overlap window; existing peer certs stay valid until they auto-rotate or the overlap expires."
    )]
    CaRotate {
        #[arg(long, default_value_t = 14)]
        overlap_days: i64,
    },
    #[command(
        about = "Leave the mesh. Notifies peers, wipes mesh PKI + mesh tables. Use `--wipe-secrets` to also truncate the secrets table; `--wipe-all` for a near-fresh-install state (also wipes plugin_data, oauth tokens, profile credentials). Bootstrap identity (host pubkey) is preserved."
    )]
    Leave {
        #[arg(long)]
        wipe_secrets: bool,
        #[arg(long)]
        wipe_all: bool,
    },
}

#[derive(Subcommand)]
enum OpenapiAction {
    #[command(about = "Print the live OpenAPI 3 JSON spec to stdout (no envelope, no server boot)")]
    Emit {
        #[arg(
            long = "plugin-manifest",
            value_name = "PATH",
            help = "Plugin tool manifest (the JSON array a plugin prints under ORCA_PLUGIN_DUMP_MANIFEST=1) whose tools to include; repeatable"
        )]
        plugin_manifests: Vec<std::path::PathBuf>,
    },
}

#[derive(Subcommand)]
enum AdminAction {
    #[command(
        about = "Reset a user's password. Reads the new password from stdin (no plaintext on argv). Requires shell access to this host's `orca` user — there is deliberately no REST/MCP/peer surface for this command."
    )]
    ResetPassword {
        #[arg(help = "Username (case-insensitive). Must already exist in `users`.")]
        username: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        #[arg(
            help = "Revoke every active session for the user after the password change. Default true."
        )]
        revoke_sessions: bool,
    },
    #[command(
        about = "Privileged autofs applier: reads a JSON `PrivilegedOp` from stdin and executes it as root (write validated config files + restart autofs, or force-unmount wedged mounts). Invoked by the daemon via `sudo -n` — the one privileged surface for storage. Never exposed over REST/MCP/peer."
    )]
    StorageApply,
    #[command(
        about = "Privileged in-container exec for Proxmox LXC: reads a JSON `LxcExecOp` (`{vmid, argv}`) from stdin and runs `pct exec <vmid> -- <argv>` as root, with `argv[0]` checked against a fixed allowlist. Invoked by the daemon via `sudo -n` — the privileged surface for LXC deployment updates. Never exposed over REST/MCP/peer."
    )]
    LxcExec,
    #[command(
        about = "Privileged file push for Proxmox LXC: reads a JSON `LxcPushOp` (`{vmid, path, contents, mode?, owner?}`) from stdin and runs `pct push <vmid> <host-tmp> <path>` as root, staging the bytes in a root-chosen O_EXCL temp file (never a caller-supplied host path). Invoked by the daemon via `sudo -n` — the privileged surface for `guest write_file`. Never exposed over REST/MCP/peer."
    )]
    LxcPush,
    #[command(
        about = "Privileged device passthrough for Proxmox LXC: reads a JSON `LxcDevPassthroughOp` (`{vmid, dev_path}`) from stdin and runs `pct set <vmid> -dev0 <dev_path>` as root, with `dev_path` checked against a fixed allowlist. Invoked by the daemon via `sudo -n` — the privileged surface for binding a host device into an LXC. Never exposed over REST/MCP/peer."
    )]
    LxcDevPassthrough,
    #[command(
        about = "Privileged crontab access: reads a JSON `CronOp` (`read`, or a hash-checked `write` of one user's crontab) from stdin, capped in size, and runs `crontab -u <user> -l` / `crontab -u <user> -` as root. Only users listed in the root-owned `/etc/orca/cron-users` are served; uid 0 never is. Invoked by the daemon via `sudo -n` for `system.cron.*`. Never exposed over REST/MCP/peer."
    )]
    CronApply,
    #[command(
        about = "Move orca's `orca.service` system unit onto `orca-daemon.service` as root. Takes no input; invoked by the daemon via `sudo -n` at startup. Never exposed over REST/MCP/peer."
    )]
    UnitMigrate,
    #[command(
        about = "Generic privileged seam for plugins: reads `{plugin, op, payload}` JSON from stdin, resolves `plugin` only in the installed-plugin dir, checks its binary (owned by the invoking user) against the sha256 in the root-owned trust store written by `admin plugin-trust`, and runs it as root as `<plugin> --privileged-op` with `{op, payload}` on stdin, a clean env, its own process group and a timeout. Relays the plugin's JSON reply and exit status. Invoked via `sudo -n`; never exposed over REST/MCP/peer."
    )]
    PluginApply,
    #[command(
        about = "Record the invoking user's installed `<name>` plugin binary as trusted for `plugin-apply`, in the root-owned store under `/etc/orca/plugin-trust`, once its `<name>.minisig` release signature verifies against a trusted key and names this plugin and binary hash. Must run as root. Re-run after every plugin update."
    )]
    PluginTrust {
        #[arg(help = "Installed plugin name (the file under `~/.orca/plugins`)")]
        name: String,
        #[arg(long)]
        #[arg(help = "Development only: record the binary without a signature check")]
        unsigned: bool,
    },
    #[command(
        about = "`plugin-trust` with the signature required and the plugin name read from stdin, so its sudoers grant names no argument wildcard. Invoked by the daemon via `sudo -n` after a catalog install saves a signature."
    )]
    PluginTrustSigned,
    #[command(
        about = "List all users (id, username, role, updated_at). Local-only; requires shell + DB access. Used to diagnose replicated user-id divergence."
    )]
    ListUsers,
    #[command(
        about = "Delete a single user row by id. Local-only. Used to remove a divergent duplicate user (same username, different id) that is blocking `users` replication merge (UNIQUE(username_lower))."
    )]
    PruneUser {
        #[arg(help = "The exact `users.id` to delete")]
        id: String,
        #[arg(long, default_value_t = false)]
        #[arg(
            help = "Delete even if it is the last admin on this host. Safe in a mesh: a fleet-canonical admin backfills via replication once the colliding row is gone."
        )]
        force: bool,
    },
    #[command(
        about = "Set a user's role. Local-only. The only way to grant `super-admin` — there is deliberately no REST/MCP path to self-promote."
    )]
    SetRole {
        #[arg(help = "The exact `users.id` to update (see `list-users`)")]
        id: String,
        #[arg(help = "One of `read-only`, `user`, `admin`, `super-admin`")]
        role: String,
    },
}

/// Persistent tee path for the daemon's structured JSON log:
/// `<state_dir>/logs/daemon.jsonl` (`$ORCA_HOME`/`$HOME/.orca`). Creates the
/// `logs` dir if it can; returns `None` when no state dir resolves or the dir
/// can't be created, in which case logging falls back to stderr-only. Never a
/// /tmp path — /tmp is RAM-backed on some hosts and grew unbounded on others.
fn daemon_log_path() -> Option<String> {
    daemon_log_path_under(&contract::config::paths::orca_home()?)
}

fn daemon_log_path_under(orca_home: &std::path::Path) -> Option<String> {
    let logs = orca_home.join("logs");
    std::fs::create_dir_all(&logs).ok()?;
    Some(
        logs.join(contract::config::APP_DAEMON_JSONL_FILE)
            .to_string_lossy()
            .into_owned(),
    )
}

#[derive(Debug)]
struct ExitWith(i32);

impl std::fmt::Display for ExitWith {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit status {}", self.0)
    }
}

impl std::error::Error for ExitWith {}

const ENV_CONFIG_EXIT: i32 = 78;

fn entry_point(argv: &[String]) -> EntryPoint {
    match argv.get(1).map(String::as_str) {
        Some("daemon" | "serve") => EntryPoint::Daemon,
        _ => EntryPoint::Cli,
    }
}

fn load_env() -> Result<OrcaEnv> {
    let argv: Vec<String> = std::env::args().collect();
    let env = match OrcaEnv::load(entry_point(&argv)) {
        Ok(env) => env,
        Err(report) => {
            say_err(format_args!("orca: {report}"))?;
            return Err(ExitWith(ENV_CONFIG_EXIT).into());
        }
    };
    if let Some(filter) = env.log.as_deref()
        && let Err(e) = plugin_toolkit::logging::check_filter(filter)
    {
        say_err(format_args!("orca: ORCA_LOG: {e:#}"))?;
        return Err(ExitWith(ENV_CONFIG_EXIT).into());
    }
    Ok(env)
}

fn exit_for_requested_restart() -> Result<()> {
    if serve::restart_requested() {
        return Err(ExitWith(serve::RESTART_EXIT_CODE).into());
    }
    Ok(())
}

fn say(line: impl std::fmt::Display) -> Result<()> {
    writeln!(std::io::stdout().lock(), "{line}")?;
    Ok(())
}

fn say_err(line: impl std::fmt::Display) -> Result<()> {
    writeln!(std::io::stderr().lock(), "{line}")?;
    Ok(())
}

fn prompt(text: &str) -> Result<()> {
    let mut err = std::io::stderr().lock();
    write!(err, "{text}")?;
    err.flush()?;
    Ok(())
}

fn main() -> Result<std::process::ExitCode> {
    utils::tls::ensure_crypto_provider();
    utils::capabilities::clear_inherited_ambient();
    match run() {
        Ok(()) => Ok(std::process::ExitCode::SUCCESS),
        Err(e) => {
            if let Some(message) = hook_cmd::blocked_message(&e) {
                if let Err(write_err) = say_err(message) {
                    tracing::debug!(error = %write_err, "hook block message write failed");
                }
                return Ok(std::process::ExitCode::from(2));
            }
            match e.downcast::<ExitWith>() {
                Ok(ExitWith(code)) => Ok(std::process::ExitCode::from(
                    u8::try_from(code.rem_euclid(256)).unwrap_or(1),
                )),
                Err(e) => Err(e),
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn log_tee_path() -> Option<String> {
    if system::update::is_unraid() {
        Some("/mnt/user/appdata/orca/.orca/logs/daemon.jsonl".to_owned())
    } else {
        daemon_log_path()
    }
}

#[cfg(not(target_os = "linux"))]
fn log_tee_path() -> Option<String> {
    daemon_log_path()
}

const BUILTIN_COMMANDS: &[&str] = &[
    "logs",
    "mcp-serve",
    "serve",
    "daemon",
    "dev",
    "dev-serve",
    "mesh",
    "openapi",
    "admin",
    "hook",
    "help",
];

fn names_static_op(rest_args: &[String]) -> bool {
    let Some(first) = rest_args.first() else {
        return false;
    };
    let names_domain = (1..=rest_args.len()).any(|depth| {
        let Some(domain_words) = rest_args.get(..depth) else {
            return false;
        };
        let dom = domain_words.join(".");
        let verb_opt = rest_args.get(depth);
        let is_domain_help = matches!(verb_opt.map(String::as_str), Some("--help" | "-h"));
        dispatch::cli::ops().any(|o| {
            o.domain == dom
                && (is_domain_help || verb_opt.is_none() || verb_opt.is_some_and(|v| o.verb == v))
        })
    });
    names_domain || dispatch::cli::alias_target(first).is_some()
}

async fn names_registered_op(rest_args: &[String], env: &OrcaEnv) -> bool {
    if names_static_op(rest_args) {
        return true;
    }
    let Some(first) = rest_args.first() else {
        return false;
    };
    !first.starts_with('-')
        && !BUILTIN_COMMANDS.contains(&first.as_str())
        && dispatch::cli::is_dynamic_domain(first, &dispatch::cli::DaemonEndpoint::from_env(env))
            .await
}

async fn route_registered_op(env: &OrcaEnv, dev_mode: DevMode) -> Option<Result<()>> {
    let argv: Vec<String> = std::env::args().collect();
    let rest_args = argv.get(1..).filter(|rest| !rest.is_empty())?;
    if !names_registered_op(rest_args, env).await {
        return None;
    }
    Some(run_registered_op(rest_args.to_vec(), env.clone(), dev_mode).await)
}

async fn run_registered_op(rest: Vec<String>, env: OrcaEnv, dev_mode: DevMode) -> Result<()> {
    let config = db::startup::load_config(env)?.with_dev_mode(dev_mode);
    system::host_identity::init(&config.app_dir)?;
    stamp_system_id_and_reconcile_config(&config);
    dispatch_op(rest, std::sync::Arc::new(config)).await
}

fn serves_dev(argv: &[String]) -> bool {
    argv.get(1).is_some_and(|command| command == "serve") && argv.iter().any(|a| a == "--dev")
}

#[tokio::main]
async fn run() -> Result<()> {
    utils::build_info::set_version(env!("ORCA_VERSION"));
    db::allow_live_db();
    let env = load_env()?;
    let argv: Vec<String> = std::env::args().collect();
    let dev_mode = if serves_dev(&argv) || env.dev {
        DevMode::On
    } else {
        DevMode::Off
    };
    dispatch::install_dev_mode(dev_mode);
    utils::privileged::ensure_shippable()?;
    let tee = log_tee_path();
    plugin_toolkit::logging::init(&plugin_toolkit::logging::LogInit {
        filter: env.log.as_deref(),
        default_filter: "warn,orca=info,tower_http=warn,axum=warn,mdns_sd=warn,mdns=warn",
        tee_path: tee.as_deref(),
        tee_max_bytes: None,
        tee_keep: None,
    })?;

    orca::daemon_client::HttpDaemonClient::install();
    dispatch::init()?;
    system::init()?;

    if let Some(result) = route_registered_op(&env, dev_mode).await {
        return result;
    }

    let cli = Cli::parse();

    // Dispatch hook commands before load_config() — hooks run in a subprocess context
    // where Keychain access (called inside Config::load) can hang and trigger a SIGKILL timeout.
    // Hook implementations are lightweight (regex, stdin, filesystem) and don't need Config.
    if let Some(Command::Hook { action }) = cli.command {
        return hook_cmd::cmd_hook(action, &env);
    }

    let config =
        db::startup::install_shared_config(db::startup::load_config(env)?.with_dev_mode(dev_mode));
    // Capture hostname + load/generate machine_id once at startup so all
    // downstream code (mDNS, mesh scheduler, cert rotation) sees a stable
    // identity regardless of OS hostname churn.
    system::host_identity::init(&config.app_dir)?;
    // Run TOML → DB migrations and auto-registration of detected runtimes.
    db::startup::init(&config);
    stamp_system_id_and_reconcile_config(&config);
    // Ensure a default profile exists for the implicit local user. v1 is
    // single-user; this becomes per-real-user once auth lands. Failures are
    // logged but non-fatal so commands that don't need a profile (e.g. setup
    // flows) still work.
    if let Err(e) = bootstrap_default_profile(&config) {
        tracing::warn!("profile bootstrap failed: {e}");
    }

    match cli.command {
        Some(Command::Logs { path, tail_bytes }) => system_ops::logs_tui::run(
            path.unwrap_or_else(|| config.app_dir.join("logs").join("daemon.jsonl")),
            tail_bytes,
        ),
        Some(Command::McpServe) => {
            serve::install_panic_hook();
            mcp::serve(&config).await
        }
        // Unset `--port` resolves per-instance (env > persisted DB port > const).
        Some(Command::Serve { dev, port }) => {
            let port = port.unwrap_or_else(db::ports::http_port);
            serve::run(dev, port, std::sync::Arc::clone(&config)).await?;
            exit_for_requested_restart()
        }
        Some(Command::Daemon { port }) => {
            let port = port.unwrap_or_else(db::ports::http_port);
            serve::run_daemon(port, std::sync::Arc::clone(&config)).await?;
            exit_for_requested_restart()
        }
        Some(Command::Dev { action, port }) => cmd_dev_action(action, port, &config).await,
        Some(Command::Hook { action }) => hook_cmd::cmd_hook(action, &config.env),
        Some(Command::Admin { action }) => cmd_admin(action, &config).await,
        Some(Command::Op(argv)) => dispatch_op(argv, config).await,
        Some(Command::DevServe { binary, port }) => {
            dev_serve_cmd::cmd_dev_serve(binary.as_deref(), port).await
        }
        Some(Command::Mesh { action }) => cmd_mesh(action, &config.env).await,
        Some(Command::Openapi {
            action: OpenapiAction::Emit { plugin_manifests },
        }) => cmd_openapi_emit(&plugin_manifests),
        None => anyhow::bail!("no command given; run `orca --help`"),
    }
}

async fn cmd_mesh(action: MeshAction, env: &OrcaEnv) -> Result<()> {
    match action {
        MeshAction::Init => cmd_mesh_init(),
        MeshAction::Discover => mesh::cli::cmd_mesh_discover(),
        MeshAction::Pending => mesh::cli::cmd_mesh_pending(),
        MeshAction::Accept { code } => mesh::cli::cmd_mesh_accept(&code).await,
        MeshAction::Connect { addr, token } => {
            let token = mesh::cli::resolve_join_token(token.as_deref(), env)?;
            mesh::cli::cmd_mesh_connect(&addr, &token).await
        }
        MeshAction::Join { addr, token } => {
            let token = mesh::cli::resolve_join_token(token.as_deref(), env)?;
            mesh::cli::cmd_mesh_join(&addr, &token).await
        }
        MeshAction::Token => {
            let out = mesh::exec::issue_join_token()?;
            say(&out.token)?;
            say_err(format_args!(
                "  single-use; expires at {} — on the joiner run `orca mesh join <this-host> --token -` and paste it",
                out.expires_at
            ))
        }
        MeshAction::Offer { addr } => mesh::cli::cmd_mesh_offer(&addr).await,
        MeshAction::Pair { addr } => mesh::cli::cmd_mesh_pair(&addr).await,
        MeshAction::List => mesh::cli::cmd_mesh_list(),
        MeshAction::CertStatus => mesh::cli::cmd_mesh_cert_status(),
        MeshAction::CaRotate { overlap_days } => mesh::cli::cmd_mesh_ca_rotate(overlap_days).await,
        MeshAction::Leave {
            wipe_secrets,
            wipe_all,
        } => {
            let wipe = if wipe_all {
                mesh::cli::LeaveWipe::All
            } else if wipe_secrets {
                mesh::cli::LeaveWipe::Secrets
            } else {
                mesh::cli::LeaveWipe::Membership
            };
            mesh::cli::cmd_mesh_leave(wipe).await
        }
    }
}

fn cmd_mesh_init() -> Result<()> {
    let pki = mesh::pki_dir();
    let host = system::host_identity::machine_id().to_owned();
    utils::pki::init_mesh_ca(&pki, &host)?;
    utils::pki::load_or_init_bootstrap_cert(&pki)?;
    let conn = db::open_default()?;
    db::mesh::set_secure(&conn, true)?;
    let mesh_id = utils::id::new();
    db::mesh::set_mesh_id(&conn, &mesh_id)?;
    say(format_args!(
        "✓ mesh CA initialized at {}",
        pki.join("mesh").display()
    ))?;
    say(format_args!("  mesh id: {mesh_id}"))?;
    say(format_args!(
        "  founder peer id: {host}  (machine_id; display: {})",
        system::host_identity::hostname()
    ))?;
    say("  tier: secure (may hold other members' secrets)")?;
    say(
        "  next: start the daemon, then admit a host with `orca mesh token` here + \
         `orca mesh join <this-host> --token <token>` on the joiner, or \
         `orca mesh offer <addr>` here + `orca mesh accept <code>` there.",
    )
}

fn cmd_openapi_emit(plugin_manifests: &[std::path::PathBuf]) -> Result<()> {
    let mut spec = orca_spec_json();
    inject_plugin_manifests(&mut spec, plugin_manifests)?;
    if let Some(info) = spec.get_mut("info").and_then(|info| info.as_object_mut()) {
        info.insert(
            "version".to_owned(),
            utils::build_info::base_version().into(),
        );
    }
    say(serde_json::to_string_pretty(&spec)?)
}

#[expect(
    clippy::disallowed_types,
    reason = "plugin manifests are spliced into the dynamic OpenAPI document"
)]
fn inject_plugin_manifests(
    spec: &mut serde_json::Value,
    paths: &[std::path::PathBuf],
) -> Result<()> {
    let mut tools: Vec<serde_json::Value> = Vec::new();
    for path in paths {
        for tool in read_plugin_manifest(path)? {
            tools.push(serde_json::to_value(tool)?);
        }
    }
    let conflicts = dispatch::openapi::inject_plugin_tool_paths(spec, &tools);
    if !conflicts.is_empty() {
        anyhow::bail!("plugin manifests conflict: {}", conflicts.join("; "));
    }
    dispatch::openapi::replace_boolean_schemas(spec);
    Ok(())
}

fn read_plugin_manifest(path: &std::path::Path) -> Result<Vec<plugin_toolkit::abi::ToolDef>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let tools: Vec<plugin_toolkit::abi::ToolDef> = serde_json::from_str(&text)
        .with_context(|| format!("parse plugin manifest {}", path.display()))?;
    if tools.is_empty() {
        anyhow::bail!("plugin manifest {} declares no tools", path.display());
    }
    for tool in &tools {
        validate_manifest_tool(tool)
            .with_context(|| format!("plugin manifest {}", path.display()))?;
    }
    Ok(tools)
}

fn validate_manifest_tool(tool: &plugin_toolkit::abi::ToolDef) -> Result<()> {
    let name = &tool.name;
    let valid_segment = |seg: &str| {
        !seg.is_empty()
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    if !name.split('.').all(valid_segment) {
        anyhow::bail!(
            "invalid tool name {name:?}: expected dot-separated segments of [A-Za-z0-9_-]"
        );
    }
    for (side, schema) in [
        ("input", &tool.input_schema),
        ("output", &tool.output_schema),
    ] {
        if schema.as_object().is_none() {
            anyhow::bail!("tool {name}: {side}_schema must be a JSON object");
        }
    }
    Ok(())
}

/// Publish this host's system id where the `db` crate can read it, then put any
/// config rows recorded under an older identity back under it.
///
/// `db` sits below `system`, so ownership checks there read the id from a setting
/// rather than calling `host_identity`. Idempotent: a host whose rows already
/// carry its id changes none.
fn stamp_system_id_and_reconcile_config(config: &Config) {
    let Ok(conn) = db::open(&config.db_path) else {
        return;
    };
    let id = system::host_identity::machine_id();
    if let Err(e) = db::settings::set(&conn, db::config_store::LOCAL_SYSTEM_ID_SETTING, id) {
        tracing::warn!(error = %e, "could not stamp this host's system id");
        return;
    }
    match db::config_store::reconcile_ownership(&conn, id) {
        Ok(0) => {}
        Ok(n) => tracing::info!(changed = n, system = %id, "reconciled config-row ownership"),
        Err(e) => tracing::warn!(error = %e, "could not reconcile config-row ownership"),
    }
}

/// Ensure the implicit local user has a `default` profile on first run.
/// Idempotent on subsequent invocations.
fn bootstrap_default_profile(config: &Config) -> Result<()> {
    let conn = db::open(&config.db_path)?;
    let mgr = namespace::NamespaceManager::from_config(config);
    let p = mgr.ensure_default_for(&conn, contract::config::LOCAL_USER)?;
    tracing::trace!(profile_id = %p.id, "active profile resolved");
    Ok(())
}

fn unknown_command(name: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "unknown command '{name}'. Plugin verbs run as `orca <domain> <verb>` once the plugin is loaded on the daemon; `orca plugin list` shows loaded plugins and `orca --help` lists commands."
    )
}

async fn cmd_dev_action(
    action: Option<DevAction>,
    port: Option<u16>,
    config: &Config,
) -> Result<()> {
    match action {
        None => {
            let port = port.unwrap_or_else(db::ports::http_port);
            cmd_dev(port, config).await
        }
        Some(DevAction::Enable { path }) => cmd_dev_enable(&config.env, path.as_deref()),
        Some(DevAction::Disable { purge }) => cmd_dev_disable(&config.env, purge),
        Some(DevAction::Status) => cmd_dev_status(&config.env),
        Some(DevAction::Exec { cmd }) => cmd_dev_exec(&config.env, &cmd),
        Some(DevAction::Sync) => cmd_dev_sync(&config.env),
        Some(DevAction::SubscribeTui { url, token }) => {
            let url = url.unwrap_or_else(|| {
                format!(
                    "ws://127.0.0.1:{}/api/subscribe/fleet-update",
                    db::ports::http_port()
                )
            });
            dev::subscribe_tui::run(url, token)
        }
    }
}

fn cmd_dev_enable(env: &OrcaEnv, path: Option<&std::path::Path>) -> Result<()> {
    let r = dev_mode::cmd_dev_overlay_enable(env, path)?;
    let supervisor = if r.used_cargo_watch {
        "cargo watch (hot reload)"
    } else {
        "cargo run (cargo-watch not found — no hot reload)"
    };
    let fresh = if r.bootstrapped {
        " (fresh PKI/vault)"
    } else {
        ""
    };
    say("[orca] dev overlay up — prod daemon untouched")?;
    say(format_args!("  checkout : {}", r.checkout))?;
    say(format_args!("  dev home : {}{fresh}", r.dev_home))?;
    say(format_args!("  port     : {} (dev)", r.http_port))?;
    say(format_args!("  pid      : {}", r.pid))?;
    say(format_args!("  builder  : {supervisor}"))?;
    say(format_args!(
        "  drive it : orca dev exec -- <cmd>   (or export ORCA_HOME={} ORCA_HTTP_PORT={})",
        r.dev_home, r.http_port
    ))
}

fn cmd_dev_disable(env: &OrcaEnv, purge: bool) -> Result<()> {
    let r = dev_mode::cmd_dev_overlay_disable(env, purge)?;
    let Some(home) = r.dev_home else {
        return say("[orca] no dev overlay running");
    };
    say(format_args!(
        "[orca] dev overlay stopped{}",
        if r.stopped { "" } else { " (was not running)" }
    ))?;
    if r.purged {
        say(format_args!("  purged dev home: {home}"))
    } else {
        say(format_args!(
            "  dev home preserved: {home} (use --purge to remove)"
        ))
    }
}

fn cmd_dev_status(env: &OrcaEnv) -> Result<()> {
    let s = dev_mode::cmd_dev_overlay_status(env)?;
    if !s.running && s.pid.is_none() {
        return say("[orca] dev overlay: not running");
    }
    say(format_args!(
        "[orca] dev overlay: {}",
        if s.running {
            "running"
        } else {
            "stopped (stale overlay)"
        }
    ))?;
    if let Some(c) = s.checkout {
        let rev = s.git_rev.unwrap_or_else(|| "?".into());
        let dirty = match s.dirty {
            Some(true) => " (dirty)",
            Some(false) | None => "",
        };
        say(format_args!("  checkout : {c} @ {rev}{dirty}"))?;
    }
    if let Some(h) = s.dev_home {
        say(format_args!("  dev home : {h}"))?;
    }
    if let Some(p) = s.http_port {
        say(format_args!("  port     : {p}"))?;
    }
    if let Some(pid) = s.pid {
        say(format_args!("  pid      : {pid}"))?;
    }
    Ok(())
}

fn cmd_dev_exec(env: &OrcaEnv, cmd: &[String]) -> Result<()> {
    let Some((program, args)) = cmd.split_first() else {
        anyhow::bail!("usage: orca dev exec -- <cmd> [args...]");
    };
    let vars = dev_mode::dev_overlay_exec_env(env)?;
    let mut c = utils::command::new(program);
    c.args(args);
    for (k, v) in vars {
        c.env(k, v);
    }
    let status = c.status().context("spawn dev exec command")?;
    Err(ExitWith(status.code().unwrap_or(1)).into())
}

fn cmd_dev_sync(env: &OrcaEnv) -> Result<()> {
    let r = dev_mode::cmd_dev_sync(env)?;
    if r.already_up_to_date {
        say("[orca] dev repo already up to date")
    } else {
        say(format_args!(
            "[orca] dev repo synced ({} commit(s))\n{}",
            r.commits_pulled, r.detail
        ))
    }
}

/// Park the stable daemon (if running), start dev server, reclaim on exit.
async fn cmd_dev(port: u16, config: &Config) -> Result<()> {
    use utils::state::DaemonMode;

    // The Vite dev server is no longer spawned here — the frontend lives in the
    // out-of-process `peacock` plugin, which owns its own `npm run dev`. `orca
    // dev` starts the daemon in dev mode (route-driven dev proxy forwards `/` to
    // whichever web provider declared a `dev_upstream`); run peacock's dev
    // server alongside from the peacock repo.

    // Park daemon if it's running
    let (daemon_pid, daemon_binary) = match utils::state::read()? {
        Some(s) if s.mode == DaemonMode::Daemon => {
            // Capture binary now — state file may be gone by the time we need it
            let binary = s.binary.clone();
            let pid = s.daemon_pid;
            utils::command::new("kill")
                .args(["-USR1", &pid.to_string()])
                .status()?;
            if let Err(e) = utils::state::wait_for_mode(DaemonMode::Parked, 5).await {
                // Parking timed out — reclaim immediately so daemon isn't stuck parked
                drop(
                    utils::command::new("kill")
                        .args(["-USR2", &pid.to_string()])
                        .status(),
                );
                return Err(e.context("daemon did not park in time; reclaim sent"));
            }
            say(format_args!(
                "[orca] daemon parked — dev server taking port {port}"
            ))?;
            (Some(pid), Some(binary))
        }
        _ => (None, None),
    };

    // Mark ourselves as the active dev process
    if let Some(mut s) = utils::state::read()? {
        s.mode = DaemonMode::Dev;
        s.active_pid = std::process::id();
        drop(utils::state::write(&s));
    }

    // Run dev server (Ctrl-C will exit)
    let result = serve::run(true, port, std::sync::Arc::new(config.clone())).await;

    // Reclaim: read current state (daemon may have been restarted by launchd with a new PID)
    if daemon_pid.is_some() {
        let current_pid = utils::state::read()
            .ok()
            .flatten()
            .map(|s| s.daemon_pid)
            .or(daemon_pid);

        let reclaimed = current_pid
            .and_then(|pid| {
                utils::command::new("kill")
                    .args(["-USR2", &pid.to_string()])
                    .status()
                    .ok()
                    .filter(std::process::ExitStatus::success)
                    .map(|_| pid)
            })
            .is_some();

        if reclaimed {
            say(format_args!("[orca] daemon reclaimed port {port}"))?;
        } else {
            // Daemon is not alive and was not restarted by launchd — spawn fresh
            let binary = utils::state::read()
                .ok()
                .flatten()
                .map(|s| s.binary)
                .or(daemon_binary);
            if let Some(bin) = binary {
                say(format_args!("[orca] daemon gone — respawning {bin}"))?;
                drop(
                    utils::command::new(&bin)
                        .args(["daemon", "--port", &port.to_string()])
                        .spawn(),
                );
            }
        }
    }

    result
}

/// Every `orca <domain>` command: the static op tree, the managed-unit kinds,
/// the fixed diagnostics/ups/tunnel/vpn surfaces and the loaded-plugin verbs.
/// Static commands win a name collision. Also returns the unit routes and the
/// plugin domains the dispatchers claim.
fn command_tree(
    unit_ops: Vec<dispatch::unit_surface::UnitOp>,
    plugin_ops: Vec<dispatch::cli::PluginVerbOp>,
) -> (clap::Command, Vec<String>, Vec<String>) {
    use dispatch::cli as op_cli;

    let root = op_cli::build_root(clap::Command::new("orca"));
    let (mut root, unit_routes) = dispatch::unit_surface::register_unit_commands(root, unit_ops);
    for cmd in [
        dispatch::diagnostics_surface::diagnostics_cli_command(),
        dispatch::ups_surface::ups_cli_command(),
        dispatch::tunnel_surface::tunnel_cli_command(),
        dispatch::vpn_surface::vpn_cli_command(),
    ] {
        if root.find_subcommand(cmd.get_name()).is_none() {
            root = root.subcommand(cmd);
        }
    }
    let mut plugin_domains = Vec::new();
    for cmd in op_cli::plugin_verb_cli_commands_from(plugin_ops) {
        if root.find_subcommand(cmd.get_name()).is_none() {
            plugin_domains.push(cmd.get_name().to_owned());
            root = root.subcommand(cmd);
        }
    }
    (root, unit_routes, plugin_domains)
}

/// Parse `orca <domain> …` against `tree`. A first word that names no domain
/// is an unknown command; anything else is clap's to judge, so a bad verb
/// lists the domain's real verbs.
fn parse_op(
    tree: clap::Command,
    argv: &[String],
) -> Result<std::result::Result<clap::ArgMatches, clap::Error>> {
    let Some(first) = argv.first() else {
        return Err(unknown_command(""));
    };
    if tree.find_subcommand(first).is_none() {
        return Err(unknown_command(first));
    }
    let full = std::iter::once("orca".to_owned()).chain(argv.iter().cloned());
    Ok(tree.try_get_matches_from(full))
}

/// Dispatch `orca <domain> <verb> [args]` through the live command tree.
async fn dispatch_op(argv: Vec<String>, config: std::sync::Arc<Config>) -> Result<()> {
    use dispatch::cli as op_cli;
    use std::sync::Arc;

    let daemon = op_cli::DaemonEndpoint::from_env(&config.env);
    let plugin_ops = op_cli::fetch_plugin_verb_ops(&daemon).await;
    let plugin_input_schemas: std::collections::HashMap<_, _> = plugin_ops
        .iter()
        .map(|op| {
            (
                format!("{}.{}", op.domain, op.verb),
                op.input_schema.clone(),
            )
        })
        .collect();
    let unit_ops = op_cli::fetch_unit_ops(&daemon).await;
    let unit_input_schemas: std::collections::HashMap<_, _> = unit_ops
        .iter()
        .map(|op| (op.name.clone(), op.input_schema.clone()))
        .collect();
    let (tree, unit_routes, plugin_domains) = command_tree(unit_ops, plugin_ops);
    let matches = parse_op(tree, &argv)?.unwrap_or_else(|e| e.exit());

    // Reuse the MCP path's ToolCtx builder so every service trait (Docker,
    // Plugins, McpRegistry, etc.) is registered exactly once. Dispatch goes
    // through `OrcaTool::run` directly, not the inventory walk.
    contract::swr::set_first_fill_budget(contract::fanout::SYSTEM_DEADLINE);
    let mut ctx = mcp::build_local_tool_ctx(config);
    ctx.set_owner_cli(true);
    let ctx = Arc::new(ctx);

    // The managed-unit kinds route through the daemon's REST path, not the CliOp
    // inventory, so try them first (only claims `<kind>.<op>` names in `unit_routes`).
    if let Some(r) = op_cli::dispatch_unit(
        &matches,
        Arc::clone(&ctx),
        &unit_routes,
        &unit_input_schemas,
    )
    .await
    {
        return r;
    }
    if let Some(r) = op_cli::dispatch_diagnostics(&matches, Arc::clone(&ctx)).await {
        return r;
    }
    if let Some(r) = op_cli::dispatch_ups(&matches, Arc::clone(&ctx)).await {
        return r;
    }
    if let Some(r) = op_cli::dispatch_tunnel(&matches, Arc::clone(&ctx)).await {
        return r;
    }
    // Live plugin verbs (`orca <domain> <verb>`) route through the daemon's REST
    // path, like unit ops; only claims top-level names in `plugin_domains`.
    if let Some(r) = op_cli::dispatch_plugin_verb(
        &matches,
        Arc::clone(&ctx),
        &plugin_domains,
        &plugin_input_schemas,
    )
    .await
    {
        return r;
    }

    op_cli::try_dispatch(&matches, ctx)
        .await
        .unwrap_or_else(|| Err(unknown_command(argv.first().map_or("", String::as_str))))
}

const ROOT_DEADLINE_EXIT: i32 = 124;

async fn cmd_admin(action: AdminAction, config: &Config) -> Result<()> {
    let Some((operation, limit)) = root_deadline(&action) else {
        return run_admin_action(action, config).await;
    };
    let config = config.clone();
    run_with_root_deadline(operation, limit, move || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(run_admin_action(action, &config)))
    })
    .await
}

async fn run_with_root_deadline(
    operation: &'static str,
    limit: std::time::Duration,
    job: impl FnOnce() -> Result<()> + Send + 'static,
) -> Result<()> {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || drop(done_tx.send(job())));
    match tokio::task::spawn_blocking(move || done_rx.recv_timeout(limit)).await? {
        Ok(outcome) => outcome,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            tracing::error!(
                "orca admin {operation}: exceeded its root-side limit of {limit:?}; exiting"
            );
            Err(ExitWith(ROOT_DEADLINE_EXIT).into())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(anyhow::anyhow!(
            "orca admin {operation}: the worker stopped without reporting a result"
        )),
    }
}

async fn run_admin_action(action: AdminAction, config: &Config) -> Result<()> {
    // Every op the daemon reaches through `utils::privileged::run` (never the
    // CLI-only admin commands below), so `run_child` on the other end of the
    // `sudo` pipe can tell a genuine finish from a kill mid-flight (N1).
    let is_privileged_op = matches!(
        action,
        AdminAction::StorageApply
            | AdminAction::LxcExec
            | AdminAction::LxcPush
            | AdminAction::LxcDevPassthrough
            | AdminAction::CronApply
            | AdminAction::UnitMigrate
            | AdminAction::PluginApply
            | AdminAction::PluginTrustSigned
    );
    let result = match action {
        AdminAction::ResetPassword {
            username,
            revoke_sessions,
        } => cmd_admin_reset_password(&username, revoke_sessions),
        AdminAction::StorageApply => cmd_admin_storage_apply().await,
        AdminAction::LxcExec => cmd_admin_lxc_exec().await,
        AdminAction::LxcPush => cmd_admin_lxc_push().await,
        AdminAction::LxcDevPassthrough => cmd_admin_lxc_dev_passthrough().await,
        AdminAction::CronApply => cmd_admin_cron_apply(config.env.sudo_uid).await,
        AdminAction::UnitMigrate => system_lifecycle::daemon::admin_unit_migrate(),
        AdminAction::PluginApply => cmd_admin_plugin_apply(config).await,
        AdminAction::PluginTrust { name, unsigned } => {
            cmd_admin_plugin_trust(&name, unsigned, config)
        }
        AdminAction::PluginTrustSigned => cmd_admin_plugin_trust_signed(config),
        AdminAction::ListUsers => cmd_admin_list_users(),
        AdminAction::PruneUser { id, force } => cmd_admin_prune_user(&id, force),
        AdminAction::SetRole { id, role } => cmd_admin_set_role(&id, &role),
    };
    if is_privileged_op {
        let _marked = utils::privileged::mark_done();
    }
    result
}

const fn root_deadline(action: &AdminAction) -> Option<(&'static str, std::time::Duration)> {
    use utils::privileged as p;
    match action {
        AdminAction::StorageApply => Some(("storage-apply", p::ROOT_STORAGE_APPLY_TIMEOUT)),
        AdminAction::LxcPush => Some(("lxc-push", p::ROOT_LXC_PUSH_TIMEOUT)),
        AdminAction::LxcDevPassthrough => {
            Some(("lxc-dev-passthrough", p::ROOT_LXC_DEV_PASSTHROUGH_TIMEOUT))
        }
        AdminAction::PluginTrustSigned => {
            Some(("plugin-trust-signed", p::ROOT_PLUGIN_TRUST_TIMEOUT))
        }
        AdminAction::UnitMigrate => Some(("unit-migrate", p::ROOT_UNIT_MIGRATE_TIMEOUT)),
        AdminAction::ResetPassword { .. }
        | AdminAction::LxcExec
        | AdminAction::CronApply
        | AdminAction::PluginApply
        | AdminAction::PluginTrust { .. }
        | AdminAction::ListUsers
        | AdminAction::PruneUser { .. }
        | AdminAction::SetRole { .. } => None,
    }
}

fn cmd_admin_list_users() -> Result<()> {
    let conn = db::open_default().context("open orca.db")?;
    let users = identities::users::list_full(&conn).context("list users")?;
    for (id, username, role, updated_at) in &users {
        say(format_args!("{id}\t{username}\t{role}\t{updated_at}"))?;
    }
    say(format_args!("{} user(s)", users.len()))?;
    Ok(())
}

fn cmd_admin_prune_user(id: &str, force: bool) -> Result<()> {
    let conn = db::open_default().context("open orca.db")?;
    let target = identities::users::find_by_id(&conn, id)
        .context("lookup user")?
        .ok_or_else(|| anyhow::anyhow!("no such user id: {id}"))?;

    if (target.role == "admin" || target.role == "super-admin")
        && identities::users::count_admins(&conn).context("count admins")? <= 1
        && !force
    {
        anyhow::bail!(
            "refusing to delete the last admin user without --force (a divergent \
             replicated admin will backfill from the mesh once the collision clears)"
        );
    }
    if target.role == "super-admin"
        && identities::users::count_super_admins(&conn).context("count super-admins")? <= 1
        && !force
    {
        anyhow::bail!("refusing to delete the last super-admin on this system without --force");
    }

    let deleted = identities::users::delete_by_id(&conn, id).context("delete user")?;
    anyhow::ensure!(deleted, "user row vanished mid-operation");

    say(format_args!(
        "pruned user {id} (username={}, role={})",
        target.username, target.role
    ))?;
    Ok(())
}

fn cmd_admin_set_role(id: &str, role: &str) -> Result<()> {
    let conn = db::open_default().context("open orca.db")?;
    let target = identities::users::find_by_id(&conn, id)
        .context("lookup user")?
        .ok_or_else(|| anyhow::anyhow!("no such user id: {id}"))?;
    let now = utils::time::now_rfc3339();
    let updated = identities::users::set_role(&conn, id, role, &now).context("set role")?;
    anyhow::ensure!(updated, "user row vanished mid-operation");
    say(format_args!(
        "set role for {id} (username={}): {} -> {role}",
        target.username, target.role
    ))?;
    Ok(())
}

/// Read a `PrivilegedOp` (JSON) from stdin, execute it as root, and print the
/// `PrivilegedResult` (JSON) to stdout. The daemon (as the `orca` user) invokes
/// this via `sudo -n orca admin storage-apply`; the sudoers grant is scoped to
/// exactly this command. All decision-making happened daemon-side — this just
/// validates paths and executes.
async fn cmd_admin_storage_apply() -> Result<()> {
    use std::io::Read;
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("read PrivilegedOp from stdin")?;
    let op: system_storage::autofs::PrivilegedOp =
        serde_json::from_str(&buf).context("parse PrivilegedOp JSON")?;
    let result = system_storage::autofs::execute_privileged(op).await;
    say(format_args!(
        "{}",
        serde_json::to_string(&result).context("serialize PrivilegedResult")?
    ))?;
    Ok(())
}

/// Read an `LxcExecOp` (JSON) from stdin, run it as root via `pct exec`, and
/// print the `LxcExecResult` (JSON) to stdout. The daemon (as the `orca` user)
/// invokes this via `sudo -n orca admin lxc-exec`; the sudoers grant is scoped
/// to exactly this command and only installed on Proxmox hosts. Command
/// allowlisting happens in the executor — this just marshals stdin/stdout.
async fn cmd_admin_lxc_exec() -> Result<()> {
    use std::io::Read;
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("read LxcExecOp from stdin")?;
    let op: system_lifecycle::lxc_exec::LxcExecOp =
        serde_json::from_str(&buf).context("parse LxcExecOp JSON")?;
    let result = system_lifecycle::lxc_exec::execute_privileged_lxc(op).await;
    say(format_args!(
        "{}",
        serde_json::to_string(&result).context("serialize LxcExecResult")?
    ))?;
    Ok(())
}

/// Read an `LxcPushOp` (JSON) from stdin, push the file into the container as
/// root via `pct push`, and print the `LxcPushResult` (JSON) to stdout. The
/// daemon (as the `orca` user) invokes this via `sudo -n orca admin lxc-push`;
/// the sudoers grant is scoped to exactly this command and only installed on
/// Proxmox hosts. The host staging path is chosen root-side — this just marshals
/// stdin/stdout.
async fn cmd_admin_lxc_push() -> Result<()> {
    use std::io::Read;
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("read LxcPushOp from stdin")?;
    let op: system_lifecycle::lxc_exec::LxcPushOp =
        serde_json::from_str(&buf).context("parse LxcPushOp JSON")?;
    let result = system_lifecycle::lxc_exec::execute_privileged_lxc_push(op).await;
    say(format_args!(
        "{}",
        serde_json::to_string(&result).context("serialize LxcPushResult")?
    ))?;
    Ok(())
}

/// Read an `LxcDevPassthroughOp` (JSON) from stdin, bind the device into the
/// container as root via `pct set`, and print the `LxcDevPassthroughResult`
/// (JSON) to stdout. The daemon (as the `orca` user) invokes this via
/// `sudo -n orca admin lxc-dev-passthrough`; the sudoers grant is scoped to
/// exactly this command and only installed on Proxmox hosts. Device
/// allowlisting happens in the executor — this just marshals stdin/stdout.
async fn cmd_admin_lxc_dev_passthrough() -> Result<()> {
    use std::io::Read;
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("read LxcDevPassthroughOp from stdin")?;
    let op: system_lifecycle::lxc_dev::LxcDevPassthroughOp =
        serde_json::from_str(&buf).context("parse LxcDevPassthroughOp JSON")?;
    let result = system_lifecycle::lxc_dev::execute_privileged_dev_passthrough(op).await;
    say(format_args!(
        "{}",
        serde_json::to_string(&result).context("serialize LxcDevPassthroughResult")?
    ))?;
    Ok(())
}

/// Read a `CronOp` (JSON) from stdin, run it as root via `crontab`, and print
/// the `CronOpResult` (JSON) to stdout. The daemon invokes this via
/// `sudo -n orca admin cron-apply`; target authorization (allow-list, never
/// uid 0) happens in the executor. Every invocation is audited (caller uid, op,
/// target user, outcome); crontab text never is.
async fn cmd_admin_cron_apply(sudo_uid: Option<u32>) -> Result<()> {
    use std::io::Read;
    use system_lifecycle::cron::{CRON_OP_MAX_BYTES, CronOp, CronOpResult};
    let caller_uid = sudo_uid.map_or_else(|| "direct".to_owned(), |uid| uid.to_string());
    let mut buf = String::new();
    std::io::stdin()
        .take(u64::try_from(CRON_OP_MAX_BYTES)?)
        .read_to_string(&mut buf)
        .context("read CronOp from stdin")?;
    let (op_name, user, result) = if buf.len() >= CRON_OP_MAX_BYTES {
        (
            "?".to_owned(),
            "?".to_owned(),
            CronOpResult::refused(format!("request exceeds {CRON_OP_MAX_BYTES} bytes")),
        )
    } else {
        match serde_json::from_str::<CronOp>(&buf) {
            Ok(op) => {
                let (name, user) = (op.name().to_owned(), op.user().to_owned());
                (
                    name,
                    user,
                    system_lifecycle::cron::execute_privileged_cron(op).await,
                )
            }
            Err(e) => (
                "?".to_owned(),
                "?".to_owned(),
                CronOpResult::refused(format!("parse CronOp JSON: {e}")),
            ),
        }
    };
    if result.success {
        tracing::info!(op = %op_name, user = %user, caller_uid = %caller_uid, "cron-apply ran");
    } else {
        tracing::warn!(
            op = %op_name,
            user = %user,
            caller_uid = %caller_uid,
            error = %result.error,
            "cron-apply refused"
        );
    }
    say(format_args!(
        "{}",
        serde_json::to_string(&result).context("serialize CronOpResult")?
    ))?;
    Ok(())
}

/// `orca admin plugin-apply`: see [`system::plugin_apply`]. A refusal prints a
/// `{ok:false, error}` line and exits 1, the same shape a plugin's own refusal
/// takes. Every invocation is audited (plugin, op, caller uid, outcome); the
/// payload never is.
async fn cmd_admin_plugin_apply(config: &Config) -> Result<()> {
    use std::io::Read;
    use system_plugins::plugin_apply::{self, SeamReply};
    let caller_uid = config
        .env
        .sudo_uid
        .map_or_else(|| "direct".to_owned(), |uid| uid.to_string());
    let mut buf = String::new();
    let run = async {
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("read plugin-apply request from stdin")?;
        let req = plugin_apply::parse_request(&buf)?;
        let home = plugin_apply::invoking_orca_home(config.env.sudo_uid, &config.app_dir)
            .context("cannot resolve the invoking user's orca home")?;
        let store = plugin_apply::TrustStore::system();
        let out = plugin_apply::apply(
            &home,
            &store,
            &req,
            plugin_apply::invoking_uid(config.env.sudo_uid),
            plugin_apply::PLUGIN_APPLY_TIMEOUT,
        )
        .await;
        Ok::<_, anyhow::Error>((req, out?))
    };
    match run.await {
        Ok((req, out)) => {
            tracing::info!(
                plugin = %req.plugin,
                op = %req.op,
                caller_uid = %caller_uid,
                exit_code = out.exit_code,
                "plugin-apply ran"
            );
            std::io::stdout().write_all(&out.stdout)?;
            std::io::stderr().write_all(&out.stderr)?;
            Err(ExitWith(out.exit_code).into())
        }
        Err(e) => {
            // The raw request may carry the payload, so only its validated
            // identity fields are logged, and only when they parse.
            let (plugin, op) = plugin_apply::parse_request(&buf)
                .map_or_else(|_| ("?".into(), "?".into()), |r| (r.plugin, r.op));
            tracing::warn!(
                plugin = %plugin,
                op = %op,
                caller_uid = %caller_uid,
                error = %format!("{e:#}"),
                "plugin-apply refused"
            );
            say(serde_json::to_string(&SeamReply::refused(&e))?)?;
            Err(ExitWith(1).into())
        }
    }
}

fn cmd_admin_plugin_trust_signed(config: &Config) -> Result<()> {
    use std::io::Read;
    let mut name = String::new();
    std::io::stdin()
        .take(128)
        .read_to_string(&mut name)
        .context("read plugin name from stdin")?;
    let name = name.trim();
    system_plugins::plugin_apply::validate_plugin_name(name)?;
    cmd_admin_plugin_trust(name, false, config)
}

fn cmd_admin_plugin_trust(name: &str, unsigned: bool, config: &Config) -> Result<()> {
    use system_plugins::plugin_apply::{self, Signing};
    anyhow::ensure!(
        plugin_apply::is_root(),
        "plugin-trust must run as root (sudo orca admin plugin-trust {name})"
    );
    let home = plugin_apply::invoking_orca_home(config.env.sudo_uid, &config.app_dir)
        .context("cannot resolve the invoking user's orca home")?;
    let signing = if unsigned {
        tracing::warn!(plugin = %name, "plugin-trust --unsigned: recording without a signature check");
        Signing::Unsigned
    } else {
        Signing::Required(system_plugins::plugin_sig::trusted_keys())
    };
    let trusted = plugin_apply::trust(
        &home,
        &plugin_apply::TrustStore::system(),
        name,
        plugin_apply::invoking_uid(config.env.sudo_uid),
        signing,
    )?;
    let caller_uid = config
        .env
        .sudo_uid
        .map_or_else(|| "direct".to_owned(), |uid| uid.to_string());
    let version = trusted.version.as_deref().unwrap_or("unsigned");
    tracing::info!(plugin = %name, sha256 = %trusted.sha256, version = %version, caller_uid = %caller_uid, "plugin-trust recorded");
    say(format_args!(
        "trusted {name} {version} sha256={}",
        trusted.sha256
    ))?;
    Ok(())
}

fn cmd_admin_reset_password(username: &str, revoke_sessions: bool) -> Result<()> {
    use std::io::{IsTerminal, Read};

    let conn = db::open_default().context("open orca.db")?;
    let row = identities::users::find_auth_by_username(&conn, username)
        .context("lookup user")?
        .ok_or_else(|| anyhow::anyhow!("no such user: {username}"))?;

    // Read new password from stdin. If stdin is a TTY, prompt + hide echo.
    // Otherwise read a line (lets `echo newpw | orca admin reset-password u`
    // work in scripts, with the obvious caveat that argv-history isn't where
    // the secret lives in that flow).
    let mut new_pw = String::new();
    if std::io::stdin().is_terminal() {
        prompt(&format!("New password for {}: ", row.username))?;
        new_pw = rpassword::read_password().context("read password")?;
        prompt("Confirm: ")?;
        let confirm = rpassword::read_password().context("read confirmation")?;
        if new_pw != confirm {
            anyhow::bail!("passwords do not match");
        }
    } else {
        std::io::stdin().read_to_string(&mut new_pw)?;
        new_pw = new_pw.trim_end_matches(['\r', '\n']).to_owned();
    }
    if new_pw.len() < 8 {
        anyhow::bail!("password must be at least 8 characters");
    }

    let hash = auth::password::hash_password(&new_pw).context("hash password")?;
    let now = utils::time::now_rfc3339();
    let updated = identities::users::set_password_hash(&conn, &row.id, &hash, &now)
        .context("write new hash")?;
    anyhow::ensure!(updated, "user row vanished mid-operation");

    let revoked = if revoke_sessions {
        auth::sessions::revoke_all_for_user(&conn, &row.id, &now).context("revoke sessions")?
    } else {
        0
    };

    say(format_args!(
        "password reset for {} (role={}, sessions_revoked={})",
        row.username, row.role, revoked
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_serve_dev_forces_dev_mode() {
        let argv = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert!(serves_dev(&argv(&["orca", "serve", "--dev"])));
        assert!(serves_dev(&argv(&[
            "orca", "serve", "--port", "1", "--dev"
        ])));
        assert!(!serves_dev(&argv(&["orca", "serve"])));
        assert!(!serves_dev(&argv(&["orca", "daemon"])));
        assert!(!serves_dev(&argv(&["orca", "code", "search", "--dev"])));
    }

    #[tokio::test]
    async fn a_root_op_that_finishes_in_time_returns_its_outcome() {
        let out = run_with_root_deadline("t", std::time::Duration::from_mins(1), || Ok(())).await;
        assert!(out.is_ok());
    }

    #[tokio::test]
    async fn a_root_op_past_its_deadline_exits_124() {
        let (_hold, never) = std::sync::mpsc::channel::<()>();
        let err = run_with_root_deadline("t", std::time::Duration::from_millis(20), move || {
            never.recv().map_err(anyhow::Error::from)
        })
        .await
        .expect_err("the deadline must stop the op");
        assert!(matches!(
            err.downcast_ref::<ExitWith>(),
            Some(ExitWith(ROOT_DEADLINE_EXIT))
        ));
    }
    use clap::CommandFactory;
    use contract::config::{Config, DevMode, Model, Ports};
    use std::path::PathBuf;

    #[test]
    fn no_plugin_manifests_leave_the_emitted_spec_byte_identical() {
        let mut spec = orca_spec_json();
        let before = serde_json::to_string_pretty(&spec).unwrap();
        inject_plugin_manifests(&mut spec, &[]).unwrap();
        assert_eq!(serde_json::to_string_pretty(&spec).unwrap(), before);
    }

    #[test]
    fn cli_version_is_the_stamped_orca_version() {
        assert_eq!(
            Cli::command().render_version(),
            format!("orca {}\n", env!("ORCA_VERSION"))
        );
    }

    #[test]
    fn plugin_trust_signed_takes_no_arguments() {
        let parse = |args: &[&str]| Cli::try_parse_from(["orca", "admin"].iter().chain(args));
        assert!(matches!(
            parse(&["plugin-trust-signed"]).unwrap().command,
            Some(Command::Admin {
                action: AdminAction::PluginTrustSigned
            })
        ));
        assert!(parse(&["plugin-trust-signed", "--unsigned"]).is_err());
        assert!(parse(&["plugin-trust-signed", "demo"]).is_err());
    }

    #[test]
    fn removed_agent_commands_are_not_builtins() {
        for name in ["escalate", "audit", "log", "run"] {
            assert!(
                Cli::command().find_subcommand(name).is_none(),
                "`{name}` must not be a command"
            );
            assert!(matches!(
                Cli::try_parse_from(["orca", name]).unwrap().command,
                Some(Command::Op(_))
            ));
        }
    }

    #[test]
    fn unknown_noun_is_a_command_not_a_project() {
        let cli = Cli::try_parse_from(["orca", "unraid", "--help"]).unwrap();
        let Some(Command::Op(argv)) = cli.command else {
            panic!("`unraid` must route as a command");
        };
        assert_eq!(argv, ["unraid", "--help"]);
        let msg = unknown_command(&argv[0]).to_string();
        assert!(msg.starts_with("unknown command 'unraid'"), "got: {msg}");
        assert!(msg.contains("orca <domain> <verb>"), "got: {msg}");
    }

    #[test]
    fn no_arguments_prints_help() {
        let err = Cli::try_parse_from(["orca"]).err().unwrap();
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
    }

    fn plugin_op(domain: &str, verb: &str) -> dispatch::cli::PluginVerbOp {
        dispatch::cli::PluginVerbOp {
            domain: domain.into(),
            verb: verb.into(),
            description: format!("{domain} {verb}"),
            input_schema: serde_json::json!({}),
            execute_gated: false,
        }
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn fixed_surfaces_parse_without_the_daemon() {
        for words in [
            &["diagnostics", "diagnose"][..],
            &["ups", "--help"],
            &["tunnel", "--help"],
            &["vpn", "--help"],
        ] {
            let (tree, _, _) = command_tree(vec![], vec![]);
            let parsed = parse_op(tree, &args(words)).unwrap();
            assert!(
                parsed.is_ok() || parsed.unwrap_err().kind() == clap::error::ErrorKind::DisplayHelp,
                "{words:?} must reach its domain"
            );
        }
    }

    #[test]
    fn a_static_domain_parses_without_the_daemon() {
        let (tree, _, _) = command_tree(vec![], vec![]);
        assert!(parse_op(tree, &args(&["system", "--help"])).is_ok());
    }

    #[test]
    fn a_bad_verb_is_judged_by_its_domain() {
        let (tree, _, _) = command_tree(vec![], vec![]);
        let err = parse_op(tree, &args(&["system", "bogus"]))
            .unwrap()
            .unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::InvalidSubcommand);
    }

    #[test]
    fn an_unknown_first_word_is_an_unknown_command() {
        let (tree, _, _) = command_tree(vec![], vec![]);
        let err = parse_op(tree, &args(&["unraid", "list"])).unwrap_err();
        assert!(
            err.to_string().starts_with("unknown command 'unraid'"),
            "{err}"
        );
    }

    #[test]
    fn plugin_domains_route_through_the_tree() {
        let (tree, _, plugin_domains) = command_tree(vec![], vec![plugin_op("fakeplug", "sync")]);
        assert_eq!(plugin_domains, ["fakeplug"]);
        let matches = parse_op(tree, &args(&["fakeplug", "sync"]))
            .unwrap()
            .unwrap();
        assert_eq!(matches.subcommand_name(), Some("fakeplug"));
    }

    fn test_config(db_path: PathBuf, memory_root: PathBuf) -> Config {
        Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: db_path.parent().unwrap().to_path_buf(),
            memory_root,
            db_path,
            ports: Ports::default(),
            env: OrcaEnv::default(),
            dev_mode: DevMode::Off,
        }
    }

    fn seed_user(conn: &db::Conn, username: &str, role: &str) -> String {
        let id = utils::id::new();
        let now = utils::time::now_rfc3339();
        identities::users::insert(
            conn,
            &identities::users::NewUser {
                id: &id,
                username,
                password_hash: "x-hash",
                role,
                now: &now,
            },
        )
        .unwrap();
        id
    }

    #[test]
    fn prune_user_errors_on_unknown_id() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        db::with_thread_db_path(&db_path, || {
            let err = cmd_admin_prune_user("nope-does-not-exist", false).unwrap_err();
            assert!(err.to_string().contains("no such user id"), "got: {err}");
        });
    }

    #[test]
    fn prune_user_refuses_last_admin_without_force() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        db::with_thread_db_path(&db_path, || {
            let conn = db::open_default().unwrap();
            let admin_id = seed_user(&conn, "solo-admin", "admin");
            drop(conn);

            let err = cmd_admin_prune_user(&admin_id, false).unwrap_err();
            assert!(
                err.to_string()
                    .contains("refusing to delete the last admin"),
                "got: {err}"
            );
            // Still present — the refusal must not have deleted anything.
            let conn = db::open_default().unwrap();
            assert!(
                identities::users::find_by_id(&conn, &admin_id)
                    .unwrap()
                    .is_some()
            );
        });
    }

    #[test]
    fn prune_user_deletes_last_admin_with_force() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        db::with_thread_db_path(&db_path, || {
            let conn = db::open_default().unwrap();
            let admin_id = seed_user(&conn, "forced-admin", "admin");
            drop(conn);

            cmd_admin_prune_user(&admin_id, true).unwrap();
            let conn = db::open_default().unwrap();
            assert!(
                identities::users::find_by_id(&conn, &admin_id)
                    .unwrap()
                    .is_none()
            );
        });
    }

    #[test]
    fn prune_user_deletes_non_admin_without_force() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        db::with_thread_db_path(&db_path, || {
            let conn = db::open_default().unwrap();
            // Keep an admin around so the last-admin guard is irrelevant.
            seed_user(&conn, "keep-admin", "admin");
            let user_id = seed_user(&conn, "regular-user", "member");
            drop(conn);

            cmd_admin_prune_user(&user_id, false).unwrap();
            let conn = db::open_default().unwrap();
            assert!(
                identities::users::find_by_id(&conn, &user_id)
                    .unwrap()
                    .is_none()
            );
            // The admin is untouched.
            assert_eq!(identities::users::count_admins(&conn).unwrap(), 1);
        });
    }

    #[test]
    fn list_users_succeeds_and_counts_rows() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        db::with_thread_db_path(&db_path, || {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "alice", "admin");
            seed_user(&conn, "bob", "member");
            let rows = identities::users::list_full(&conn).unwrap();
            drop(conn);
            assert_eq!(rows.len(), 2);
            // The command itself must succeed against the seeded DB.
            cmd_admin_list_users().unwrap();
        });
    }

    #[test]
    fn reset_password_errors_on_unknown_user() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        db::with_thread_db_path(&db_path, || {
            // No such user → errors before ever touching stdin.
            let err = cmd_admin_reset_password("ghost", true).unwrap_err();
            assert!(err.to_string().contains("no such user"), "got: {err}");
        });
    }

    #[test]
    fn bootstrap_default_profile_creates_profile_for_local_user() {
        // On first run the implicit local user must get a `default` profile
        // materialized in the db; a second call is idempotent and resolves the
        // same profile id.
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orca.db");
        drop(db::open(&db_path).unwrap());
        let cfg = test_config(db_path, dir.path().to_path_buf());
        bootstrap_default_profile(&cfg).expect("first bootstrap must succeed");
        // Idempotent: a second bootstrap must not error or duplicate.
        bootstrap_default_profile(&cfg).expect("second bootstrap must be idempotent");
        // Behavioral check: the local user now resolves a default profile.
        let conn = db::open(&cfg.db_path).unwrap();
        let mgr = namespace::NamespaceManager::from_config(&cfg);
        let p = mgr
            .ensure_default_for(&conn, contract::config::LOCAL_USER)
            .expect("default profile must resolve after bootstrap");
        assert!(!p.id.is_empty(), "profile id must be set");
    }

    #[test]
    fn daemon_log_path_creates_logs_dir_under_orca_home() {
        let dir = tempfile::tempdir().unwrap();
        let path = daemon_log_path_under(dir.path()).expect("resolves under ORCA_HOME");
        assert!(path.ends_with("logs/daemon.jsonl"), "got {path}");
        assert!(dir.path().join("logs").is_dir());
    }

    #[test]
    fn the_daemon_commands_load_as_the_daemon_entry_point() {
        let argv = |args: &[&str]| args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        for daemon in ["daemon", "serve"] {
            assert_eq!(
                entry_point(&argv(&["orca", daemon, "--port", "1"])),
                EntryPoint::Daemon
            );
        }
        assert_eq!(
            entry_point(&argv(&["orca", "mesh", "list"])),
            EntryPoint::Cli
        );
        assert_eq!(entry_point(&argv(&["orca"])), EntryPoint::Cli);
    }
}

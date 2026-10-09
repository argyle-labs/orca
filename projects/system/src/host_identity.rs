//! Stable per-machine identity.
//!
//! Two facts about a host that callers in the mesh-mesh code need:
//!
//!   * **`hostname()`** — a *display* label for humans. macOS rewrites the
//!     OS hostname on mDNS conflicts (`host-i` → `host-i-2` → `host-i-10`), and
//!     some Linux distros mutate it on DHCP renewal. We capture it once at
//!     daemon startup and strip the `-<digits>` suffix so log lines and
//!     mDNS TXT records stay coherent across the process lifetime.
//!
//!   * **`machine_id()`** — a stable opaque UUID generated on first run
//!     and persisted at `<app_dir>/machine_id`. Unlike hostname this
//!     never changes, so anywhere we *key* on identity (cert CNs, peer
//!     ids, future federation routing) should prefer this. The bootstrap
//!     ed25519 key fingerprint is also stable, but rotates on key
//!     regeneration; `machine_id` survives key rotation.
//!
//! `init(app_dir)` must run once at daemon startup before any caller
//! invokes `hostname()` / `machine_id()`. Callers panic if the cache is
//! uninitialized — this is intentional so a missing init shows up loudly
//! during development rather than silently using a fallback.

use anyhow::{Context, Result};
use db::host_addressing::{self, HostAddressingRow};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// Identity caches. `RwLock`, not `OnceLock`, for a specific reason: the
/// accessors below self-heal on a miss, and with a `OnceLock` a lazy fill would
/// permanently win over a later `init()` (whose `set()` silently no-ops). That
/// made `init()` non-authoritative and let one caller's lazily-derived value
/// leak into everything that ran afterwards. Values are leaked once so the
/// accessors can keep returning `&'static str`.
static HOSTNAME: RwLock<Option<&'static str>> = RwLock::new(None);
/// Deliberately a `OnceLock`, unlike `HOSTNAME`: the machine_id is an identity
/// KEY, and a value that can change mid-process is worse than one that is
/// missing. Set once by `init()`, never re-derived behind a caller's back.
static MACHINE_ID: OnceLock<String> = OnceLock::new();
static APP_DIR: OnceLock<PathBuf> = OnceLock::new();

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// Capture the hostname once and load (or generate) the persistent
/// machine_id. Safe to call more than once; subsequent calls are no-ops.
pub fn init(app_dir: &Path) -> Result<()> {
    APP_DIR.set(app_dir.to_path_buf()).ok();
    // init() is AUTHORITATIVE: it overwrites whatever an earlier self-healing
    // read may have derived, so an explicit init always wins.
    *HOSTNAME.write().expect("HOSTNAME lock") = Some(leak(capture_hostname()));

    let machine_id = load_or_generate_machine_id(app_dir).context("load or generate machine_id")?;
    MACHINE_ID.set(machine_id).ok();
    if let Some(id) = MACHINE_ID.get() {
        db::system_ids::set_local_identity(db::system_ids::LocalIdentity {
            id: id.clone(),
            hostname: hostname().to_string(),
        });
    }
    Ok(())
}

/// Cached display hostname. **Self-healing**: on a cache miss it captures the
/// hostname from the OS rather than panicking.
///
/// This used to `expect()` that `init()` had run, which shipped a crash to
/// production for a value the process can always re-derive — and a parallel
/// "safe" accessor (`cli_hostname_or_fallback`) had to be added to work around
/// it. `capture_hostname()` reads the authoritative source, so recovering here
/// is correct, not a guess.
pub fn hostname() -> &'static str {
    if let Some(h) = *HOSTNAME.read().expect("HOSTNAME lock") {
        return h;
    }
    let derived = leak(capture_hostname());
    let mut w = HOSTNAME.write().expect("HOSTNAME lock");
    w.get_or_insert(derived)
}

/// Alias of [`hostname`] using the slice-7 vocabulary (`display_hostname`
/// distinguishes the human label from the `machine_id` identity key).
pub fn display_hostname() -> &'static str {
    hostname()
}

/// Stable per-machine UUID. Requires `init()`.
///
/// This one is deliberately NOT self-healing, unlike [`hostname`]. Two reasons,
/// both learned the hard way:
///
/// 1. **Recovery here has a side effect.** `load_or_generate_machine_id` WRITES
///    a file. A lazy read would turn any innocuous `machine_id()` call into a
///    filesystem mutation in whatever state dir happened to be configured.
/// 2. **An identity key must not change mid-process.** Callers mint certificates
///    whose CN is this value and then compare against it. If a later `init()`
///    (or a lazy fill) could replace it, those two reads disagree and the
///    comparison fails — which is exactly how the mesh test suite caught an
///    earlier attempt to make this authoritative-and-overwriting.
///
/// Resiliency belongs at the edges, not in an identity primitive: `init()` runs
/// once at daemon startup and already self-heals a stale on-disk id by
/// re-minting and persisting it.
pub fn machine_id() -> &'static str {
    MACHINE_ID
        .get()
        .expect("host_identity::init() must run before machine_id()")
        .as_str()
}

/// [`machine_id`] when `init()` has run, else `None` — for callers that can
/// degrade (e.g. stamping a backup's writer from a CLI process).
pub fn try_machine_id() -> Option<&'static str> {
    MACHINE_ID.get().map(String::as_str)
}

/// Hostname for standalone CLI flows (e.g. `orca install`) where `init()` may
/// not have run.
///
/// Retained for its existing call sites, but no longer a separate safe path:
/// `hostname()` is now self-healing, so this just delegates. Prefer
/// `hostname()` in new code.
pub fn cli_hostname_or_fallback() -> String {
    hostname().to_string()
}

/// Read the hostname from the OS **without spawning a subprocess**.
///
/// This used to shell out to `hostname`. That deadlocked the test suite: the
/// `hook` tests `libc::fork()` and the child is only allowed async-signal-safe
/// calls, but `Command::output()` forks again and touches the libc malloc and
/// environ locks it inherited held — the child wedged and the parent sat in
/// `wait4` forever. Making `hostname()` self-healing put that spawn on the
/// cache-miss path, which is how a latent hazard became a hang.
///
/// A spawn was never the right mechanism anyway: it depends on `PATH` (which
/// tests legitimately clear), costs a process, and cannot be used from a
/// post-fork child or a signal handler. `gethostname(2)` is the actual source
/// the `hostname` binary itself reads.
fn capture_hostname() -> String {
    let raw = sysinfo::System::host_name()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    strip_macos_suffix(&raw)
}

/// macOS appends `-2`, `-3`, ... when it detects an mDNS name conflict.
/// Strip a trailing `-<digits>` so the display name stays stable across
/// flaps. `-` is illegal in hostnames at position 0, so the leading `-`
/// is the marker.
fn strip_macos_suffix(name: &str) -> String {
    let trimmed = name.trim_end_matches('.');
    if let Some(idx) = trimmed.rfind('-') {
        let (head, tail) = trimmed.split_at(idx);
        let tail_digits = &tail[1..]; // skip the '-'
        if !tail_digits.is_empty() && tail_digits.chars().all(|c| c.is_ascii_digit()) {
            return head.to_string();
        }
    }
    trimmed.to_string()
}

fn machine_id_path(app_dir: &Path) -> PathBuf {
    app_dir.join("machine_id")
}

fn superseded_path(app_dir: &Path) -> PathBuf {
    app_dir.join("machine_id.superseded")
}

fn retired_path(app_dir: &Path) -> PathBuf {
    app_dir.join("machine_id.retired")
}

/// Read a newline-delimited id ledger, trimming blanks. Missing file → empty.
fn read_id_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Append `id` to a newline-delimited ledger, de-duplicating. Best-effort:
/// identity retirement is a convergence aid, never a hard dependency, so a
/// write failure is swallowed (logged) rather than propagated.
fn append_id_line(path: &Path, id: &str) {
    let mut ids = read_id_lines(path);
    if ids.iter().any(|x| x == id) {
        return;
    }
    ids.push(id.to_string());
    if let Err(e) = std::fs::write(path, format!("{}\n", ids.join("\n"))) {
        tracing::warn!("failed to record identity ledger {}: {e}", path.display());
    }
}

fn record_superseded_id(app_dir: &Path, old_id: &str) {
    append_id_line(&superseded_path(app_dir), old_id);
}

/// Prior identities this host has shed — via non-UUIDv7 migration or a
/// wipe/nuke — that have NOT yet been retired from the mesh. The boot retire
/// pass fans a `system.mesh.delete` for each so no dead identity lingers as an orphan
/// row in peers' rosters. Sources: the `machine_id.superseded` ledger plus any
/// legacy `machine_id.nuke-*` / `machine_id.wipe-*` backups, minus the current
/// id and anything already marked retired. Empty if `init()` has not run.
pub fn superseded_machine_ids() -> Vec<String> {
    let Some(dir) = APP_DIR.get() else {
        return Vec::new();
    };
    let current = MACHINE_ID.get().map(String::as_str).unwrap_or("");
    let retired: std::collections::HashSet<String> =
        read_id_lines(&retired_path(dir)).into_iter().collect();

    let mut candidates = read_id_lines(&superseded_path(dir));
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("machine_id.nuke-") || name.starts_with("machine_id.wipe-") {
                candidates.extend(read_id_lines(&e.path()));
            }
        }
    }

    let mut seen = std::collections::HashSet::new();
    candidates
        .into_iter()
        .filter(|id| id != current && !retired.contains(id) && seen.insert(id.clone()))
        .collect()
}

/// Mark a shed identity as retired so the boot pass never re-forgets it.
/// Call after a successful mesh-wide `system.mesh.delete` of `old_id`.
pub fn mark_identity_retired(old_id: &str) {
    if let Some(dir) = APP_DIR.get() {
        append_id_line(&retired_path(dir), old_id);
    }
}

fn load_or_generate_machine_id(app_dir: &Path) -> Result<String> {
    let path = machine_id_path(app_dir);
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            if utils::id::is_uuidv7(trimmed) {
                return Ok(trimmed.to_string());
            }
            // Migration for hosts provisioned by an older build that anchored
            // identity to the OS machine-id (`/etc/machine-id` / `IOPlatformUUID`,
            // a bare 32-hex string) or otherwise persisted a non-UUIDv7 id. Those
            // parse as valid UUIDs but are not time-ordered, and left the fleet
            // split between UUIDv7 and bare-hex identities — breaking id-based
            // peer targeting. Re-mint a canonical UUIDv7 and overwrite the file so
            // the host self-heals on next boot. The PKI keypair (a separate file)
            // is untouched, so the host keeps its stable pubkey fingerprint and
            // peers re-associate it under the corrected id; the stale bare-hex
            // peer row is then a dead reference to be reaped.
            let replacement = utils::id::new();
            // Preserve the id we're shedding BEFORE overwriting it, so the boot
            // retire pass can fan a `system.mesh.delete` for it mesh-wide. Without this
            // the old identity is lost the instant we rewrite the file and
            // lingers forever in every peer's roster as an orphan row.
            record_superseded_id(app_dir, trimmed);
            std::fs::write(&path, format!("{replacement}\n"))
                .with_context(|| format!("rewrite {}", path.display()))?;
            tracing::warn!(
                old_machine_id = %trimmed,
                new_machine_id = %replacement,
                "migrated non-UUIDv7 machine_id to canonical UUIDv7"
            );
            return Ok(replacement);
        }
    }
    // Always mint a fresh UUIDv7 and persist it. The persisted
    // `<app_dir>/machine_id` file is the single source of truth — once
    // written it never changes, so identity is stable across restarts,
    // service-user pivots, and key rotation. We deliberately do NOT anchor
    // to the OS machine-id (`/etc/machine-id`, IOPlatformUUID): those are
    // bare-hex, non-UUIDv7, and produced an inconsistent fleet (some hosts
    // UUIDv7, some bare-hex) that broke id-based targeting. Hard rule: every
    // id is a full UUIDv7, no truncation, no prefixes.
    let id = utils::id::new();
    std::fs::create_dir_all(app_dir).with_context(|| format!("create {}", app_dir.display()))?;
    std::fs::write(&path, format!("{id}\n"))
        .with_context(|| format!("write {}", path.display()))?;
    Ok(id)
}

// ── Multi-channel addressing detection (slice 2) ─────────────────────────────

const KEY_DISPLAY_NAME: &str = "display_name";
const KEY_FQDN: &str = "fqdn";
const KEY_LAN_V4: &str = "lan_v4";
const KEY_LAN_V6: &str = "lan_v6";
const KEY_TAILSCALE_V4: &str = "tailscale_v4";
const KEY_TAILSCALE_V6: &str = "tailscale_v6";

const SOURCE_MANUAL: &str = "manual";
const SOURCE_AUTODETECT: &str = "autodetect";

/// Names commonly applied to virtual/container interfaces we want to skip
/// when picking LAN addresses. Substring match.
const VIRTUAL_IFACE_MARKERS: &[&str] = &["docker", "br-", "veth", "tailscale", "utun"];

use utils::time::now_secs_since_epoch as now_secs;

fn make_row(kind: &str, value: String, source: &str) -> HostAddressingRow {
    HostAddressingRow {
        kind: kind.to_string(),
        value,
        source: source.to_string(),
        last_seen_at: now_secs(),
    }
}

/// Detect every addressing channel for this host. Pure (no DB writes).
/// Settings-sourced rows (display_name when overridden, fqdn) are marked
/// `manual`; everything else is `autodetect`. Tailscale is skipped silently
/// if the `tailscale` binary is missing or exits non-zero.
pub fn detect_all(conn: &Connection) -> Vec<HostAddressingRow> {
    let mut out = Vec::new();

    // display_name: setting wins; OS hostname fallback.
    let (display_value, display_source) = match db::settings::get(conn, "host.display_name") {
        Ok(Some(v)) if !v.trim().is_empty() => (v, SOURCE_MANUAL),
        _ => (hostname().to_string(), SOURCE_AUTODETECT),
    };
    out.push(make_row(KEY_DISPLAY_NAME, display_value, display_source));

    // fqdn: manual-only at this slice (Caddy autodetect = slice 4b).
    if let Ok(Some(v)) = db::settings::get(conn, "host.fqdn") {
        let v = v.trim().to_string();
        if !v.is_empty() {
            out.push(make_row(KEY_FQDN, v, SOURCE_MANUAL));
        }
    }

    // LAN: enumerate interfaces, skip loopback + virtual. A dual-homed host
    // (e.g. both a wired and a wireless NIC on the LAN) has more than one valid
    // address per family — capture ALL of them as equal rows, not just the
    // first. host_addressing PK = (kind, value) lets them coexist; the dialer
    // then tries every one. De-dup preserves enumeration order.
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        let mut v4: Vec<String> = Vec::new();
        let mut v6: Vec<String> = Vec::new();
        for iface in ifs {
            if iface.is_loopback() {
                continue;
            }
            let name_lower = iface.name.to_lowercase();
            if VIRTUAL_IFACE_MARKERS.iter().any(|m| name_lower.contains(m)) {
                continue;
            }
            match iface.ip() {
                std::net::IpAddr::V4(ip) => {
                    let s = ip.to_string();
                    if !v4.contains(&s) {
                        v4.push(s);
                    }
                }
                std::net::IpAddr::V6(ip) => {
                    if !ip.is_loopback() {
                        let s = ip.to_string();
                        if !v6.contains(&s) {
                            v6.push(s);
                        }
                    }
                }
            }
        }
        for v in v4 {
            out.push(make_row(KEY_LAN_V4, v, SOURCE_AUTODETECT));
        }
        for v in v6 {
            out.push(make_row(KEY_LAN_V6, v, SOURCE_AUTODETECT));
        }
    }

    // Tailscale: ask `tailscale status --self --json`. Missing binary or
    // nonzero exit = silently skip (host isn't on Tailscale).
    if let Some((v4, v6)) = detect_tailscale_ips() {
        if let Some(v) = v4 {
            out.push(make_row(KEY_TAILSCALE_V4, v, SOURCE_AUTODETECT));
        }
        if let Some(v) = v6 {
            out.push(make_row(KEY_TAILSCALE_V6, v, SOURCE_AUTODETECT));
        }
    }

    out
}

/// Minimal subset of `tailscale status --self --json` we actually consume.
/// The real schema has many more fields; serde will ignore them by default.
#[derive(serde::Deserialize)]
struct TailscaleStatus {
    #[serde(rename = "Self")]
    self_: TailscaleSelf,
}

#[derive(serde::Deserialize)]
struct TailscaleSelf {
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
}

fn detect_tailscale_ips() -> Option<(Option<String>, Option<String>)> {
    let out = std::process::Command::new("tailscale")
        .args(["status", "--self", "--json"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let parsed: TailscaleStatus = serde_json::from_slice(&out.stdout).ok()?;
    Some(pick_tailscale_ips(parsed.self_.tailscale_ips))
}

/// From Tailscale's `TailscaleIPs` list pick the first IPv4 (no `:`) and the
/// first IPv6 (contains `:`). Pure; the subprocess/JSON boundary lives in the
/// caller.
fn pick_tailscale_ips(ips: Vec<String>) -> (Option<String>, Option<String>) {
    let mut v4: Option<String> = None;
    let mut v6: Option<String> = None;
    for ip in ips {
        if ip.contains(':') {
            if v6.is_none() {
                v6 = Some(ip);
            }
        } else if v4.is_none() {
            v4 = Some(ip);
        }
    }
    (v4, v6)
}

/// Refresh autodetected rows + persist manual rows (from settings). Clears
/// any stale `autodetect` rows first so a removed interface drops out.
/// `manual` rows are upserted in-place (no clear sweep — settings are the
/// source of truth and may not include every channel).
///
/// Idempotent: safe to call repeatedly. The scheduler invokes this on a
/// 5-minute tick; `host.refresh` triggers it on demand.
pub fn refresh_and_persist(conn: &Connection) -> Result<()> {
    let rows = detect_all(conn);
    host_addressing::clear_host_addressing_by_source(conn, SOURCE_AUTODETECT)?;
    for r in rows {
        // display_name / fqdn are single-valued — replace by key so a changed
        // value doesn't leave the old (manual-source, un-cleared) row behind.
        // LAN / Tailscale channels are multi-valued — add a row per address.
        if r.kind == KEY_DISPLAY_NAME || r.kind == KEY_FQDN {
            host_addressing::set_host_addressing(conn, &r.kind, &r.value, &r.source)?;
        } else {
            host_addressing::upsert_host_addressing(conn, &r.kind, &r.value, &r.source)?;
        }
    }
    Ok(())
}

/// Adapter implementing the `HostRefreshHook` trait from
/// `fleet::host` so `host.refresh` can drive the real detect path
/// without the domain crate depending on the server's process-level statics.
pub struct ServerHostRefreshHook;
impl crate::host::HostRefreshHook for ServerHostRefreshHook {
    fn refresh(&self, conn: &db::Conn) -> Result<()> {
        refresh_and_persist(conn)
    }
}

/// Spawn a background task that calls [`refresh_and_persist`] at daemon
/// startup and every 5 minutes thereafter. Errors are logged at `debug`
/// (transient autodetect failures aren't actionable for the operator).
pub fn spawn_refresh_task() -> tokio::task::JoinHandle<()> {
    use std::time::Duration;
    const TICK_INTERVAL: Duration = Duration::from_secs(5 * 60);
    crate::periodic::spawn(
        crate::periodic::PeriodicSpec {
            name: "host.identity.refresh.run",
            initial_delay: Duration::ZERO,
            interval: TICK_INTERVAL,
        },
        crate::periodic::boxed(|| async move {
            let conn = db::open_default()?;
            refresh_and_persist(&conn)?;
            tracing::trace!("[host-addressing] refreshed");
            Ok(())
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_macos_numeric_suffix() {
        assert_eq!(strip_macos_suffix("host-i-2"), "host-i");
        assert_eq!(strip_macos_suffix("host-i-10"), "host-i");
        assert_eq!(strip_macos_suffix("host-i"), "host-i");
        assert_eq!(strip_macos_suffix("host-i.local"), "host-i.local");
        // -alpha is not a conflict suffix
        assert_eq!(strip_macos_suffix("host-i-alpha"), "host-i-alpha");
        // Hostname with legitimate hyphens but no trailing digits
        assert_eq!(strip_macos_suffix("home-server"), "home-server");
    }

    #[test]
    fn machine_id_persists() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_generate_machine_id(dir.path()).unwrap();
        let b = load_or_generate_machine_id(dir.path()).unwrap();
        // Two invariants: (1) persistence — a second load returns the same id;
        // (2) the minted id is a canonical UUIDv7 (hard rule). The daemon never
        // anchors to the OS machine-id, so this holds identically on macOS dev
        // and Linux CI.
        assert_eq!(a, b);
        assert!(utils::id::is_uuidv7(&a), "minted id must be UUIDv7: {a}");
    }

    #[test]
    fn migrates_bare_hex_machine_id_to_uuidv7() {
        // A host provisioned by an older build persisted its OS machine-id
        // (bare 32-hex — parses as a valid non-v7 UUID). On next load the daemon
        // must re-mint a canonical UUIDv7, overwrite the file, and return the new
        // id stably thereafter.
        let dir = tempfile::tempdir().unwrap();
        let legacy = "dd7a73cda6222ddfaae8fbff692f27f6";
        std::fs::write(machine_id_path(dir.path()), format!("{legacy}\n")).unwrap();

        let migrated = load_or_generate_machine_id(dir.path()).unwrap();
        assert_ne!(migrated, legacy, "must not keep the bare-hex id");
        assert!(
            utils::id::is_uuidv7(&migrated),
            "migrated id must be UUIDv7: {migrated}"
        );
        // Overwrite is durable: the next load returns the migrated id, not a new one.
        let again = load_or_generate_machine_id(dir.path()).unwrap();
        assert_eq!(migrated, again);
    }

    #[test]
    fn migrates_short_hex_machine_id_to_uuidv7() {
        // hemlock-style 12-hex id: not even a parseable UUID. Must also re-mint.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(machine_id_path(dir.path()), "c56ccc7c2039\n").unwrap();
        let migrated = load_or_generate_machine_id(dir.path()).unwrap();
        assert!(utils::id::is_uuidv7(&migrated));
    }

    #[test]
    fn migration_records_superseded_id_for_retirement() {
        // The id we shed on migration must be preserved in the superseded
        // ledger BEFORE the file is overwritten, so the boot retire pass can
        // fan a `system.mesh.delete` for it. Losing it would strand an orphan row in
        // every peer's roster — the identity-churn residue we're eliminating.
        let dir = tempfile::tempdir().unwrap();
        let legacy = "dd7a73cda6222ddfaae8fbff692f27f6";
        std::fs::write(machine_id_path(dir.path()), format!("{legacy}\n")).unwrap();

        let migrated = load_or_generate_machine_id(dir.path()).unwrap();
        let shed = read_id_lines(&superseded_path(dir.path()));
        assert_eq!(shed, vec![legacy.to_string()], "old id must be recorded");
        assert!(!shed.contains(&migrated), "current id is never superseded");

        // Idempotent: a second migration of the SAME shed id doesn't duplicate.
        std::fs::write(machine_id_path(dir.path()), format!("{legacy}\n")).unwrap();
        load_or_generate_machine_id(dir.path()).unwrap();
        assert_eq!(read_id_lines(&superseded_path(dir.path())).len(), 1);
    }

    #[test]
    fn strips_single_digit_suffix() {
        assert_eq!(strip_macos_suffix("host-1"), "host");
    }

    #[test]
    fn strips_trailing_dot_before_matching() {
        // A trailing `.` (mDNS FQDN form) is trimmed first, then the numeric
        // conflict suffix is stripped.
        assert_eq!(strip_macos_suffix("host-i-2."), "host-i");
    }

    #[test]
    fn keeps_name_without_hyphen() {
        assert_eq!(strip_macos_suffix("host"), "host");
    }

    #[test]
    fn keeps_bare_trailing_hyphen() {
        // Trailing `-` with no digits after it is not a conflict suffix.
        assert_eq!(strip_macos_suffix("host-"), "host-");
    }

    #[test]
    fn keeps_mixed_alnum_tail() {
        assert_eq!(strip_macos_suffix("host-2b"), "host-2b");
    }

    #[test]
    fn machine_id_path_appends_filename() {
        let p = machine_id_path(Path::new("/some/app/dir"));
        assert_eq!(p, PathBuf::from("/some/app/dir/machine_id"));
    }

    #[test]
    fn machine_id_generate_creates_missing_dir() {
        // app_dir does not exist yet; load_or_generate must create it and
        // persist the file.
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("a").join("b");
        let id = load_or_generate_machine_id(&nested).unwrap();
        assert!(!id.is_empty());
        assert!(nested.join("machine_id").is_file());
    }

    #[test]
    fn machine_id_ignores_blank_file() {
        // A whitespace-only existing file is treated as absent → regenerated.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(machine_id_path(tmp.path()), "   \n").unwrap();
        let id = load_or_generate_machine_id(tmp.path()).unwrap();
        assert!(!id.trim().is_empty());
    }

    #[test]
    fn machine_id_trims_existing_file() {
        // Surrounding whitespace/newlines around a valid persisted UUIDv7 are
        // trimmed and the id returned as-is (no re-mint).
        let tmp = tempfile::tempdir().unwrap();
        let existing = "019f9c51-e95f-7603-9af1-ea2af8704fa8";
        std::fs::write(machine_id_path(tmp.path()), format!("  {existing}  \n")).unwrap();
        let id = load_or_generate_machine_id(tmp.path()).unwrap();
        assert_eq!(id, existing);
    }

    #[test]
    fn make_row_populates_fields() {
        let r = make_row(KEY_LAN_V4, "10.0.0.5".to_string(), SOURCE_AUTODETECT);
        assert_eq!(r.kind, KEY_LAN_V4);
        assert_eq!(r.value, "10.0.0.5");
        assert_eq!(r.source, SOURCE_AUTODETECT);
        assert!(r.last_seen_at > 0);
    }

    #[test]
    fn pick_tailscale_ips_first_of_each_family() {
        let (v4, v6) = pick_tailscale_ips(vec![
            "100.64.0.1".to_string(),
            "100.64.0.2".to_string(),
            "fd00::1".to_string(),
            "fd00::2".to_string(),
        ]);
        assert_eq!(v4, Some("100.64.0.1".to_string()));
        assert_eq!(v6, Some("fd00::1".to_string()));
    }

    #[test]
    fn pick_tailscale_ips_v4_only() {
        let (v4, v6) = pick_tailscale_ips(vec!["100.64.0.9".to_string()]);
        assert_eq!(v4, Some("100.64.0.9".to_string()));
        assert!(v6.is_none());
    }

    #[test]
    fn pick_tailscale_ips_empty() {
        let (v4, v6) = pick_tailscale_ips(vec![]);
        assert!(v4.is_none());
        assert!(v6.is_none());
    }

    #[test]
    fn tailscale_status_parses_self_ips_and_ignores_extra() {
        let json = r#"{
            "Self": { "TailscaleIPs": ["100.64.0.1", "fd00::1"], "HostName": "x" },
            "Peer": {},
            "Version": "1.0"
        }"#;
        let parsed: TailscaleStatus = serde_json::from_str(json).unwrap();
        assert_eq!(
            parsed.self_.tailscale_ips,
            vec!["100.64.0.1".to_string(), "fd00::1".to_string()]
        );
    }

    #[test]
    fn tailscale_status_defaults_missing_ips() {
        let json = r#"{ "Self": { "HostName": "x" } }"#;
        let parsed: TailscaleStatus = serde_json::from_str(json).unwrap();
        assert!(parsed.self_.tailscale_ips.is_empty());
    }

    #[test]
    fn read_id_lines_missing_file_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("does-not-exist");
        assert!(read_id_lines(&missing).is_empty());
    }

    #[test]
    fn read_id_lines_trims_and_filters_blanks() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("ledger");
        std::fs::write(&p, "  a  \n\n   \nb\n").unwrap();
        assert_eq!(read_id_lines(&p), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn append_id_line_creates_and_dedups() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("ledger");
        append_id_line(&p, "id-1");
        append_id_line(&p, "id-2");
        // Duplicate is a no-op — ledger stays two lines.
        append_id_line(&p, "id-1");
        assert_eq!(
            read_id_lines(&p),
            vec!["id-1".to_string(), "id-2".to_string()]
        );
    }

    #[test]
    fn superseded_and_retired_paths_append_filenames() {
        let dir = Path::new("/x/y");
        assert_eq!(
            superseded_path(dir),
            PathBuf::from("/x/y/machine_id.superseded")
        );
        assert_eq!(retired_path(dir), PathBuf::from("/x/y/machine_id.retired"));
    }

    #[test]
    fn record_superseded_id_writes_ledger() {
        let tmp = tempfile::tempdir().unwrap();
        record_superseded_id(tmp.path(), "old-id");
        assert_eq!(
            read_id_lines(&superseded_path(tmp.path())),
            vec!["old-id".to_string()]
        );
    }

    #[test]
    fn cli_hostname_or_fallback_returns_nonempty() {
        // In a fresh nextest process HOSTNAME is unset, so this exercises the
        // capture_hostname fallback branch. The value is always non-empty
        // (capture_hostname substitutes "unknown" if the command yields nothing).
        let h = cli_hostname_or_fallback();
        assert!(!h.is_empty());
        // Idempotent shape: a second call returns the same value.
        assert_eq!(cli_hostname_or_fallback(), h);
    }

    #[test]
    fn capture_hostname_is_nonempty_and_stripped() {
        let h = capture_hostname();
        assert!(!h.is_empty());
        // capture_hostname applies strip_macos_suffix, so the result never ends
        // in a `-<digits>` conflict suffix.
        if let Some(idx) = h.rfind('-') {
            let tail = &h[idx + 1..];
            assert!(
                tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()),
                "stripped hostname must not end in -<digits>: {h}"
            );
        }
    }

    #[test]
    fn detect_all_uses_manual_display_name_and_fqdn() {
        let conn = db::testing::test_conn();
        db::settings::set(&conn, "host.display_name", "my-host").unwrap();
        db::settings::set(&conn, "host.fqdn", "my-host.example.com").unwrap();

        let rows = detect_all(&conn);
        let disp = rows
            .iter()
            .find(|r| r.kind == KEY_DISPLAY_NAME)
            .expect("display_name row present");
        assert_eq!(disp.value, "my-host");
        assert_eq!(disp.source, SOURCE_MANUAL);

        let fqdn = rows
            .iter()
            .find(|r| r.kind == KEY_FQDN)
            .expect("fqdn row present");
        assert_eq!(fqdn.value, "my-host.example.com");
        assert_eq!(fqdn.source, SOURCE_MANUAL);
    }

    #[test]
    fn detect_all_blank_display_name_setting_falls_back_to_autodetect() {
        // A whitespace-only setting is ignored and the OS hostname is used with
        // autodetect source. init() populates HOSTNAME so hostname() is safe.
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let conn = db::testing::test_conn();
        db::settings::set(&conn, "host.display_name", "   ").unwrap();

        let rows = detect_all(&conn);
        let disp = rows
            .iter()
            .find(|r| r.kind == KEY_DISPLAY_NAME)
            .expect("display_name row present");
        assert_eq!(disp.source, SOURCE_AUTODETECT);
        assert_eq!(disp.value, hostname());
        // Blank fqdn setting produces no fqdn row.
        db::settings::set(&conn, "host.fqdn", "  ").unwrap();
        let rows = detect_all(&conn);
        assert!(rows.iter().all(|r| r.kind != KEY_FQDN));
    }

    #[test]
    fn refresh_and_persist_stores_manual_rows() {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let conn = db::testing::test_conn();
        db::settings::set(&conn, "host.display_name", "persisted-host").unwrap();

        refresh_and_persist(&conn).unwrap();
        let stored = host_addressing::list_host_addressing(&conn).unwrap();
        let disp = stored
            .iter()
            .find(|r| r.kind == KEY_DISPLAY_NAME)
            .expect("display_name persisted");
        assert_eq!(disp.value, "persisted-host");
        assert_eq!(disp.source, SOURCE_MANUAL);
    }
}

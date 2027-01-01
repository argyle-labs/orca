use anyhow::{Context, Result};
use db::host_addressing::{self, HostAddressingRow};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use utils::sync::RwLockExt;

static HOSTNAME: RwLock<Option<&'static str>> = RwLock::new(None);
static MACHINE_ID: OnceLock<String> = OnceLock::new();
static APP_DIR: OnceLock<PathBuf> = OnceLock::new();

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

pub fn init(app_dir: &Path) -> Result<()> {
    APP_DIR.set(app_dir.to_path_buf()).ok();
    *HOSTNAME.write_now() = Some(leak(capture_hostname()));

    let machine_id = load_or_generate_machine_id(app_dir).context("load or generate machine_id")?;
    MACHINE_ID.set(machine_id).ok();
    Ok(())
}

pub fn hostname() -> &'static str {
    if let Some(h) = *HOSTNAME.read_now() {
        return h;
    }
    let derived = leak(capture_hostname());
    let mut w = HOSTNAME.write_now();
    w.get_or_insert(derived)
}

#[must_use]
pub fn display_hostname() -> &'static str {
    hostname()
}

#[expect(
    clippy::expect_used,
    clippy::missing_panics_doc,
    reason = "calling machine_id before init() is a startup-order bug that must fail loudly"
)]
pub fn machine_id() -> &'static str {
    MACHINE_ID
        .get()
        .expect("host_identity::init() must run before machine_id()")
        .as_str()
}

pub fn try_machine_id() -> Option<&'static str> {
    MACHINE_ID.get().map(String::as_str)
}

#[must_use]
pub fn cli_hostname_or_fallback() -> String {
    hostname().to_owned()
}

fn capture_hostname() -> String {
    let raw = sysinfo::System::host_name()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned());
    strip_macos_suffix(&raw)
}

fn strip_macos_suffix(name: &str) -> String {
    let trimmed = name.trim_end_matches('.');
    if let Some(idx) = trimmed.rfind('-') {
        let (head, tail) = trimmed.split_at(idx);
        let tail_digits = tail.strip_prefix('-').unwrap_or(tail);
        if !tail_digits.is_empty() && tail_digits.chars().all(|c| c.is_ascii_digit()) {
            return head.to_owned();
        }
    }
    trimmed.to_owned()
}

pub fn read_machine_id(app_dir: &Path) -> Result<String> {
    let path = machine_id_path(app_dir);
    let id = std::fs::read_to_string(&path)
        .with_context(|| format!("this system has no id: read {}", path.display()))?;
    let id = id.trim();
    anyhow::ensure!(
        !id.is_empty(),
        "this system has no id: {} is empty",
        path.display()
    );
    Ok(id.to_owned())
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

fn read_id_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_owned())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn append_id_line(path: &Path, id: &str) {
    let mut ids = read_id_lines(path);
    if ids.iter().any(|x| x == id) {
        return;
    }
    ids.push(id.to_owned());
    if let Err(e) = std::fs::write(path, format!("{}\n", ids.join("\n"))) {
        tracing::warn!("failed to record identity ledger {}: {e}", path.display());
    }
}

fn record_superseded_id(app_dir: &Path, old_id: &str) {
    append_id_line(&superseded_path(app_dir), old_id);
}

pub fn superseded_machine_ids() -> Vec<String> {
    let Some(dir) = APP_DIR.get() else {
        return Vec::new();
    };
    let current = MACHINE_ID.get().map_or("", String::as_str);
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
                return Ok(trimmed.to_owned());
            }
            let replacement = utils::id::new();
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
    let id = utils::id::new();
    std::fs::create_dir_all(app_dir).with_context(|| format!("create {}", app_dir.display()))?;
    std::fs::write(&path, format!("{id}\n"))
        .with_context(|| format!("write {}", path.display()))?;
    Ok(id)
}

const KEY_DISPLAY_NAME: &str = "display_name";
const KEY_FQDN: &str = "fqdn";
const KEY_LAN_V4: &str = "lan_v4";
const KEY_LAN_V6: &str = "lan_v6";
const KEY_TAILSCALE_V4: &str = "tailscale_v4";
const KEY_TAILSCALE_V6: &str = "tailscale_v6";
const KEY_TAILSCALE_FQDN: &str = "tailscale_fqdn";

const SOURCE_MANUAL: &str = "manual";
use db::host_addressing::SOURCE_AUTODETECT;

const VIRTUAL_IFACE_MARKERS: &[&str] = &["docker", "br-", "veth", "tailscale", "utun"];

use utils::time::now_secs_since_epoch as now_secs;

fn make_row(kind: &str, value: String, source: &str) -> HostAddressingRow {
    HostAddressingRow {
        kind: kind.to_owned(),
        value,
        source: source.to_owned(),
        last_seen_at: now_secs(),
    }
}

fn replication_origin() -> Option<String> {
    db::pool::with_pooled_or_open(|conn| {
        ::settings::get_in(db::table::Tx::on(conn), "host.display_name")
    })
    .ok()
    .flatten()
}

inventory::submit! { db::replication_ops::OriginName(replication_origin) }

pub fn detect_all(conn: &Connection) -> Vec<HostAddressingRow> {
    let mut out = Vec::new();

    let (display_value, display_source) =
        match ::settings::get_in(db::table::Tx::on(conn), "host.display_name") {
            Ok(Some(v)) if !v.trim().is_empty() => (v, SOURCE_MANUAL),
            _ => (hostname().to_owned(), SOURCE_AUTODETECT),
        };
    out.push(make_row(KEY_DISPLAY_NAME, display_value, display_source));

    if let Ok(Some(v)) = ::settings::get_in(db::table::Tx::on(conn), "host.fqdn") {
        let v = v.trim().to_owned();
        if !v.is_empty() {
            out.push(make_row(KEY_FQDN, v, SOURCE_MANUAL));
        }
    }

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
                std::net::IpAddr::V6(ip) if !ip.is_loopback() => {
                    let s = ip.to_string();
                    if !v6.contains(&s) {
                        v6.push(s);
                    }
                }
                std::net::IpAddr::V6(_) => {}
            }
        }
        for v in v4 {
            out.push(make_row(KEY_LAN_V4, v, SOURCE_AUTODETECT));
        }
        for v in v6 {
            out.push(make_row(KEY_LAN_V6, v, SOURCE_AUTODETECT));
        }
    }

    if let Some(tailnet) = detect_tailscale() {
        if let Some(fqdn) = magic_dns_name(&tailnet.dns_name) {
            out.push(make_row(KEY_TAILSCALE_FQDN, fqdn, SOURCE_AUTODETECT));
        }
        let (v4, v6) = pick_tailscale_ips(tailnet.tailscale_ips);
        if let Some(v) = v4 {
            out.push(make_row(KEY_TAILSCALE_V4, v, SOURCE_AUTODETECT));
        }
        if let Some(v) = v6 {
            out.push(make_row(KEY_TAILSCALE_V6, v, SOURCE_AUTODETECT));
        }
    }

    out
}

#[orca::object(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct TailscaleStatus {
    #[orca(rename = "Self")]
    self_: TailscaleSelf,
}

#[orca::object(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct TailscaleSelf {
    #[orca(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
    #[orca(rename = "DNSName", default)]
    dns_name: String,
}

fn magic_dns_name(dns_name: &str) -> Option<String> {
    let name = dns_name.trim().trim_end_matches('.');
    (name.ends_with(".ts.net") && name.split('.').all(|label| !label.is_empty()))
        .then(|| name.to_owned())
}

fn detect_tailscale() -> Option<TailscaleSelf> {
    let out = utils::command::new("tailscale")
        .args(["status", "--self", "--json"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let parsed: TailscaleStatus = serde_json::from_slice(&out.stdout).ok()?;
    Some(parsed.self_)
}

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

pub fn refresh_and_persist(conn: &Connection) -> Result<()> {
    let rows = detect_all(conn);
    host_addressing::clear_host_addressing_by_source(conn, SOURCE_AUTODETECT)?;
    for r in rows {
        if r.kind == KEY_DISPLAY_NAME || r.kind == KEY_FQDN {
            host_addressing::set_host_addressing(conn, &r.kind, &r.value, &r.source)?;
        } else {
            host_addressing::upsert_host_addressing(conn, &r.kind, &r.value, &r.source)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct ServerHostRefreshHook;
impl crate::host::HostRefreshHook for ServerHostRefreshHook {
    fn refresh(&self, conn: &db::Conn) -> Result<()> {
        refresh_and_persist(conn)
    }
}

#[must_use]
pub fn spawn_refresh_task() -> tokio::task::JoinHandle<()> {
    use std::time::Duration;
    const TICK_INTERVAL: Duration = Duration::from_mins(5);
    crate::periodic::spawn(
        crate::periodic::PeriodicSpec {
            name: "host.identity.refresh.run",
            initial_delay: Duration::ZERO,
            interval: TICK_INTERVAL,
            record: crate::periodic::Record::Every,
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
        assert_eq!(strip_macos_suffix("host-i-alpha"), "host-i-alpha");
        assert_eq!(strip_macos_suffix("home-server"), "home-server");
    }

    #[test]
    fn machine_id_persists() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_generate_machine_id(dir.path()).unwrap();
        let b = load_or_generate_machine_id(dir.path()).unwrap();
        assert_eq!(a, b);
        assert!(utils::id::is_uuidv7(&a), "minted id must be UUIDv7: {a}");
    }

    #[test]
    fn migrates_bare_hex_machine_id_to_uuidv7() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = "dd7a73cda6222ddfaae8fbff692f27f6";
        std::fs::write(machine_id_path(dir.path()), format!("{legacy}\n")).unwrap();

        let migrated = load_or_generate_machine_id(dir.path()).unwrap();
        assert_ne!(migrated, legacy, "must not keep the bare-hex id");
        assert!(
            utils::id::is_uuidv7(&migrated),
            "migrated id must be UUIDv7: {migrated}"
        );
        let again = load_or_generate_machine_id(dir.path()).unwrap();
        assert_eq!(migrated, again);
    }

    #[test]
    fn migrates_short_hex_machine_id_to_uuidv7() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(machine_id_path(dir.path()), "c56ccc7c2039\n").unwrap();
        let migrated = load_or_generate_machine_id(dir.path()).unwrap();
        assert!(utils::id::is_uuidv7(&migrated));
    }

    #[test]
    fn migration_records_superseded_id_for_retirement() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = "dd7a73cda6222ddfaae8fbff692f27f6";
        std::fs::write(machine_id_path(dir.path()), format!("{legacy}\n")).unwrap();

        let migrated = load_or_generate_machine_id(dir.path()).unwrap();
        let shed = read_id_lines(&superseded_path(dir.path()));
        assert_eq!(shed, vec![legacy.to_owned()], "old id must be recorded");
        assert!(!shed.contains(&migrated), "current id is never superseded");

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
        assert_eq!(strip_macos_suffix("host-i-2."), "host-i");
    }

    #[test]
    fn keeps_name_without_hyphen() {
        assert_eq!(strip_macos_suffix("host"), "host");
    }

    #[test]
    fn keeps_bare_trailing_hyphen() {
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
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("a").join("b");
        let id = load_or_generate_machine_id(&nested).unwrap();
        assert!(!id.is_empty());
        assert!(nested.join("machine_id").is_file());
    }

    #[test]
    fn machine_id_ignores_blank_file() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(machine_id_path(tmp.path()), "   \n").unwrap();
        let id = load_or_generate_machine_id(tmp.path()).unwrap();
        assert!(!id.trim().is_empty());
    }

    #[test]
    fn machine_id_trims_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let existing = "019f9c51-e95f-7603-9af1-ea2af8704fa8";
        std::fs::write(machine_id_path(tmp.path()), format!("  {existing}  \n")).unwrap();
        let id = load_or_generate_machine_id(tmp.path()).unwrap();
        assert_eq!(id, existing);
    }

    #[test]
    fn make_row_populates_fields() {
        let r = make_row(KEY_LAN_V4, "10.0.0.5".to_owned(), SOURCE_AUTODETECT);
        assert_eq!(r.kind, KEY_LAN_V4);
        assert_eq!(r.value, "10.0.0.5");
        assert_eq!(r.source, SOURCE_AUTODETECT);
        assert!(r.last_seen_at > 0);
    }

    #[test]
    fn pick_tailscale_ips_first_of_each_family() {
        let (v4, v6) = pick_tailscale_ips(vec![
            "100.64.0.1".to_owned(),
            "100.64.0.2".to_owned(),
            "fd00::1".to_owned(),
            "fd00::2".to_owned(),
        ]);
        assert_eq!(v4, Some("100.64.0.1".to_owned()));
        assert_eq!(v6, Some("fd00::1".to_owned()));
    }

    #[test]
    fn pick_tailscale_ips_v4_only() {
        let (v4, v6) = pick_tailscale_ips(vec!["100.64.0.9".to_owned()]);
        assert_eq!(v4, Some("100.64.0.9".to_owned()));
        assert!(v6.is_none());
    }

    #[test]
    fn magic_dns_name_keeps_only_a_tailnet_name() {
        assert_eq!(
            magic_dns_name("mint.tail0000.ts.net.").as_deref(),
            Some("mint.tail0000.ts.net")
        );
        assert_eq!(magic_dns_name(""), None);
        assert_eq!(magic_dns_name("mint.example.com."), None);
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
            vec!["100.64.0.1".to_owned(), "fd00::1".to_owned()]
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
        assert_eq!(read_id_lines(&p), vec!["a".to_owned(), "b".to_owned()]);
    }

    #[test]
    fn append_id_line_creates_and_dedups() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("ledger");
        append_id_line(&p, "id-1");
        append_id_line(&p, "id-2");
        append_id_line(&p, "id-1");
        assert_eq!(
            read_id_lines(&p),
            vec!["id-1".to_owned(), "id-2".to_owned()]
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
            vec!["old-id".to_owned()]
        );
    }

    #[test]
    fn cli_hostname_or_fallback_returns_nonempty() {
        let h = cli_hostname_or_fallback();
        assert!(!h.is_empty());
        assert_eq!(cli_hostname_or_fallback(), h);
    }

    #[test]
    fn capture_hostname_is_nonempty_and_stripped() {
        let h = capture_hostname();
        assert!(!h.is_empty());
        if let Some((_, tail)) = h.rsplit_once('-') {
            assert!(
                tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()),
                "stripped hostname must not end in -<digits>: {h}"
            );
        }
    }

    #[test]
    fn detect_all_uses_manual_display_name_and_fqdn() {
        let conn = db::testing::test_conn().unwrap();
        ::settings::set_in(db::table::Tx::on(&conn), "host.display_name", "my-host").unwrap();
        ::settings::set_in(db::table::Tx::on(&conn), "host.fqdn", "my-host.example.com").unwrap();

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
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let conn = db::testing::test_conn().unwrap();
        ::settings::set_in(db::table::Tx::on(&conn), "host.display_name", "   ").unwrap();

        let rows = detect_all(&conn);
        let disp = rows
            .iter()
            .find(|r| r.kind == KEY_DISPLAY_NAME)
            .expect("display_name row present");
        assert_eq!(disp.source, SOURCE_AUTODETECT);
        assert_eq!(disp.value, hostname());
        ::settings::set_in(db::table::Tx::on(&conn), "host.fqdn", "  ").unwrap();
        let rows = detect_all(&conn);
        assert!(rows.iter().all(|r| r.kind != KEY_FQDN));
    }

    #[test]
    fn refresh_and_persist_stores_manual_rows() {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let conn = db::testing::test_conn().unwrap();
        ::settings::set_in(
            db::table::Tx::on(&conn),
            "host.display_name",
            "persisted-host",
        )
        .unwrap();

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

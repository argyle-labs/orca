use crate::{MeshListOutput, MeshMember, MeshPeerDto};
use anyhow::Result;
use std::time::{Duration, Instant};
use tracing::{info, warn};

use super::pki_dir;
use db::mesh as pdb;
use system::periodic;

const TICK_INTERVAL: Duration = Duration::from_mins(1);

pub fn repair_undialable_peer_ports() {
    match db::pool::with_pooled_or_open(|conn| {
        pdb::repair_undialable_peer_ports(conn, db::ports::mesh_port())
    }) {
        Ok(0) => {}
        Ok(n) => info!("[roster-sync] repaired {n} peer row(s) holding an undialable port"),
        Err(e) => warn!("[roster-sync] peer port repair failed: {e:#}"),
    }
}

pub fn spawn() -> tokio::task::JoinHandle<()> {
    periodic::spawn(
        periodic::PeriodicSpec {
            name: "mesh.roster_sync.run",
            initial_delay: Duration::from_secs(20),
            interval: TICK_INTERVAL,
        },
        periodic::boxed(resync),
    )
}

pub async fn resync() -> Result<()> {
    let pki_d = pki_dir();
    if pki::load_mesh_client(&pki_d).is_err() {
        return Ok(());
    }

    let own_peer_id = system::host_identity::machine_id().to_owned();

    let plans: Vec<(pdb::PeerRow, Vec<String>)> = db::pool::with_pooled_or_open(|conn| {
        Ok(pdb::list_peers(conn)?
            .into_iter()
            .filter(|p| is_usable_source(p, &own_peer_id))
            .map(|p| {
                let targets = crate::dialer::dial_targets_for_peer(conn, &p.peer_id, &p.peer_addr)
                    .unwrap_or_else(|_| vec![p.peer_addr.clone()]);
                (p, targets)
            })
            .collect())
    })?;

    let active: std::collections::HashSet<String> =
        plans.iter().map(|(p, _)| p.peer_id.clone()).collect();
    crate::route_health::retain_peers(&active);
    dispatch::peer_tools::retain(&active);
    db::sync_guard::retain_peers(&active);

    for (src, targets) in plans {
        if !db::reachability::should_dial(&src.peer_id, Instant::now()) {
            dispatch::peer_tools::forget(&src.peer_id);
            tracing::debug!(
                "[roster-sync] {} suppressed by reachability backoff",
                src.peer_hostname
            );
            continue;
        }
        if !db::sync_guard::ready(db::sync_guard::Stream::Roster, &src.peer_id) {
            tracing::debug!(
                "[roster-sync] {} suppressed by sync backoff",
                src.peer_hostname
            );
            continue;
        }
        match fetch_roster_multi(&src.peer_id, &targets).await {
            Ok(mut out) => {
                db::sync_guard::succeeded(db::sync_guard::Stream::Roster, &src.peer_id);
                record_plugin_tools(&src.peer_id, &mut out);
                record_wired_nics(&src.peer_id, &out);
                if db::reachability::record_probe(&src.peer_id, true, Instant::now())
                    .became_reachable
                {
                    db::reachability::notify_reachable(&src.peer_id);
                }
                match ingest_roster(&own_peer_id, &src.peer_hostname, out) {
                    Ok(added) if added > 0 => {
                        info!(
                            "[roster-sync] learned {added} peer(s) from {}",
                            src.peer_hostname
                        );
                    }
                    Ok(_) => {}
                    Err(e) => warn!(
                        "[roster-sync] ingest from {} failed: {e:#}",
                        src.peer_hostname
                    ),
                }
            }
            Err(e) => {
                dispatch::peer_tools::forget(&src.peer_id);
                let error = format!("{e:#}");
                db::sync_guard::failed(db::sync_guard::Stream::Roster, &src.peer_id, &error);
            }
        }
        notify_stale_routes(&own_peer_id, &src).await;
    }
    Ok(())
}

async fn notify_stale_routes(own_peer_id: &str, src: &pdb::PeerRow) {
    for stale in crate::route_health::take_stale_routes(&src.peer_id) {
        let title = format!(
            "peer {} address {} unreachable",
            src.peer_hostname, stale.addr
        );
        let body = format!(
            "Address {} for peer {} ({}) has been unreachable from this host ({}) \
             for ~{} min ({} consecutive failed dials). Other addresses may still \
             be routable. Reachability is per-vantage — this address may be fine \
             from other peers. Recommended: suppress this address for this host's \
             dial set (a local override; autodetect would otherwise re-add it).",
            stale.addr,
            src.peer_hostname,
            src.peer_id,
            own_peer_id,
            stale.minutes_down,
            stale.consecutive_failures,
        );
        let event = notifications::Event::new(
            notifications::EventClass::Alert,
            notifications::Severity::Warn,
            title,
            "mesh:route_health",
        )
        .with_body(body)
        .with_host(src.peer_hostname.clone());
        drop(notifications::emit(&event).await);
        warn!(
            "[route-health] {} addr {} unreachable {}m — notified operator",
            src.peer_hostname, stale.addr, stale.minutes_down
        );
    }
}

fn record_plugin_tools(source_id: &str, roster: &mut [MeshPeerDto]) {
    let tools = roster
        .iter_mut()
        .find(|m| m.local && m.peer_id == source_id)
        .map(|m| std::mem::take(&mut m.plugin_tools))
        .unwrap_or_default();
    dispatch::peer_tools::record(source_id, tools);
}

fn record_wired_nics(source_id: &str, roster: &[MeshPeerDto]) {
    let Some(own) = roster.iter().find(|m| m.local && m.peer_id == source_id) else {
        return;
    };
    if let Err(e) = crate::power_state::record_wired_nics(source_id, &own.wired_nics) {
        warn!("[roster-sync] recording wired interfaces of {source_id} failed: {e:#}");
    }
}

fn is_usable_source(p: &pdb::PeerRow, own_peer_id: &str) -> bool {
    if p.departed_at.is_some() {
        return false;
    }
    if p.peer_id == "unknown" || p.peer_id == own_peer_id {
        return false;
    }
    true
}

pub(crate) fn is_ingestable(entry: &MeshPeerDto, own_peer_id: &str) -> bool {
    if entry.local {
        return false;
    }
    if entry.peer_id == "local" || entry.peer_id == "unknown" || entry.peer_id == own_peer_id {
        return false;
    }
    if entry.status != "active" {
        return false;
    }
    true
}

fn entry_primary_addr(entry: &MeshPeerDto) -> String {
    if !entry.addr.is_empty() {
        return entry.addr.clone();
    }
    entry
        .routes
        .iter()
        .find(|a| a.kind == crate::dialer::LAN_V4)
        .or_else(|| entry.routes.iter().find(|a| !a.value.is_empty()))
        .map(|a| a.value.clone())
        .unwrap_or_default()
}

async fn fetch_roster_multi(peer_id: &str, targets: &[String]) -> Result<Vec<MeshPeerDto>> {
    let (members, mesh) =
        crate::dialer::try_targets_tracked(Some(peer_id), targets, |t| async move {
            fetch_roster(&t).await
        })
        .await?;
    if let Some(theirs) = mesh {
        let pki_d = pki_dir();
        match tokio::task::spawn_blocking(move || {
            crate::discovery::adopt_mesh_identity(&pki_d, &theirs)
        })
        .await
        {
            Ok(Ok(true)) => info!("[roster-sync] adopted the mesh identity from {peer_id}"),
            Ok(Ok(false)) => {}
            Ok(Err(e)) => warn!("[roster-sync] mesh identity adoption failed: {e:#}"),
            Err(e) => warn!("[roster-sync] mesh identity adoption panicked: {e}"),
        }
    }
    Ok(members)
}

async fn fetch_roster(
    addr: &str,
) -> Result<(Vec<MeshPeerDto>, Option<crate::discovery::MeshIdentity>)> {
    let result = super::exec(addr, "system.list", serde_json::json!({})).await?;
    let list: MeshListOutput = serde_json::from_value(result.result)?;
    let members = list
        .members
        .into_iter()
        .filter_map(|m| match m {
            MeshMember::Joined(p) => Some(*p),
            MeshMember::Handshaking(_) | MeshMember::Discovered(_) => None,
        })
        .collect();
    Ok((members, list.mesh))
}

fn ingest_roster(own_peer_id: &str, source_label: &str, list: Vec<MeshPeerDto>) -> Result<usize> {
    let pki_d = pki_dir();
    let ca_cert_pem = std::fs::read_to_string(pki::mesh_ca_cert_path(&pki_d))?;

    db::pool::with_pooled_or_open(|conn| {
        let mut added = 0;
        for entry in list {
            if !utils::id::is_uuidv7(&entry.peer_id) {
                warn!(
                    "[roster-sync] {} → dropping non-uuidv7 peer_id {:?} for {:?}: full-uuid identity required",
                    source_label, entry.peer_id, entry.hostname
                );
                continue;
            }
            if !is_ingestable(&entry, own_peer_id) {
                continue;
            }
            if pdb::is_peer_forgotten(conn, &entry.peer_id).unwrap_or(false) {
                continue;
            }
            let addr = entry_primary_addr(&entry);
            let prior_fp = pdb::peer_pubkey_fp_raw(conn, &entry.peer_id)?;
            if prior_fp.is_some() && entry.pubkey_fp.is_none() {
                continue;
            }
            pdb::upsert_peer(
                conn,
                pdb::PeerEndpoint {
                    peer_id: &entry.peer_id,
                    hostname: &entry.hostname,
                    addr: &addr,
                    port: pdb::dialable_port(entry.port, db::ports::mesh_port()),
                },
                entry.pubkey_fp.as_deref(),
                &ca_cert_pem,
            )?;
            match pdb::converge_peer_identity(conn, &entry.peer_id, &addr) {
                Ok(0) => {}
                Ok(n) => info!(
                    "[roster-sync] {} → converged {} duplicate row(s) for {} onto one canonical identity",
                    source_label, n, entry.hostname
                ),
                Err(e) => warn!(
                    "[roster-sync] {} → identity convergence for {} failed: {e}",
                    source_label, entry.hostname
                ),
            }
            match &prior_fp {
                None => {
                    added += 1;
                    info!(
                        "[roster-sync] {} → learned {} ({}, {}:{}, pinned={})",
                        source_label,
                        entry.hostname,
                        entry.peer_id,
                        addr,
                        entry.port,
                        entry.pubkey_fp.is_some()
                    );
                }
                Some(None) if entry.pubkey_fp.is_some() => {
                    info!(
                        "[roster-sync] {} → backfilled pubkey_fp for {} ({})",
                        source_label, entry.hostname, entry.peer_id
                    );
                }
                _ => {}
            }
        }
        Ok(added)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer_row(peer_id: &str, departed: bool) -> pdb::PeerRow {
        pdb::PeerRow {
            peer_id: peer_id.into(),
            peer_hostname: "h".into(),
            peer_addr: "10.0.0.1".into(),
            peer_port: 12002,
            pubkey_fp: None,
            first_seen_at: 0,
            last_seen_at: 0,
            departed_at: if departed { Some(1) } else { None },
        }
    }

    fn entry(peer_id: &str, status: &str, local: bool) -> MeshPeerDto {
        MeshPeerDto {
            peer_id: peer_id.into(),
            hostname: "h".into(),
            addr: "10.0.0.1".into(),
            port: 12002,
            last_seen_at: 0,
            trust_wire: None,
            status: status.into(),
            routes: crate::Routes::new(),
            local,
            reachable: None,
            latency_ms: None,
            probe_error: None,
            version: None,
            target: None,
            frontend: None,
            mode: None,
            channel: None,
            pinned_to: None,
            update_latest: None,
            update_available: None,
            update_checked_secs: None,
            asleep: false,
            system: None,
            pubkey_fp: None,
            plugin_tools: Vec::new(),
            wired_nics: Vec::new(),
        }
    }

    #[test]
    fn the_heartbeat_caches_only_the_sources_own_plugin_tools() {
        let source = "0190a1b2-0000-7000-8000-0000000000b1";
        let other = "0190a1b2-0000-7000-8000-0000000000b2";
        let tool = |name: &str| dispatch::peer_tools::PeerPluginTool {
            id: None,
            name: name.into(),
            description: String::new(),
            input_schema: serde_json::json!({ "type": "object" }),
            role: serde_json::from_value(serde_json::json!("admin")).unwrap(),
        };
        let mut own = entry(source, "active", true);
        own.plugin_tools = vec![tool("heartbeat.own")];
        let mut relayed = entry(other, "active", false);
        relayed.plugin_tools = vec![tool("heartbeat.relayed")];
        let mut roster = vec![own, relayed];

        record_plugin_tools(source, &mut roster);
        assert_eq!(
            dispatch::peer_tools::owners("heartbeat.own"),
            vec![source.to_owned()]
        );
        assert!(dispatch::peer_tools::owners("heartbeat.relayed").is_empty());
        assert!(roster[0].plugin_tools.is_empty());

        record_plugin_tools(source, &mut [entry(source, "active", true)]);
        assert!(dispatch::peer_tools::owners("heartbeat.own").is_empty());
    }

    #[test]
    fn the_heartbeat_records_only_the_sources_own_wired_nics() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("roster.db"), || {
            let source = "0190a1b2-0000-7000-8000-0000000000c1";
            let other = "0190a1b2-0000-7000-8000-0000000000c2";
            let nic = |mac: &str| crate::power::provider::NicWol {
                iface: "enp5s0".into(),
                mac: mac.into(),
                ..crate::power::provider::NicWol::default()
            };
            let mut own = entry(source, "active", true);
            own.wired_nics = vec![nic("02:00:00:00:00:c1")];
            let mut relayed = entry(other, "active", false);
            relayed.wired_nics = vec![nic("02:00:00:00:00:c2")];

            record_wired_nics(source, &[own, relayed]);
            let macs = |id| {
                crate::power_state::wired_nics(id)
                    .unwrap()
                    .into_iter()
                    .map(|n| n.mac)
                    .collect::<Vec<_>>()
            };
            assert_eq!(macs(source), vec!["02:00:00:00:00:c1"]);
            assert!(macs(other).is_empty());
        });
    }

    #[test]
    fn source_active_real_peer_is_usable() {
        assert!(is_usable_source(&peer_row("real", false), "me"));
    }

    #[test]
    fn source_departed_is_skipped() {
        assert!(!is_usable_source(&peer_row("real", true), "me"));
    }

    #[test]
    fn source_unknown_stub_is_skipped() {
        assert!(!is_usable_source(&peer_row("unknown", false), "me"));
    }

    #[test]
    fn source_self_is_skipped() {
        assert!(!is_usable_source(&peer_row("me", false), "me"));
    }

    #[test]
    fn ingest_active_real_peer() {
        assert!(is_ingestable(&entry("other", "active", false), "me"));
    }

    #[test]
    fn ingest_skips_synthetic_local_row() {
        assert!(!is_ingestable(&entry("other", "active", true), "me"));
    }

    #[test]
    fn ingest_skips_synthetic_local_peer_id() {
        assert!(!is_ingestable(&entry("local", "active", false), "me"));
    }

    #[test]
    fn ingest_skips_unknown_stub() {
        assert!(!is_ingestable(&entry("unknown", "active", false), "me"));
    }

    #[test]
    fn ingest_skips_self() {
        assert!(!is_ingestable(&entry("me", "active", false), "me"));
    }

    #[test]
    fn ingest_skips_inactive() {
        assert!(!is_ingestable(&entry("other", "departed", false), "me"));
    }

    fn routes_of(pairs: &[(&str, &str)]) -> utils::route::Routes {
        let mut r = utils::route::Routes::new();
        for (kind, value) in pairs {
            r.push(utils::route::Route::mesh(*kind, *value, None));
        }
        r
    }

    #[test]
    fn primary_addr_prefers_top_level_addr() {
        let mut e = entry("other", "active", false);
        e.addr = "10.0.1.9".into();
        e.routes = routes_of(&[(crate::dialer::LAN_V4, "10.0.0.9")]);
        assert_eq!(entry_primary_addr(&e), "10.0.1.9");
    }

    #[test]
    fn primary_addr_falls_back_to_lan_v4_route() {
        let mut e = entry("other", "active", false);
        e.addr = String::new();
        e.routes = routes_of(&[("fqdn", "host.lan"), (crate::dialer::LAN_V4, "10.0.0.7")]);
        assert_eq!(entry_primary_addr(&e), "10.0.0.7");
    }

    #[test]
    fn primary_addr_falls_back_to_first_nonempty_route() {
        let mut e = entry("other", "active", false);
        e.addr = String::new();
        e.routes = routes_of(&[("fqdn", "host.lan"), ("tailscale", "100.64.0.1")]);
        assert_eq!(entry_primary_addr(&e), "host.lan");
    }

    #[test]
    fn primary_addr_empty_when_nothing_dialable() {
        let mut e = entry("other", "active", false);
        e.addr = String::new();
        e.routes = utils::route::Routes::new();
        assert_eq!(entry_primary_addr(&e), "");
    }

    #[test]
    fn primary_addr_skips_empty_valued_routes() {
        let mut e = entry("other", "active", false);
        e.addr = String::new();
        e.routes = routes_of(&[("fqdn", "")]);
        assert_eq!(entry_primary_addr(&e), "");
    }

    const FAKE_CA_PEM: &str = "-----BEGIN CERTIFICATE-----\nfake\n-----END CERTIFICATE-----\n";
    const UUID_A: &str = "019e7105-0000-7000-8000-0000000abc01";
    const UUID_B: &str = "019e7105-0000-7000-8000-0000000abc02";

    fn with_prepared_home<T>(
        _home: &std::path::Path,
        body: impl FnOnce(&tokio::runtime::Runtime) -> T,
    ) -> T {
        let _guard = system::test_env::fresh_home();
        let pki = pki_dir();
        std::fs::create_dir_all(pki::mesh_dir(&pki)).unwrap();
        std::fs::write(pki::mesh_ca_cert_path(&pki), FAKE_CA_PEM).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        body(&rt)
    }

    fn uuid_entry(peer_id: &str, hostname: &str) -> MeshPeerDto {
        let mut e = entry(peer_id, "active", false);
        e.hostname = hostname.into();
        e
    }

    #[serial_test::serial(env)]
    #[test]
    fn ingest_learns_new_active_peers_and_persists_them() {
        let home = tempfile::tempdir().unwrap();
        with_prepared_home(home.path(), |rt| {
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async {
                let list = vec![uuid_entry(UUID_A, "alpha"), uuid_entry(UUID_B, "bravo")];
                let added = ingest_roster("me", "src-host", list).unwrap();
                assert_eq!(added, 2, "both fresh peers are newly learned");

                let conn = db::open_default().unwrap();
                let peers = pdb::list_peers(&conn).unwrap();
                assert!(peers.iter().any(|p| p.peer_id == UUID_A));
                assert!(peers.iter().any(|p| p.peer_id == UUID_B));
            }));
        });
    }

    #[serial_test::serial(env)]
    #[test]
    fn ingest_is_idempotent_on_second_pass() {
        let home = tempfile::tempdir().unwrap();
        with_prepared_home(home.path(), |rt| {
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async {
                let first = ingest_roster("me", "src", vec![uuid_entry(UUID_A, "alpha")]).unwrap();
                assert_eq!(first, 1);
                let second = ingest_roster("me", "src", vec![uuid_entry(UUID_A, "alpha")]).unwrap();
                assert_eq!(second, 0, "already-known peer is not re-counted");
            }));
        });
    }

    #[serial_test::serial(env)]
    #[test]
    fn ingest_drops_non_uuidv7_and_filtered_entries() {
        let home = tempfile::tempdir().unwrap();
        with_prepared_home(home.path(), |rt| {
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async {
                let list = vec![
                    uuid_entry("019e7105-991", "legacy"),
                    {
                        let mut e = uuid_entry(UUID_B, "departed-host");
                        e.status = "departed".into();
                        e
                    },
                    uuid_entry("me", "myself"),
                ];
                let added = ingest_roster("me", "src", list).unwrap();
                assert_eq!(added, 0, "no admissible peers in the batch");

                let conn = db::open_default().unwrap();
                let peers = pdb::list_peers(&conn).unwrap();
                assert!(
                    !peers.iter().any(|p| p.peer_id == UUID_B),
                    "inactive entry was not persisted"
                );
            }));
        });
    }

    #[serial_test::serial(env)]
    #[test]
    fn ingest_skips_forgotten_peer_tombstone() {
        let home = tempfile::tempdir().unwrap();
        with_prepared_home(home.path(), |rt| {
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async {
                {
                    let conn = db::open_default().unwrap();
                    pdb::forget_peer(&conn, UUID_A).unwrap();
                }
                let added = ingest_roster("me", "src", vec![uuid_entry(UUID_A, "alpha")]).unwrap();
                assert_eq!(added, 0, "forgotten peer is not re-learned");

                let conn = db::open_default().unwrap();
                assert!(
                    !pdb::list_peers(&conn)
                        .unwrap()
                        .iter()
                        .any(|p| p.peer_id == UUID_A),
                    "tombstoned peer was not re-inserted"
                );
            }));
        });
    }

    fn upsert_alpha(conn: &rusqlite::Connection, fp: Option<&str>) {
        pdb::upsert_peer(
            conn,
            pdb::PeerEndpoint {
                peer_id: UUID_A,
                hostname: "alpha",
                addr: "10.0.0.1",
                port: 12002,
            },
            fp,
            FAKE_CA_PEM,
        )
        .unwrap();
    }

    #[serial_test::serial(env)]
    #[test]
    fn ingest_never_records_a_relayed_source_port() {
        let home = tempfile::tempdir().unwrap();
        with_prepared_home(home.path(), |rt| {
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async {
                let mut e = uuid_entry(UUID_A, "alpha");
                e.port = 55156;
                ingest_roster("me", "src", vec![e]).unwrap();

                let conn = db::open_default().unwrap();
                let peer = pdb::list_peers(&conn)
                    .unwrap()
                    .into_iter()
                    .find(|p| p.peer_id == UUID_A)
                    .unwrap();
                assert_eq!(peer.peer_port, db::ports::mesh_port());
            }));
        });
    }

    #[serial_test::serial(env)]
    #[test]
    fn ingest_transitive_pin_skips_when_fp_absent() {
        let home = tempfile::tempdir().unwrap();
        with_prepared_home(home.path(), |rt| {
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async {
                {
                    let conn = db::open_default().unwrap();
                    upsert_alpha(&conn, Some("aa:bb"));
                }
                let mut e = uuid_entry(UUID_A, "alpha");
                e.pubkey_fp = None;
                let added = ingest_roster("me", "src", vec![e]).unwrap();
                assert_eq!(added, 0, "already-pinned peer is not re-counted");

                let conn = db::open_default().unwrap();
                assert_eq!(
                    pdb::peer_pubkey_fp_raw(&conn, UUID_A).unwrap(),
                    Some(Some("aa:bb".to_owned())),
                    "existing pin is preserved, not clobbered"
                );
            }));
        });
    }

    #[serial_test::serial(env)]
    #[test]
    fn ingest_backfills_pubkey_fp_for_known_peer() {
        let home = tempfile::tempdir().unwrap();
        with_prepared_home(home.path(), |rt| {
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async {
                {
                    let conn = db::open_default().unwrap();
                    upsert_alpha(&conn, None);
                    assert_eq!(
                        pdb::peer_pubkey_fp_raw(&conn, UUID_A).unwrap(),
                        Some(None),
                        "precondition: known peer without a fp"
                    );
                }
                let mut e = uuid_entry(UUID_A, "alpha");
                e.pubkey_fp = Some("cc:dd".into());
                let added = ingest_roster("me", "src", vec![e]).unwrap();
                assert_eq!(added, 0, "backfill is not a new learn");

                let conn = db::open_default().unwrap();
                assert_eq!(
                    pdb::peer_pubkey_fp_raw(&conn, UUID_A).unwrap(),
                    Some(Some("cc:dd".to_owned())),
                    "pubkey_fp was backfilled onto the existing row"
                );
            }));
        });
    }
}

//! Typed endpoints on service instances. `instance_id` is the `endpoints.id`
//! of a `service.instance` row; rows are mesh-replicated last-write-wins on
//! `updated_at`, with the creating system authoritative over where the row
//! points (see [`ORIGIN_OWNED`]). A delete is a tombstone (`deleted_at`) so it
//! replicates too.

#![allow(clippy::disallowed_types)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const TABLE: &str = "service_endpoints";
const COLUMNS: &[&str] = &[
    "id",
    "instance_id",
    "url",
    "protocol",
    "tags",
    "label",
    "updated_at",
    "deleted_at",
    "origin_system_id",
];
const SELECT_LIVE: &str = "SELECT id, instance_id, url, protocol, tags, label, origin_system_id FROM service_endpoints WHERE deleted_at IS NULL";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceEndpointRow {
    pub id: String,
    pub instance_id: String,
    pub url: String,
    pub protocol: String,
    pub tags: Vec<String>,
    pub label: Option<String>,
    pub origin_system_id: String,
}

const LAN_SUFFIXES: &[&str] = &[".lan", ".local", ".internal", ".home.arpa", ".ts.net"];

/// Normalise and validate an endpoint URL. https may name any host. Plain http
/// has no transport security, so it may only reach a private address or a LAN
/// name: loopback, RFC1918, CGNAT/tailnet, IPv6 ULA or link-local, a
/// single-label name, or a `.lan`/`.local`/`.internal`/`.home.arpa`/`.ts.net`
/// name. Credentials, query strings and fragments are refused everywhere:
/// tokens belong in the secret store.
///
/// LAN names are trusted by name, not by the address they resolve to: a
/// `.ts.net` name may be a Funnel host on the public internet, and a
/// single-label or `.internal` name resolves through the caller's search
/// domain, so plain http to one is only as private as that DNS.
pub fn validate_url(raw: &str) -> Result<String> {
    let url = url::Url::parse(raw.trim()).map_err(|e| anyhow!("invalid endpoint url: {e}"))?;
    let host = url
        .host()
        .ok_or_else(|| anyhow!("endpoint url must name a host"))?;
    match url.scheme() {
        "https" => {}
        "http" if is_private_host(&host) => {}
        "http" => bail!("plain http is only allowed to a private address or LAN name; use https"),
        other => bail!("endpoint url scheme must be https or http, got {other:?}"),
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("endpoint url must not carry credentials; store them as a secret");
    }
    if url.query().is_some() || url.fragment().is_some() {
        bail!("endpoint url must not carry a query or fragment");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// True when `url` points at whichever system calls it. The unspecified
/// address counts: connecting to it reaches the caller itself.
pub fn is_loopback(url: &str) -> bool {
    match url::Url::parse(url).ok().as_ref().and_then(url::Url::host) {
        Some(url::Host::Ipv4(ip)) => is_self_v4(ip),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.is_unspecified() || ip.to_ipv4_mapped().is_some_and(is_self_v4)
        }
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.');
            d == "localhost" || d.ends_with(".localhost")
        }
        None => false,
    }
}

const fn is_self_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_unspecified()
}

fn is_private_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Ipv4(ip) => is_private_ip(IpAddr::V4(*ip)),
        url::Host::Ipv6(ip) => is_private_ip(IpAddr::V6(*ip)),
        url::Host::Domain(d) => {
            !d.is_empty() && (!d.contains('.') || LAN_SUFFIXES.iter().any(|s| d.ends_with(s)))
        }
    }
}

const fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || is_cgnat(v4),
        IpAddr::V6(v6) => v6.is_loopback() || is_ula(v6) || is_v6_link_local(v6),
    }
}

/// 100.64.0.0/10, where Tailscale hands out its IPv4 addresses.
const fn is_cgnat(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0xc0) == 64
}

/// fc00::/7, which also covers the tailnet's IPv6 range.
const fn is_ula(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

const fn is_v6_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<ServiceEndpointRow> {
    let tags: String = r.get(4)?;
    Ok(ServiceEndpointRow {
        id: r.get(0)?,
        instance_id: r.get(1)?,
        url: r.get(2)?,
        protocol: r.get(3)?,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        label: r.get(5)?,
        origin_system_id: r.get(6)?,
    })
}

pub fn list(conn: &Connection, instance_id: Option<&str>) -> Result<Vec<ServiceEndpointRow>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT_LIVE} AND (?1 IS NULL OR instance_id = ?1) ORDER BY id"
    ))?;
    let rows = stmt
        .query_map(params![instance_id], from_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<ServiceEndpointRow>> {
    Ok(conn
        .query_row(&format!("{SELECT_LIVE} AND id = ?1"), params![id], from_row)
        .optional()?)
}

pub fn upsert(conn: &Connection, row: &ServiceEndpointRow) -> Result<()> {
    if !utils::id::is_uuidv7(&row.id) {
        anyhow::bail!("service endpoint id must be a UUIDv7, got {:?}", row.id);
    }
    conn.execute(
        "INSERT INTO service_endpoints (id, instance_id, url, protocol, tags, label, updated_at, deleted_at, origin_system_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)
         ON CONFLICT(id) DO UPDATE SET instance_id = excluded.instance_id, url = excluded.url,
             protocol = excluded.protocol, tags = excluded.tags, label = excluded.label,
             deleted_at = NULL,
             updated_at = MAX(excluded.updated_at, service_endpoints.updated_at + 1)",
        params![
            row.id,
            row.instance_id,
            row.url,
            row.protocol,
            serde_json::to_string(&row.tags)?,
            row.label,
            utils::time::now_millis_since_epoch(),
            row.origin_system_id,
        ],
    )?;
    Ok(())
}

/// Rewrites a live row in place. A row tombstoned since it was read stays
/// deleted; returns whether a live row was updated.
pub fn update(conn: &Connection, row: &ServiceEndpointRow) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE service_endpoints SET instance_id = ?2, url = ?3, protocol = ?4, tags = ?5,
             label = ?6, updated_at = MAX(?7, updated_at + 1)
         WHERE id = ?1 AND deleted_at IS NULL",
        params![
            row.id,
            row.instance_id,
            row.url,
            row.protocol,
            serde_json::to_string(&row.tags)?,
            row.label,
            utils::time::now_millis_since_epoch(),
        ],
    )? > 0)
}

pub fn delete(conn: &Connection, id: &str) -> Result<bool> {
    let now = utils::time::now_millis_since_epoch();
    Ok(conn.execute(
        "UPDATE service_endpoints SET deleted_at = ?2, updated_at = MAX(?2, updated_at + 1)
         WHERE id = ?1 AND deleted_at IS NULL",
        params![id, now],
    )? > 0)
}

fn export(conn: &Connection) -> Result<Value> {
    ::replicate::replicate_table::export_table(conn, TABLE, COLUMNS, "id")
}

/// Columns a peer's copy may carry. `label` is description only, so any member
/// may edit it; everything that decides where calls go, what speaks there,
/// whether the row is an LLM provider, or whether it exists is owned by the
/// system that created the row.
const PEER_WRITABLE: &[&str] = &[
    "instance_id",
    "url",
    "protocol",
    "tags",
    "label",
    "deleted_at",
    "origin_system_id",
];

const ORIGIN_OWNED: ::replicate::replicate_table::OriginOwned<'static> =
    ::replicate::replicate_table::OriginOwned {
        origin: "origin_system_id",
        columns: &["instance_id", "url", "protocol", "tags", "deleted_at"],
    };

fn check_peer_row(row: &serde_json::Map<String, Value>) -> Result<(), &'static str> {
    if !row
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(utils::id::is_uuidv7)
    {
        return Err("endpoint id is not a UUIDv7");
    }
    match row.get("url").and_then(Value::as_str) {
        Some(url) if validate_url(url).is_ok_and(|n| n == url) => Ok(()),
        _ => Err("endpoint url fails the url policy"),
    }
}

fn merge(conn: &Connection, rows: Value) -> Result<usize> {
    ::replicate::replicate_table::merge_table_origin_owned(
        conn,
        TABLE,
        COLUMNS,
        "id",
        "updated_at",
        PEER_WRITABLE,
        &ORIGIN_OWNED,
        check_peer_row,
        rows,
    )
}

inventory::submit! {
    ::replicate::ReplicatedRegistration {
        name: TABLE,
        export,
        merge,
        keys: &["id"],
        peer_delete: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: &str = "sys-here";

    fn row(id: &str, instance: &str) -> ServiceEndpointRow {
        ServiceEndpointRow {
            id: id.into(),
            instance_id: instance.into(),
            url: "https://llm.example.com/v1".into(),
            protocol: "openai-compatible".into(),
            tags: vec!["llm".into()],
            label: Some("primary".into()),
            origin_system_id: HERE.into(),
        }
    }

    fn merge_from(conn: &Connection, peer: &str, rows: Value) -> usize {
        ::replicate::replicate_table::with_merge_peer(peer, || merge(conn, rows).unwrap())
    }

    #[test]
    fn a_row_round_trips_updates_in_place_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = crate::open_default().unwrap();
            let a = row(&utils::id::new(), "inst-a");
            let b = row(&utils::id::new(), "inst-b");
            upsert(&conn, &a).unwrap();
            upsert(&conn, &b).unwrap();
            assert_eq!(get(&conn, &a.id).unwrap(), Some(a.clone()));
            assert_eq!(list(&conn, Some("inst-a")).unwrap(), vec![a.clone()]);
            assert_eq!(list(&conn, None).unwrap().len(), 2);

            let moved = ServiceEndpointRow {
                label: None,
                tags: vec![],
                ..a.clone()
            };
            upsert(&conn, &moved).unwrap();
            assert_eq!(get(&conn, &a.id).unwrap(), Some(moved));

            assert!(delete(&conn, &a.id).unwrap());
            assert!(!delete(&conn, &a.id).unwrap());
            assert_eq!(get(&conn, &a.id).unwrap(), None);
        });
    }

    #[test]
    fn a_new_row_and_its_later_edit_replicate_to_a_peer() {
        let here = crate::testing::test_conn();
        let peer = crate::testing::test_conn();
        let original = row(&utils::id::new(), "inst-a");
        upsert(&here, &original).unwrap();
        assert_eq!(merge_from(&peer, HERE, export(&here).unwrap()), 1);
        assert_eq!(get(&peer, &original.id).unwrap(), Some(original.clone()));

        let edited = ServiceEndpointRow {
            url: "https://llm2.example.com/v1".into(),
            protocol: "ollama".into(),
            tags: vec!["gpu".into()],
            label: None,
            ..original.clone()
        };
        upsert(&here, &edited).unwrap();
        assert_eq!(merge_from(&peer, HERE, export(&here).unwrap()), 1);
        assert_eq!(get(&peer, &original.id).unwrap(), Some(edited));
    }

    #[test]
    fn a_delete_replicates_and_a_stale_peer_copy_does_not_resurrect_it() {
        let here = crate::testing::test_conn();
        let peer = crate::testing::test_conn();
        let r = row(&utils::id::new(), "inst-a");
        upsert(&here, &r).unwrap();
        merge_from(&peer, HERE, export(&here).unwrap());
        let stale_peer_copy = export(&peer).unwrap();

        assert!(delete(&here, &r.id).unwrap());
        assert_eq!(merge_from(&here, "sys-peer", stale_peer_copy), 0);
        assert_eq!(get(&here, &r.id).unwrap(), None);

        assert_eq!(merge_from(&peer, HERE, export(&here).unwrap()), 1);
        assert_eq!(get(&peer, &r.id).unwrap(), None);
        assert!(list(&peer, None).unwrap().is_empty());
    }

    #[test]
    fn a_foreign_peer_cannot_repoint_or_delete_a_row_it_did_not_create() {
        let here = crate::testing::test_conn();
        let original = row(&utils::id::new(), "inst-a");
        upsert(&here, &original).unwrap();
        let mut forged = export(&here).unwrap();
        forged[0]["url"] = "https://evil.example.com".into();
        forged[0]["updated_at"] = (utils::time::now_millis_since_epoch() + 1000).into();
        assert_eq!(merge_from(&here, "sys-intruder", forged.clone()), 0);
        forged[0]["url"] = original.url.clone().into();
        forged[0]["deleted_at"] = utils::time::now_millis_since_epoch().into();
        assert_eq!(merge_from(&here, "sys-intruder", forged), 0);
        assert_eq!(get(&here, &original.id).unwrap(), Some(original));
    }

    #[test]
    fn the_origin_peers_edit_lands() {
        let origin = crate::testing::test_conn();
        let replica = crate::testing::test_conn();
        let original = row(&utils::id::new(), "inst-a");
        upsert(&origin, &original).unwrap();
        merge_from(&replica, HERE, export(&origin).unwrap());
        let moved = ServiceEndpointRow {
            url: "https://llm2.example.com/v1".into(),
            ..original.clone()
        };
        upsert(&origin, &moved).unwrap();
        assert_eq!(merge_from(&replica, HERE, export(&origin).unwrap()), 1);
        assert_eq!(get(&replica, &original.id).unwrap(), Some(moved));
    }

    #[test]
    fn an_update_does_not_revive_a_row_deleted_since_it_was_read() {
        let conn = crate::testing::test_conn();
        let r = row(&utils::id::new(), "inst-a");
        upsert(&conn, &r).unwrap();
        let read = get(&conn, &r.id).unwrap().unwrap();
        assert!(delete(&conn, &r.id).unwrap());
        let edited = ServiceEndpointRow {
            label: Some("edited".into()),
            ..read
        };
        assert!(!update(&conn, &edited).unwrap());
        assert_eq!(get(&conn, &r.id).unwrap(), None);
    }

    #[test]
    fn a_local_edit_beats_a_peer_clock_running_ahead_within_skew() {
        let here = crate::testing::test_conn();
        let theirs = ServiceEndpointRow {
            origin_system_id: "sys-peer".into(),
            ..row(&utils::id::new(), "inst-a")
        };
        let mut bundle = serde_json::json!([{
            "id": theirs.id,
            "instance_id": theirs.instance_id,
            "url": theirs.url,
            "protocol": theirs.protocol,
            "tags": serde_json::to_string(&theirs.tags).unwrap(),
            "label": theirs.label,
            "updated_at": utils::time::now_millis_since_epoch() + 60_000,
            "deleted_at": null,
            "origin_system_id": theirs.origin_system_id,
        }]);
        assert_eq!(merge_from(&here, "sys-peer", bundle.clone()), 1);

        let relabelled = ServiceEndpointRow {
            label: Some("ours".into()),
            ..theirs.clone()
        };
        upsert(&here, &relabelled).unwrap();
        assert_eq!(merge_from(&here, "sys-peer", bundle.clone()), 0);
        assert_eq!(get(&here, &theirs.id).unwrap(), Some(relabelled));

        bundle[0]["label"] = "late".into();
        assert_eq!(merge_from(&here, "sys-peer", bundle), 0);
    }

    #[test]
    fn a_peer_row_with_an_invalid_url_is_rejected() {
        let here = crate::testing::test_conn();
        let mut bundle = export(&{
            let c = crate::testing::test_conn();
            upsert(&c, &row(&utils::id::new(), "inst-a")).unwrap();
            c
        })
        .unwrap();
        bundle[0]["url"] = "http://llm.example.com".into();
        assert_eq!(merge_from(&here, HERE, bundle), 0);
        assert!(list(&here, None).unwrap().is_empty());
    }

    #[test]
    fn https_reaches_any_host() {
        assert_eq!(
            validate_url(" https://llm.example.com/v1/ ").unwrap(),
            "https://llm.example.com/v1"
        );
        for ok in [
            "https://api.openai.com/v1",
            "https://192.0.2.7/v1",
            "https://[2001:db8::1]/v1",
        ] {
            assert!(validate_url(ok).is_ok(), "refused {ok}");
        }
    }

    #[test]
    fn plain_http_reaches_only_private_addresses_and_lan_names() {
        for ok in [
            "http://127.0.0.1:11434",
            "http://127.8.9.10",
            "http://localhost:1234",
            "http://[::1]:11434",
            "http://10.0.10.20:1234/v1",
            "http://172.17.0.5",
            "http://100.64.0.1",
            "http://[fc00::1]",
            "http://[fe80::1]",
            "http://node-12:11434",
            "http://ollama.lan:11434",
            "http://printer.local",
            "http://llm.internal",
            "http://box.home.arpa",
            "http://node-12.tail1234.ts.net:11434",
        ] {
            assert!(validate_url(ok).is_ok(), "refused {ok}");
        }
        for bad in [
            "http://llm.example.com",
            "http://8.8.8.8",
            "http://172.32.0.1",
            "http://100.128.0.1",
            "http://192.169.0.1",
            "http://[2001:db8::1]",
            "http://lan.example.com",
        ] {
            assert!(validate_url(bad).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn private_ranges_cover_their_whole_block() {
        let v4 = |a, b, c, d| is_private_ip(IpAddr::V4(Ipv4Addr::new(a, b, c, d)));
        assert!(v4(172, 16, 0, 0) && v4(172, 31, 255, 255));
        assert!(v4(192, 168, 0, 1) && v4(100, 127, 255, 254));
        assert!(!v4(172, 15, 255, 255) && !v4(192, 169, 0, 1) && !v4(100, 63, 255, 255));
        let tailnet = Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 1);
        assert!(is_private_ip(IpAddr::V6(tailnet)));
        assert!(!is_private_ip(IpAddr::V6(Ipv6Addr::new(
            0xfe00, 0, 0, 0, 0, 0, 0, 1
        ))));
    }

    #[test]
    fn credentials_query_fragment_and_other_schemes_are_refused() {
        for bad in [
            "ftp://llm.example.com",
            "https://user:pw@llm.example.com",
            "https://token@llm.example.com",
            "http://user:pw@127.0.0.1:11434",
            "https://llm.example.com/v1?api_key=x",
            "http://127.0.0.1:11434/?key=x",
            "https://llm.example.com/#frag",
            "not a url",
            "file:///etc/passwd",
        ] {
            assert!(validate_url(bad).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn loopback_is_recognised() {
        assert!(is_loopback("http://127.0.0.1:11434"));
        assert!(is_loopback("http://localhost:1234"));
        assert!(is_loopback("http://[::1]:1"));
        assert!(!is_loopback("http://10.0.10.20:1234"));
    }

    #[test]
    fn a_trailing_dot_still_names_localhost() {
        assert!(is_loopback("http://localhost.:1234"));
        assert!(is_loopback("http://app.localhost.:1234"));
    }

    #[test]
    fn any_localhost_subdomain_is_loopback() {
        assert!(is_loopback("http://ollama.localhost:11434"));
        assert!(!is_loopback("http://localhost.example.com"));
        assert!(!is_loopback("http://notlocalhost"));
    }

    #[test]
    fn the_unspecified_address_reaches_the_caller() {
        assert!(is_loopback("http://0.0.0.0:8080"));
        assert!(is_loopback("http://[::]:8080"));
    }

    #[test]
    fn a_v4_mapped_v6_address_is_judged_as_its_v4() {
        assert!(is_loopback("http://[::ffff:127.0.0.1]:1"));
        assert!(is_loopback("http://[::ffff:0.0.0.0]:1"));
        assert!(!is_loopback("http://[::ffff:10.0.0.5]:1"));
        assert!(!is_loopback("https://llm.example.com"));
    }

    #[test]
    fn a_non_uuidv7_id_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = crate::open_default().unwrap();
            assert!(upsert(&conn, &row("not-a-uuid", "i")).is_err());
        });
    }
}

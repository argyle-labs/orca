use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Result, anyhow, bail};
use rusqlite::Connection;
use rusqlite::types::Value;

use crate::consistent::{Consistent, WriteOutcome};
use crate::table::Json;

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(
        crate = ::orca,
        table = "service_endpoints",
        mutable = "instance_id,url,protocol,tags,label",
        verify = origin_stays,
        admit = well_formed,
    )
)]
#[derive(orca::SqlRow)]
#[sql(table = "service_endpoints", key = "id")]
pub struct ServiceEndpointRow {
    pub id: String,
    pub instance_id: String,
    pub url: String,
    pub protocol: String,
    pub tags: Json<Vec<String>>,
    pub label: Option<String>,
    pub origin_system_id: String,
}

const LAN_SUFFIXES: &[&str] = &[".lan", ".local", ".internal", ".home.arpa", ".ts.net"];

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

const fn is_cgnat(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0xc0) == 64
}

const fn is_ula(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

const fn is_v6_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

fn well_formed(_: &Connection, row: &ServiceEndpointRow) -> Result<(), String> {
    if !utils::id::is_uuidv7(&row.id) {
        return Err(format!("id {} is not a UUIDv7", row.id));
    }
    match validate_url(&row.url) {
        Ok(url) if url == row.url => Ok(()),
        Ok(url) => Err(format!("url {} is not canonical (want {url})", row.url)),
        Err(e) => Err(format!("url {} is invalid: {e}", row.url)),
    }
}

fn origin_stays(
    _: &Connection,
    before: Option<&ServiceEndpointRow>,
    row: Option<&ServiceEndpointRow>,
) -> bool {
    match (before, row) {
        (Some(before), Some(row)) => before.origin_system_id == row.origin_system_id,
        _ => true,
    }
}

fn by_id(mut rows: Vec<ServiceEndpointRow>) -> Vec<ServiceEndpointRow> {
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    rows
}

pub fn list(instance_id: Option<&str>) -> Result<Vec<ServiceEndpointRow>> {
    let rows = match instance_id {
        Some(instance) => Consistent::<ServiceEndpointRow>::matching(&[(
            "instance_id",
            Value::Text(instance.to_owned()),
        )])?,
        None => Consistent::<ServiceEndpointRow>::all()?,
    };
    Ok(by_id(rows))
}

pub fn get(id: &str) -> Result<Option<ServiceEndpointRow>> {
    Consistent::<ServiceEndpointRow>::get(id)
}

pub fn insert(row: &ServiceEndpointRow) -> Result<()> {
    if !utils::id::is_uuidv7(&row.id) {
        bail!("service endpoint id must be a UUIDv7, got {:?}", row.id);
    }
    Consistent::<ServiceEndpointRow>::insert(row)?.require("service endpoint")
}

pub fn update(row: &ServiceEndpointRow) -> Result<bool> {
    if get(&row.id)?.is_none() {
        return Ok(false);
    }
    changed(
        Consistent::<ServiceEndpointRow>::upsert(row)?,
        "service endpoint",
    )
}

pub fn delete(id: &str) -> Result<bool> {
    changed(
        Consistent::<ServiceEndpointRow>::delete(id)?,
        "service endpoint delete",
    )
}

fn changed(outcome: WriteOutcome, what: &str) -> Result<bool> {
    match outcome {
        WriteOutcome::Missing => Ok(false),
        WriteOutcome::Applied | WriteOutcome::Conflict | WriteOutcome::Rejected => {
            outcome.require(what).map(|()| true)
        }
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
            tags: Json(vec!["llm".into()]),
            label: Some("primary".into()),
            origin_system_id: HERE.into(),
        }
    }

    fn with_store(f: impl FnOnce()) {
        crate::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("t.db"), || {
            crate::open_default().unwrap();
            f();
        });
    }

    #[test]
    fn a_row_round_trips_updates_in_place_and_deletes() {
        with_store(|| {
            let a = row(&utils::id::new(), "inst-a");
            let b = row(&utils::id::new(), "inst-b");
            insert(&a).unwrap();
            insert(&b).unwrap();
            assert_eq!(get(&a.id).unwrap(), Some(a.clone()));
            assert_eq!(list(Some("inst-a")).unwrap(), vec![a.clone()]);
            assert_eq!(list(None).unwrap().len(), 2);

            let moved = ServiceEndpointRow {
                label: None,
                tags: Json(vec![]),
                ..a.clone()
            };
            assert!(update(&moved).unwrap());
            assert_eq!(get(&a.id).unwrap(), Some(moved));

            assert!(delete(&a.id).unwrap());
            assert!(!delete(&a.id).unwrap());
            assert_eq!(get(&a.id).unwrap(), None);
        });
    }

    #[test]
    fn an_update_does_not_revive_a_deleted_row() {
        with_store(|| {
            let r = row(&utils::id::new(), "inst-a");
            insert(&r).unwrap();
            let read = get(&r.id).unwrap().unwrap();
            assert!(delete(&r.id).unwrap());
            let edited = ServiceEndpointRow {
                label: Some("edited".into()),
                ..read
            };
            assert!(!update(&edited).unwrap());
            assert_eq!(get(&r.id).unwrap(), None);
        });
    }

    #[test]
    fn the_origin_of_a_row_never_changes() {
        with_store(|| {
            let original = row(&utils::id::new(), "inst-a");
            insert(&original).unwrap();
            let seized = ServiceEndpointRow {
                origin_system_id: "sys-intruder".into(),
                url: "https://evil.example.com".into(),
                ..original.clone()
            };
            assert_eq!(
                Consistent::<ServiceEndpointRow>::upsert(&seized).unwrap(),
                WriteOutcome::Rejected
            );
            assert_eq!(get(&original.id).unwrap(), Some(original));
        });
    }

    #[test]
    fn a_row_with_an_invalid_url_or_id_is_refused() {
        with_store(|| {
            let plain_http = ServiceEndpointRow {
                url: "http://llm.example.com".into(),
                ..row(&utils::id::new(), "inst-a")
            };
            assert!(Consistent::<ServiceEndpointRow>::insert(&plain_http).is_err());
            assert!(insert(&row("not-a-uuid", "i")).is_err());
            assert!(list(None).unwrap().is_empty());
        });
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
}

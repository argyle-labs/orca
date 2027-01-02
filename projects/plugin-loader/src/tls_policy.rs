use anyhow::{Result, anyhow, bail};
use db::consistent::Consistent;
use db::endpoints::{EndpointRecord, EndpointRecordColumn};
use db::table::Where;
use net::http::redact_url;
use utils::route::Route;

pub(crate) struct Target {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

pub(crate) fn target(url: &str) -> Result<Target> {
    let parsed = url::Url::parse(url).map_err(|e| anyhow!("bad URL '{}': {e}", redact_url(url)))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("'{}' has no host", redact_url(url)))?
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| anyhow!("'{}' has no port", redact_url(url)))?;
    Ok(Target {
        scheme: parsed.scheme().to_owned(),
        host,
        port,
    })
}

pub(crate) fn effective_insecure(principal: &str, url: &str, requested: bool) -> Result<bool> {
    if !requested {
        return Ok(false);
    }
    let marked = marked_insecure(principal, url)?;
    if !marked {
        bail!(
            "plugin '{principal}' may not skip TLS verification for '{}': no admin-marked insecure endpoint matches it",
            redact_url(url)
        );
    }
    Ok(true)
}

fn tls_family(scheme: &str) -> Option<bool> {
    match scheme {
        "https" | "wss" => Some(true),
        "http" | "ws" => Some(false),
        _ => None,
    }
}

fn route_matches(r: &Route, t: &Target) -> bool {
    let Some(family) = tls_family(&t.scheme) else {
        return false;
    };
    let Some(route_family) = r.scheme.as_deref().and_then(tls_family) else {
        return false;
    };
    let route_port = r.port.unwrap_or(if route_family { 443 } else { 80 });
    r.enabled
        && route_family == family
        && route_port == t.port
        && r.value
            .trim_matches(['[', ']'])
            .eq_ignore_ascii_case(&t.host)
}

pub(crate) fn marked_insecure(provider: &str, url: &str) -> Result<bool> {
    let t = target(url)?;
    let endpoints = Consistent::<EndpointRecord>::matching(
        &Where::<EndpointRecord>::new().is(EndpointRecordColumn::Provider, provider)?,
    )?;
    Ok(endpoints
        .iter()
        .filter(|e| e.enabled && e.insecure == Some(true))
        .any(|e| {
            serde_json::from_str::<Vec<Route>>(&e.routes)
                .unwrap_or_default()
                .iter()
                .any(|r| route_matches(r, &t))
        }))
}

#[cfg(test)]
pub(crate) fn endpoint(provider: &str, routes: &str, insecure: bool) -> EndpointRecord {
    EndpointRecord {
        id: provider.to_owned(),
        provider: provider.to_owned(),
        name: "n".to_owned(),
        routes: routes.to_owned(),
        enabled: true,
        auth_principal: None,
        insecure: Some(insecure),
        created_at: None,
        updated_at: None,
        config: "{}".to_owned(),
    }
}

#[cfg(test)]
pub(crate) fn with_endpoints<R>(rows: &[EndpointRecord], f: impl FnOnce() -> R) -> R {
    let db = tempfile::NamedTempFile::new().unwrap();
    db::consistent::testing::solo();
    db::with_thread_db_path(db.path(), || {
        for row in rows {
            Consistent::<EndpointRecord>::insert(row).unwrap();
        }
        f()
    })
}

#[cfg(test)]
pub(crate) fn change_endpoint(provider: &str, change: impl FnOnce(&mut EndpointRecord)) {
    let mut row = Consistent::<EndpointRecord>::get(provider)
        .unwrap()
        .unwrap();
    change(&mut row);
    Consistent::<EndpointRecord>::update(&row).unwrap();
}

#[cfg(test)]
pub(crate) fn with_marked<R>(principal: &str, routes: &str, f: impl FnOnce() -> R) -> R {
    with_endpoints(&[endpoint(principal, routes, true)], f)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: &str = r#"[{"kind":"lan_v4","scheme":"https","value":"10.0.0.9","port":8006}]"#;

    fn with(row: EndpointRecord, checks: impl FnOnce()) {
        with_endpoints(&[row], checks);
    }

    fn allows(provider: &str, url: &str) -> bool {
        marked_insecure(provider, url).unwrap()
    }

    #[test]
    fn matches_an_admin_marked_route() {
        with(endpoint("pve", ROUTES, true), || {
            assert!(allows("pve", "https://10.0.0.9:8006/api2/json"));
            assert!(allows("pve", "wss://10.0.0.9:8006/ws"));
            assert!(!allows("pve", "http://10.0.0.9:8006/"));
            assert!(!allows("pve", "ws://10.0.0.9:8006/"));
            assert!(!allows("other", "https://10.0.0.9:8006/"));
            assert!(!allows("pve", "https://10.0.0.10:8006/"));
            assert!(!allows("pve", "https://10.0.0.9:9000/"));
            assert!(!allows("pve", "https://10.0.0.9@evil.test:8006/"));
        });
    }

    #[test]
    fn refuses_unmarked_or_disabled_endpoints() {
        with(endpoint("pve", ROUTES, false), || {
            assert!(!allows("pve", "https://10.0.0.9:8006/"));
        });
        with(
            EndpointRecord {
                enabled: false,
                ..endpoint("pve", ROUTES, true)
            },
            || {
                assert!(!allows("pve", "https://10.0.0.9:8006/"));
            },
        );
    }

    #[test]
    fn portless_route_defaults_to_its_scheme_port() {
        with(
            endpoint(
                "svc",
                r#"[{"kind":"fqdn","scheme":"https","value":"Svc.Lan"}]"#,
                true,
            ),
            || {
                assert!(allows("svc", "https://svc.lan/"));
                assert!(allows("svc", "wss://svc.lan:443/"));
                assert!(!allows("svc", "https://svc.lan:5001/"));
            },
        );
        with(
            endpoint(
                "svc",
                r#"[{"kind":"fqdn","scheme":"https","value":"svc.lan","port":443}]"#,
                true,
            ),
            || {
                assert!(allows("svc", "https://svc.lan/"));
            },
        );
    }

    #[test]
    fn ipv6_literal_route_matches_bracketed_url() {
        with(
            endpoint(
                "pve",
                r#"[{"kind":"lan_v6","scheme":"https","value":"::1","port":8006}]"#,
                true,
            ),
            || {
                assert!(allows("pve", "https://[::1]:8006/"));
                assert!(!allows("pve", "https://[::2]:8006/"));
            },
        );
    }

    #[test]
    fn disabled_route_in_enabled_endpoint_is_ignored() {
        with(
            endpoint(
                "pve",
                r#"[{"kind":"lan_v4","scheme":"https","value":"10.0.0.9","port":8006,"enabled":false}]"#,
                true,
            ),
            || assert!(!allows("pve", "https://10.0.0.9:8006/")),
        );
    }

    #[test]
    fn strict_request_needs_no_endpoint() {
        assert!(!effective_insecure("nobody", "https://10.0.0.1/", false).unwrap());
    }
}

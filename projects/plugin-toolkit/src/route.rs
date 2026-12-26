//! Endpoint reachability resolution over the shared [`Route`] type.
//!
//! The [`Route`] type itself lives in `utils` (the dependency-free leaf) so the
//! mesh and every plugin share ONE type. This module re-exports it and adds the
//! plugin-facing bits: the `--route` clap parser and the reachability resolver
//! with last-good caching.
//!
//! An endpoint may be reachable by several independent paths (LAN `IP:port`,
//! IPv6, Tailscale, an FQDN via reverse proxy). **No machine is assumed to have
//! any particular path.** The resolver tries each enabled [`Route`] in registered
//! order and uses whichever answers first. This is the single connection-fallback
//! primitive every `endpoint_resource!` plugin inherits — `routes` is a built-in
//! column on every endpoint. See [[feedback-self-healing-is-mandatory]].

pub use ::deploy_target::publish::RoutesPublish;
pub use ::utils::route::{Route, Routes};

#[cfg(any(feature = "http", feature = "delegated-http"))]
use anyhow::Result;

pub fn parse_route(s: &str) -> Result<Route, String> {
    let s = s.trim();
    if s.starts_with('{') {
        return serde_json::from_str::<Route>(s).map_err(|e| format!("invalid route JSON: {e}"));
    }
    let (kind, url) = s
        .split_once('=')
        .filter(|(k, u)| !k.trim().is_empty() && !u.trim().is_empty())
        .ok_or_else(|| {
            format!("expected `kind=scheme://value[:port]` or a JSON object, got `{s}`")
        })?;
    let UrlParts {
        scheme,
        host: value,
        port,
        path,
    } = split_url(url.trim())
        .ok_or_else(|| format!("route `{}` is not `scheme://value[:port]`", url.trim()))?;
    Ok(Route {
        path,
        ..Route::new(kind.trim(), scheme, value, port)
    })
}

/// Split `scheme://value[:port][/export]` into its parts. Bare-IPv6 authorities
/// must be bracketed (`http://[fd00::1]:80`). Returns `None` if there is no
/// `scheme://`. The export path (the `/…` after the authority) is captured as a
/// first-class [`Route::path`] — for an NFS/SMB source it IS the export
/// (`nfs://host:2049/mnt/user/data` → `path = "/mnt/user/data"`), which
/// [`crate::route`]'s `source_of_route` renders back to `host:/export`. Any
/// `?query`/`#fragment` is dropped. [`Route::base_url`] stays path-free — its
/// callers append their own suffix.
struct UrlParts {
    scheme: String,
    host: String,
    port: Option<u16>,
    path: Option<String>,
}

fn split_url(url: &str) -> Option<UrlParts> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() || rest.is_empty() {
        return None;
    }
    // Split the authority from the export path, dropping any query/fragment.
    let (authority, tail) = rest
        .find(['/', '?', '#'])
        .map_or((rest, ""), |i| rest.split_at(i));
    // The export path is the leading-`/` portion before any `?`/`#`; a bare
    // authority (no `/…`) has no path.
    let path = tail.strip_prefix('/').map(|_| {
        let p = tail.split(['?', '#']).next().unwrap_or(tail);
        p.to_owned()
    });
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // Bracketed IPv6: `[fd00::1]` or `[fd00::1]:80`.
        let (h, tail) = stripped.split_once(']')?;
        let port = tail.strip_prefix(':').and_then(|p| p.parse().ok());
        (h.to_owned(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        // Only treat trailing `:NNNN` as a port when it parses; otherwise the
        // colon belongs to a bare (unbracketed) IPv6 literal.
        p.parse::<u16>().map_or_else(
            |_| (authority.to_owned(), None),
            |port| (h.to_owned(), Some(port)),
        )
    } else {
        (authority.to_owned(), None)
    };
    Some(UrlParts {
        scheme: scheme.to_owned(),
        host,
        port,
        path,
    })
}

#[cfg(feature = "http")]
async fn probe(url: &str, insecure: bool) -> bool {
    ::net::route_probe::probe_http(url, insecure).await
}

#[cfg(all(feature = "delegated-http", not(feature = "http")))]
fn probe_client(insecure: bool) -> Option<&'static crate::reqwest::Client> {
    static SECURE: std::sync::OnceLock<crate::reqwest::Client> = std::sync::OnceLock::new();
    static INSECURE: std::sync::OnceLock<crate::reqwest::Client> = std::sync::OnceLock::new();
    let cell = if insecure { &INSECURE } else { &SECURE };
    if let Some(client) = cell.get() {
        return Some(client);
    }
    let client = crate::reqwest::ClientBuilder::new()
        .danger_accept_invalid_certs(insecure)
        .build()
        .ok()?;
    Some(cell.get_or_init(|| client))
}

#[cfg(all(feature = "delegated-http", not(feature = "http")))]
async fn probe(url: &str, insecure: bool) -> bool {
    let Some(client) = probe_client(insecure) else {
        return false;
    };
    let Ok(request) = client.get(url).build() else {
        return false;
    };
    client.execute(request).await.is_ok()
}

#[cfg(any(feature = "http", feature = "delegated-http"))]
pub async fn resolve_reachable(key: &str, routes: &[Route], insecure: bool) -> Result<String> {
    ::utils::route::resolve_reachable(
        key,
        routes,
        |url| async move { probe(&url, insecure).await },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(feature = "delegated-http", not(feature = "http")))]
    #[test]
    fn probe_client_is_cached_per_insecure_flag() {
        let (secure, insecure) = (probe_client(false), probe_client(true));
        assert!(secure.is_some() && insecure.is_some());
        assert!(
            secure
                .zip(probe_client(false))
                .is_some_and(|(a, b)| std::ptr::eq(a, b))
        );
        assert!(
            insecure
                .zip(probe_client(true))
                .is_some_and(|(a, b)| std::ptr::eq(a, b))
        );
        assert!(
            secure
                .zip(insecure)
                .is_some_and(|(a, b)| !std::ptr::eq(a, b))
        );
    }

    #[test]
    fn parse_shorthand() {
        let r = parse_route("lan_v4=http://10.0.0.15:8989").unwrap();
        assert_eq!(r.kind, "lan_v4");
        assert_eq!(r.scheme.as_deref(), Some("http"));
        assert_eq!(r.value, "10.0.0.15");
        assert_eq!(r.port, Some(8989));
        assert!(r.enabled);
    }

    #[test]
    fn parse_shorthand_no_port() {
        let r = parse_route("fqdn=https://sonarr.example.com").unwrap();
        assert_eq!(r.scheme.as_deref(), Some("https"));
        assert_eq!(r.value, "sonarr.example.com");
        assert_eq!(r.port, None);
    }

    #[test]
    fn parse_shorthand_ipv6() {
        let r = parse_route("lan_v6=http://[fd00::1]:80").unwrap();
        assert_eq!(r.value, "fd00::1");
        assert_eq!(r.port, Some(80));
    }

    #[test]
    fn parse_shorthand_captures_nfs_export_path() {
        // A structured/shorthand NFS route must NOT lose its export path — it is
        // first-class for a mount source (source_of_route renders host:/export).
        let r = parse_route("lan_v4=nfs://10.0.0.10:2049/mnt/user/data").unwrap();
        assert_eq!(r.value, "10.0.0.10");
        assert_eq!(r.port, Some(2049));
        assert_eq!(r.path.as_deref(), Some("/mnt/user/data"));
        // base_url stays path-free — callers append their own suffix.
        assert_eq!(r.base_url().as_deref(), Some("nfs://10.0.0.10:2049"));
    }

    #[test]
    fn parse_shorthand_no_path_leaves_path_none() {
        let r = parse_route("lan_v4=nfs://10.0.0.10:2049").unwrap();
        assert_eq!(r.path, None);
        // A trailing bare slash is an empty export, not a path.
        let root = parse_route("lan_v4=nfs://10.0.0.10:2049/").unwrap();
        assert_eq!(root.path.as_deref(), Some("/"));
    }

    #[test]
    fn parse_shorthand_drops_query_and_fragment_from_path() {
        let r = parse_route("fqdn=https://host.example.com/base?x=1#frag").unwrap();
        assert_eq!(r.value, "host.example.com");
        assert_eq!(r.path.as_deref(), Some("/base"));
    }

    #[test]
    fn parse_json_preserves_path() {
        let r = parse_route(
            r#"{"kind":"lan_v4","scheme":"nfs","value":"10.0.0.10","port":2049,"path":"/mnt/user/data"}"#,
        )
        .unwrap();
        assert_eq!(r.value, "10.0.0.10");
        assert_eq!(r.path.as_deref(), Some("/mnt/user/data"));
    }

    #[test]
    fn parse_json() {
        let r = parse_route(
            r#"{"kind":"fqdn","scheme":"https","value":"x.example.com","enabled":false}"#,
        )
        .unwrap();
        assert_eq!(r.kind, "fqdn");
        assert!(!r.enabled);
    }

    #[test]
    fn parse_rejects_garbage() {
        assert!(parse_route("nope").is_err());
        assert!(parse_route("lan=notaurl").is_err());
        assert!(parse_route("=http://x").is_err());
    }

    #[cfg(feature = "http")]
    #[tokio::test]
    async fn no_enabled_routes_errors() {
        let routes = vec![Route {
            enabled: false,
            ..Route::new("lan_v4", "http", "127.0.0.1", Some(1))
        }];
        assert!(resolve_reachable("k", &routes, false).await.is_err());
    }

    #[cfg(feature = "http")]
    #[tokio::test]
    async fn first_reachable_wins() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let UrlParts {
            scheme,
            host: value,
            port,
            ..
        } = split_url(&server.uri()).unwrap();
        let routes = vec![
            Route::new("lan_v4", "http", "127.0.0.1", Some(1)),
            Route::new("fqdn", scheme, value, port),
        ];
        let url = resolve_reachable("fallthrough", &routes, false)
            .await
            .unwrap();
        assert_eq!(url, server.uri());
    }
}

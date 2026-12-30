#[cfg(feature = "tools")]
pub use ::contract::route::{
    RealizeOutcome, RealizeTarget, RouteCapabilities, RouteError, RouteRealizer,
};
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
    let (authority, tail) = rest
        .find(['/', '?', '#'])
        .map_or((rest, ""), |i| rest.split_at(i));
    let path = tail.strip_prefix('/').map(|_| {
        let p = tail.split(['?', '#']).next().unwrap_or(tail);
        p.to_owned()
    });
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let (h, tail) = stripped.split_once(']')?;
        let port = tail.strip_prefix(':').and_then(|p| p.parse().ok());
        (h.to_owned(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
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

#[cfg(any(feature = "http", feature = "delegated-http"))]
async fn probe(url: &str, insecure: bool) -> bool {
    #[cfg(feature = "http")]
    {
        ::net::route_probe::probe_http(url, insecure).await
    }
    #[cfg(not(feature = "http"))]
    {
        let Some(client) = probe_client(insecure) else {
            return false;
        };
        let Ok(request) = client.get(url).build() else {
            return false;
        };
        client.execute(request).await.is_ok()
    }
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
        let r = parse_route("lan_v4=nfs://10.0.0.10:2049/mnt/user/data").unwrap();
        assert_eq!(r.value, "10.0.0.10");
        assert_eq!(r.port, Some(2049));
        assert_eq!(r.path.as_deref(), Some("/mnt/user/data"));
        assert_eq!(r.base_url().as_deref(), Some("nfs://10.0.0.10:2049"));
    }

    #[test]
    fn parse_shorthand_no_path_leaves_path_none() {
        let r = parse_route("lan_v4=nfs://10.0.0.10:2049").unwrap();
        assert_eq!(r.path, None);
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

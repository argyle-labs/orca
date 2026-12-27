use auth::throttle::{CheckOutcome, InviteThrottle};
use axum::{
    Extension, Json,
    extract::ConnectInfo,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use mesh::discovery::DiscoveryAnswer;
use std::net::{IpAddr, SocketAddr};

use super::auth_routes::{AuthErrorResponse, too_many_requests};
use super::middleware::AuthIdentity;

const PER_CLIENT_REQUESTS: usize = 120;
const GLOBAL_REQUESTS: usize = 1_000_000;

static REQUESTS: std::sync::LazyLock<InviteThrottle> =
    std::sync::LazyLock::new(|| InviteThrottle::with_limits(PER_CLIENT_REQUESTS, GLOBAL_REQUESTS));

fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscoveryScope {
    Full,
    Public,
}

#[derive(Debug, Clone, Copy)]
struct Arrival {
    client: auth::client_addr::ClientIp,
    public_host: bool,
    authenticated: bool,
}

fn scope(a: Arrival) -> DiscoveryScope {
    if a.authenticated || (!a.public_host && is_private(a.client.ip)) {
        DiscoveryScope::Full
    } else {
        DiscoveryScope::Public
    }
}

#[utoipa::path(
    get,
    path = "/api/discovery",
    operation_id = "discoveryGet",
    responses(
        (status = 200, description = "LAN, loopback, tailnet and authenticated callers get the signed statement: a member signs `payload` with its mesh leaf key and `proof` chains it to the mesh CA (`mesh_fp`); an unjoined instance signs with the bootstrap key behind `pubkey_fp`. Other callers, and any request to a public name, get only the mesh identity, the API version and the endpoint they arrived on", body = DiscoveryAnswer),
        (status = 429, description = "Rate limited", body = AuthErrorResponse),
        (status = 503, description = "Discovery facts are not computed yet", body = AuthErrorResponse),
    ),
    tag = "discovery"
)]
pub async fn discovery(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    ident: Option<Extension<AuthIdentity>>,
    headers: HeaderMap,
) -> Response {
    let xff: Vec<String> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    let trusted = db::pool::Db::process()
        .read_async(|conn| Ok(auth::client_addr::TrustedProxies::load(conn)))
        .await
        .unwrap_or_default();
    let client = auth::client_addr::client_ip(peer.ip(), xff.iter().map(String::as_str), &trusted);
    let key = auth::client_addr::throttle_key(client.ip);
    if let CheckOutcome::Throttled { retry_after_secs } = REQUESTS.failure(&key) {
        return too_many_requests("too many discovery requests", retry_after_secs);
    }
    let Some(signed) = mesh::discovery::current() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(AuthErrorResponse {
                error: "discovery facts are not computed yet".into(),
            }),
        )
            .into_response();
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let public_host = host.is_some_and(|h| signed.is_public_host(h));
    let answer = match scope(Arrival {
        client,
        public_host,
        authenticated: ident.is_some(),
    }) {
        DiscoveryScope::Full => DiscoveryAnswer::Full(Box::new(signed.as_ref().clone())),
        DiscoveryScope::Public => DiscoveryAnswer::Public(signed.public_view(host)),
    };
    Json(answer).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_ip(ip: &str) -> Arrival {
        Arrival {
            client: auth::client_addr::ClientIp {
                ip: ip.parse().unwrap(),
                via_trusted_proxy: false,
            },
            public_host: false,
            authenticated: false,
        }
    }

    #[test]
    fn lan_loopback_and_tailnet_callers_get_the_full_list() {
        for ip in [
            "127.0.0.1",
            "10.0.1.4",
            "10.0.0.2",
            "100.64.0.9",
            "fd00::1",
            "fe80::1",
            "::1",
        ] {
            assert_eq!(scope(from_ip(ip)), DiscoveryScope::Full, "{ip}");
        }
    }

    #[test]
    fn internet_callers_and_public_names_get_the_public_view() {
        assert_eq!(scope(from_ip("203.0.113.9")), DiscoveryScope::Public);
        assert_eq!(
            scope(Arrival {
                public_host: true,
                ..from_ip("10.0.1.4")
            }),
            DiscoveryScope::Public
        );
        assert_eq!(
            scope(Arrival {
                public_host: true,
                authenticated: true,
                ..from_ip("203.0.113.9")
            }),
            DiscoveryScope::Full
        );
    }
}

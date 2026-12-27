use auth::throttle::{CheckOutcome, InviteThrottle};
use axum::{
    Json,
    extract::ConnectInfo,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use std::net::SocketAddr;

use super::auth_routes::{AuthErrorResponse, too_many_requests};

const PER_CLIENT_REQUESTS: usize = 120;
const GLOBAL_REQUESTS: usize = 4096;

static REQUESTS: std::sync::LazyLock<InviteThrottle> =
    std::sync::LazyLock::new(|| InviteThrottle::with_limits(PER_CLIENT_REQUESTS, GLOBAL_REQUESTS));

#[utoipa::path(
    get,
    path = "/api/discovery",
    operation_id = "discoveryGet",
    responses(
        (status = 200, description = "This instance's discovery facts. A mesh member signs `payload` with its mesh leaf key; `proof` chains that key to the mesh CA whose fingerprint is `mesh_fp`", body = mesh::discovery::SignedDiscovery),
        (status = 429, description = "Rate limited", body = AuthErrorResponse),
        (status = 503, description = "Discovery facts are not computed yet", body = AuthErrorResponse),
    ),
    tag = "discovery"
)]
pub async fn discovery(ConnectInfo(peer): ConnectInfo<SocketAddr>) -> Response {
    if let CheckOutcome::Throttled { retry_after_secs } = REQUESTS.failure(&peer.ip().to_string()) {
        return too_many_requests("too many discovery requests", retry_after_secs);
    }
    mesh::discovery::current().map_or_else(
        || {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(AuthErrorResponse {
                    error: "discovery facts are not computed yet".into(),
                }),
            )
                .into_response()
        },
        |signed| Json(signed.as_ref().clone()).into_response(),
    )
}

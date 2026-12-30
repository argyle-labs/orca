use std::sync::Arc;

use axum::Extension;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, on};
use contract::ToolCtx;
use contract::resource::Method;
use tool_registry::resource::{RestRequest, RestRoute, openapi, rest_routes};

use crate::registry::{HttpCaller, UnboundCaller, http_caller_ctx};

#[derive(Clone)]
struct V1State {
    ctx: Arc<ToolCtx>,
}

#[derive(axum::extract::FromRequestParts)]
struct V1Request {
    caller: Option<Extension<contract::CallerIdentity>>,
    in_person: Option<Extension<contract::InPersonSession>>,
    unbound: Option<Extension<UnboundCaller>>,
    headers: HeaderMap,
    query: Query<Vec<(String, String)>>,
}

const fn filter(method: Method) -> axum::routing::MethodFilter {
    match method {
        Method::List | Method::Get => axum::routing::MethodFilter::GET,
        Method::Create => axum::routing::MethodFilter::POST,
        Method::Patch => axum::routing::MethodFilter::PATCH,
        Method::Delete => axum::routing::MethodFilter::DELETE,
    }
}

fn json_reply(status: StatusCode, body: Vec<u8>) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

fn error_reply(err: &anyhow::Error) -> Response {
    let (code, message) = err
        .chain()
        .find_map(|c| c.downcast_ref::<contract::OrcaError>())
        .map_or_else(
            || (contract::ErrorKind::Internal, err.to_string()),
            |oe| (oe.kind, oe.message.clone()),
        );
    let status =
        StatusCode::from_u16(code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = contract::api::Error {
        code,
        message,
        remediation: Vec::new(),
    };
    json_reply(status, serde_json::to_vec(&body).unwrap_or_default())
}

async fn serve(
    route: &'static RestRoute,
    state: V1State,
    id: Option<String>,
    request: V1Request,
    body: Bytes,
) -> Response {
    let correlation_id = request
        .headers
        .get("x-correlation-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let ctx = http_caller_ctx(
        &state.ctx,
        HttpCaller {
            caller: request.caller.map(|Extension(c)| c),
            in_person: request.in_person.is_some(),
            unbound: request.unbound.is_some(),
            correlation_id,
        },
    );
    let Query(query) = request.query;
    let call = RestRequest {
        id,
        query,
        body: body.to_vec(),
    };
    match (route.call)(call, &ctx, &crate::DISPATCHER).await {
        Ok(out) => json_reply(StatusCode::OK, out),
        Err(e) => error_reply(&e),
    }
}

fn method_router(route: &'static RestRoute) -> MethodRouter<V1State> {
    if route.item {
        on(
            filter(route.method),
            move |State(state): State<V1State>,
                  Path(id): Path<String>,
                  request: V1Request,
                  body: Bytes| serve(route, state, Some(id), request, body),
        )
    } else {
        on(
            filter(route.method),
            move |State(state): State<V1State>, request: V1Request, body: Bytes| {
                serve(route, state, None, request, body)
            },
        )
    }
}

async fn spec() -> Response {
    json_reply(
        StatusCode::OK,
        serde_json::to_vec(&openapi()).unwrap_or_default(),
    )
}

pub fn router(ctx: Arc<ToolCtx>) -> Router {
    let mut router: Router<V1State> = Router::new().route("/v1/openapi.json", get(spec));
    let mut paths: std::collections::BTreeMap<&'static str, MethodRouter<V1State>> =
        std::collections::BTreeMap::new();
    for route in rest_routes() {
        let merged = paths
            .remove(route.path)
            .map_or_else(|| method_router(route), |m| m.merge(method_router(route)));
        paths.insert(route.path, merged);
    }
    for (path, methods) in paths {
        router = router.route(path, methods);
    }
    router.with_state(V1State { ctx })
}

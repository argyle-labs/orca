use std::sync::Arc;

use axum::Extension;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{FromRequest, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, on};
use contract::ToolCtx;
use contract::resource::Method;
use contract::transport::{CallerTransport, ReplyHeaders};
use schemars::Schema;
use tool_registry::resource::{
    ERROR_COMPONENT, FrameSink, OpenApiDocument, OpenApiOperation, OpenApiResponse, OpenApiTag,
    RestRequest, RestRoute, RestWatch, WATCH_FIELD, WatchCaller, error_responses, openapi,
    reference, rest_routes, security,
};

use crate::registry::{HttpCaller, UnboundCaller, http_caller_ctx};

pub type WatchUpgrade = fn(Parts, WatchCall) -> utils::BoxFuture<'static, Response>;

pub type Reauthenticate =
    fn(HeaderMap) -> utils::BoxFuture<'static, Option<contract::CallerIdentity>>;

#[derive(Clone)]
struct V1State {
    ctx: Arc<ToolCtx>,
    upgrade: WatchUpgrade,
    reauthenticate: Reauthenticate,
}

#[derive(Debug)]
pub struct WatchCall {
    watch: RestWatch,
    caller: HttpWatchCaller,
    request: RestRequest,
    signed_in: bool,
}

impl WatchCall {
    pub async fn run(self, frames: &mut dyn FrameSink) -> anyhow::Result<()> {
        if !self.signed_in {
            return Err(session_ended());
        }
        (self.watch)(self.request, &self.caller, &crate::DISPATCHER, frames).await
    }

    #[must_use]
    pub fn role(&self) -> Option<String> {
        self.caller.ctx.caller().map(|caller| caller.role)
    }
}

fn session_ended() -> anyhow::Error {
    contract::OrcaError::unauthorized("the watching session is no longer valid")
        .with_code(contract::ErrorCode::AuthRequired)
        .into()
}

#[derive(Debug)]
struct HttpWatchCaller {
    ctx: ToolCtx,
    headers: HeaderMap,
    reauthenticate: Reauthenticate,
}

impl WatchCaller for HttpWatchCaller {
    fn current(&self) -> utils::BoxFuture<'_, anyhow::Result<ToolCtx>> {
        Box::pin(async move {
            let caller = (self.reauthenticate)(self.headers.clone())
                .await
                .ok_or_else(session_ended)?;
            let mut ctx = self.ctx.clone();
            ctx.set_verified_caller(Some(caller.clone()));
            ctx.set_caller(Some(caller));
            Ok(ctx)
        })
    }
}

async fn authorize_watch(
    route: &'static RestRoute,
    request: &RestRequest,
    ctx: &ToolCtx,
) -> anyhow::Result<()> {
    if ctx.verified_caller().is_none() {
        return Err(
            contract::OrcaError::forbidden("a watch needs a signed-in caller")
                .with_code(contract::ErrorCode::AuthForbidden)
                .into(),
        );
    }
    (route.call)(request.clone(), ctx, &crate::DISPATCHER)
        .await
        .map(drop)
}

#[derive(axum::extract::FromRequestParts)]
struct V1Request {
    caller: Option<Extension<contract::CallerIdentity>>,
    in_person: Option<Extension<contract::InPersonSession>>,
    unbound: Option<Extension<UnboundCaller>>,
    peer: Option<Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    tls: Option<Extension<contract::transport::TlsTransport>>,
    session: Option<Extension<contract::transport::CallerSession>>,
    headers: HeaderMap,
    query: Query<Vec<(String, String)>>,
}

const fn filter(method: Method) -> axum::routing::MethodFilter {
    match method {
        Method::List | Method::Get => axum::routing::MethodFilter::GET,
        Method::Create => axum::routing::MethodFilter::POST,
        Method::Patch | Method::BulkPatch => axum::routing::MethodFilter::PATCH,
        Method::Delete => axum::routing::MethodFilter::DELETE,
        Method::Upsert => axum::routing::MethodFilter::PUT,
    }
}

fn json_reply(status: StatusCode, body: Vec<u8>) -> Response {
    (
        status,
        [(
            header::CONTENT_TYPE,
            utils::mime::ContentType::Json.as_str(),
        )],
        body,
    )
        .into_response()
}

fn error_reply(err: &anyhow::Error, ctx: &ToolCtx) -> Response {
    let role = ctx.caller().map(|caller| caller.role);
    let body = contract::api::ApiError::from(err).for_role(role.as_deref());
    let status =
        StatusCode::from_u16(body.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_reply(status, serde_json::to_vec(&body).unwrap_or_default())
}

fn forwarded_for(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect()
}

fn request_ctx(
    state: &V1State,
    request: V1Request,
) -> (ToolCtx, Vec<(String, String)>, ReplyHeaders) {
    let correlation_id = request
        .headers
        .get("x-correlation-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let mut ctx = http_caller_ctx(
        &state.ctx,
        HttpCaller {
            caller: request.caller.map(|Extension(c)| c),
            in_person: request.in_person.is_some(),
            unbound: request.unbound.is_some(),
            correlation_id,
        },
    );
    let session_id = request.session.map(|Extension(s)| s.0);
    if let Some(session_id) = &session_id {
        let fresh = contract::transport::fresh_factors(session_id);
        ctx.set_step_up(fresh.step_up);
        ctx.set_second_factor(fresh.second_factor);
        ctx.register_service(fresh);
    }
    if let Some(Extension(axum::extract::ConnectInfo(peer))) = request.peer {
        ctx.register_service(CallerTransport {
            peer,
            tls: request.tls.is_some(),
            forwarded_for: forwarded_for(&request.headers),
            session_id,
            host: request
                .headers
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
        });
    }
    let reply = ReplyHeaders::default();
    ctx.register_service(reply.clone());
    let Query(query) = request.query;
    (ctx, query, reply)
}

fn with_reply_headers(mut reply: Response, headers: &ReplyHeaders) -> Response {
    for (name, value) in headers.take() {
        if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
            reply.headers_mut().append(name, value);
        }
    }
    reply
}

async fn serve(
    route: &'static RestRoute,
    state: V1State,
    id: Option<String>,
    request: V1Request,
    body: Bytes,
) -> Response {
    let (ctx, query, headers) = request_ctx(&state, request);
    let call = RestRequest {
        id,
        query,
        body: body.to_vec(),
    };
    let reply = match (route.call)(call, &ctx, &crate::DISPATCHER).await {
        Ok(out) => json_reply(StatusCode::OK, out),
        Err(e) => error_reply(&e, &ctx),
    };
    let mut reply = with_reply_headers(reply, &headers);
    if route.sensitive {
        reply.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
    }
    reply
}

#[must_use]
pub fn watching(query: &[(String, String)]) -> bool {
    query
        .iter()
        .any(|(key, value)| key == WATCH_FIELD && value == "true")
}

async fn serve_or_watch(
    route: &'static RestRoute,
    watch: RestWatch,
    id: Option<String>,
    state: V1State,
    request: axum::extract::Request,
) -> Response {
    let (mut parts, body) = request.into_parts();
    let v1 = match V1Request::from_request_parts(&mut parts, &state).await {
        Ok(v1) => v1,
        Err(rejection) => return rejection.into_response(),
    };
    if !watching(&v1.query.0) {
        let body = match Bytes::from_request(
            axum::extract::Request::from_parts(parts, body),
            &state,
        )
        .await
        {
            Ok(body) => body,
            Err(rejection) => return rejection.into_response(),
        };
        return serve(route, state, id, v1, body).await;
    }
    let headers = v1.headers.clone();
    let (ctx, mut query, _) = request_ctx(&state, v1);
    query.retain(|(key, _)| key != WATCH_FIELD);
    let request = RestRequest {
        id,
        query,
        body: Vec::new(),
    };
    let signed_in = ctx.caller().is_some();
    let can_be_told = headers.contains_key(header::UPGRADE);
    if (signed_in || !can_be_told)
        && let Err(e) = authorize_watch(route, &request, &ctx).await
    {
        return error_reply(&e, &ctx);
    }
    let call = WatchCall {
        watch,
        caller: HttpWatchCaller {
            ctx,
            headers,
            reauthenticate: state.reauthenticate,
        },
        request,
        signed_in,
    };
    (state.upgrade)(parts, call).await
}

fn method_router(route: &'static RestRoute) -> MethodRouter<V1State> {
    if let Some(watched) = route.watched() {
        let watch = watched.watch;
        if route.item {
            return on(
                filter(route.method),
                move |State(state): State<V1State>,
                      Path(id): Path<String>,
                      request: axum::extract::Request| {
                    serve_or_watch(route, watch, Some(id), state, request)
                },
            );
        }
        return on(
            filter(route.method),
            move |State(state): State<V1State>, request: axum::extract::Request| {
                serve_or_watch(route, watch, None, state, request)
            },
        );
    }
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

#[must_use]
pub fn document() -> OpenApiDocument {
    let mut document = openapi();
    let error = reference(ERROR_COMPONENT);
    document.tags.push(OpenApiTag {
        name: DECLARED_TAG.to_owned(),
        description: None,
        view: None,
    });
    for entry in crate::routes::entries().filter(|entry| entry.mount.documented()) {
        document
            .paths
            .entry(entry.path.to_owned())
            .or_default()
            .insert(
                entry.method.as_str().to_owned(),
                declared_operation(entry, &error),
            );
    }
    document
}

fn declared_operation(entry: &crate::routes::RouteEntry, error: &Schema) -> OpenApiOperation {
    let mut responses = error_responses(error);
    responses.insert(
        "default".to_owned(),
        OpenApiResponse {
            description: entry.name.to_owned(),
            content: std::collections::BTreeMap::new(),
        },
    );
    OpenApiOperation {
        operation_id: entry.name.to_owned(),
        summary: entry.name.to_owned(),
        description: entry.name.to_owned(),
        tags: vec![DECLARED_TAG.to_owned()],
        security: match entry.auth {
            crate::routes::RouteAuth::Public => Vec::new(),
            crate::routes::RouteAuth::Session | crate::routes::RouteAuth::Role(_) => security(),
        },
        parameters: Vec::new(),
        request_body: None,
        needs: tool_registry::Needs::default(),
        responses,
        sensitive: false,
        watch: false,
    }
}

const DECLARED_TAG: &str = "routes";

#[orca::route("/v1/openapi.json", auth = Session, mount = Rest, crate = crate)]
async fn spec() -> Response {
    json_reply(
        StatusCode::OK,
        serde_json::to_vec(&document()).unwrap_or_default(),
    )
}

pub fn router(
    ctx: Arc<ToolCtx>,
    upgrade: WatchUpgrade,
    reauthenticate: Reauthenticate,
) -> anyhow::Result<Router> {
    let resources =
        crate::routes::route_by_path(rest_routes().map(|route| (route.path, method_router(route))))
            .with_state(V1State {
                ctx,
                upgrade,
                reauthenticate,
            });
    let declared = crate::routes::router(
        crate::routes::RouteMount::Rest,
        &crate::routes::RouteStates::default(),
    )?;
    Ok(resources.merge(declared))
}

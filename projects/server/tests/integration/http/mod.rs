#![allow(clippy::disallowed_types)]

use axum::Router;
use axum::http::StatusCode;

use crate::common::{RawRequest, oneshot_with_headers};

pub(crate) async fn oneshot_json(
    router: Router,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<serde_json::Value>,
) -> anyhow::Result<(StatusCode, serde_json::Value)> {
    let (status, bytes) = oneshot_raw(router, method, path, bearer, body).await?;
    let json = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
    };
    Ok((status, json))
}

pub(crate) async fn oneshot_raw(
    router: Router,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<serde_json::Value>,
) -> anyhow::Result<(StatusCode, Vec<u8>)> {
    oneshot_with_headers(
        router,
        RawRequest {
            method,
            path,
            bearer,
            json_body: body.map(|json| json.to_string().into_bytes()),
            headers: &[],
        },
    )
    .await
}

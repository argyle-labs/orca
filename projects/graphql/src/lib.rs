//! Generic GraphQL client integration. The one place in the workspace that
//! speaks GraphQL transport — every consumer (specs/Shopify proxy, unraid,
//! future Sonarr/Radarr, etc.) calls through here so transport fixes land once
//! and propagate everywhere. Stateless: every call carries the endpoint,
//! headers, query, and variables. Composes with [`utils::http`] underneath.
//!
//! `serde_json::Value` is used throughout because GraphQL response envelopes
//! are schemaless at this transport layer — `data`, `errors`, `extensions`,
//! `path`, `locations` all have shapes that vary per-server and per-query.
#![allow(clippy::disallowed_types)]

#[cfg(feature = "introspection")]
pub mod introspection;
#[cfg(feature = "shopify")]
pub mod shopify_proxy;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use thiserror::Error;
#[cfg(feature = "http")]
use utils::http::{Client as HttpClient, HttpError};

/// Standard GraphQL response envelope: `data` + optional `errors`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphQlResponse {
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub errors: Vec<GraphQlError>,
    #[serde(default)]
    pub extensions: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphQlError {
    pub message: String,
    #[serde(default)]
    pub path: Option<Value>,
    #[serde(default)]
    pub locations: Option<Value>,
    #[serde(default)]
    pub extensions: Option<Value>,
}

#[derive(Debug, Error)]
pub enum GraphQlErrors {
    #[cfg(feature = "http")]
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("graphql transport: {0}")]
    Transport(String),
    #[error("graphql server returned errors: {summary}")]
    ServerErrors {
        summary: String,
        response: Box<GraphQlResponse>,
    },
}

#[cfg(feature = "http")]
#[derive(Clone, Default, Debug)]
pub struct Client {
    http: HttpClient,
}

#[cfg(feature = "http")]
impl Client {
    #[must_use]
    pub fn new() -> Self {
        Self {
            http: utils::http::shared().clone(),
        }
    }

    #[must_use]
    pub const fn with_http(http: HttpClient) -> Self {
        Self { http }
    }

    /// Execute a GraphQL query (or mutation — wire shape is identical).
    /// Returns the parsed envelope. If `errors[]` is non-empty, returns
    /// `GraphQlErrors::ServerErrors` so callers can choose to inspect or
    /// short-circuit.
    pub async fn query(&self, req: QueryRequest<'_>) -> Result<GraphQlResponse, GraphQlErrors> {
        let payload = req.payload();
        let mut builder = self.http.post(req.endpoint).json(payload);
        if let Some(h) = req.headers {
            builder = builder.headers(h.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        if req.insecure {
            builder = builder.insecure(true);
        }

        let resp = builder.send().await?;
        check_envelope(resp.json()?)
    }

    /// Execute a typed [`graphql_client::GraphQLQuery`] against `endpoint`,
    /// returning the typed `ResponseData`. This is the path callers should
    /// use whenever they have a codegen'd query (see
    /// [[feedback-no-serde-json-value]]) — the raw [`Self::query`] is kept
    /// for the schemaless introspection + shopify-proxy passthrough cases.
    pub async fn query_typed<Q>(
        &self,
        endpoint: &str,
        variables: Q::Variables,
        headers: Option<&HashMap<String, String>>,
        insecure: bool,
    ) -> Result<Q::ResponseData, GraphQlErrors>
    where
        Q: graphql_client::GraphQLQuery,
    {
        let body = Q::build_query(variables);
        let mut builder = self.http.post(endpoint).json(body);
        if let Some(h) = headers {
            builder = builder.headers(h.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        if insecure {
            builder = builder.insecure(true);
        }
        let resp = builder.send().await?;
        check_typed(resp.json()?)
    }

    /// Run the standard `__schema` introspection query.
    pub async fn introspect(
        &self,
        endpoint: &str,
        headers: Option<&HashMap<String, String>>,
        insecure: bool,
    ) -> Result<GraphQlResponse, GraphQlErrors> {
        self.query(QueryRequest {
            endpoint,
            query: INTROSPECTION_QUERY,
            variables: None,
            operation_name: Some("IntrospectionQuery"),
            headers,
            insecure,
        })
        .await
    }
}

pub fn check_envelope(envelope: GraphQlResponse) -> Result<GraphQlResponse, GraphQlErrors> {
    if !envelope.errors.is_empty() {
        let summary = envelope
            .errors
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(GraphQlErrors::ServerErrors {
            summary,
            response: Box::new(envelope),
        });
    }
    Ok(envelope)
}

pub fn check_typed<D>(envelope: graphql_client::Response<D>) -> Result<D, GraphQlErrors> {
    if let Some(errors) = envelope.errors.filter(|e| !e.is_empty()) {
        let summary = errors
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        let response = Box::new(GraphQlResponse {
            data: Value::default(),
            errors: errors
                .into_iter()
                .map(|e| GraphQlError {
                    message: e.message,
                    path: None,
                    locations: None,
                    extensions: None,
                })
                .collect(),
            extensions: None,
        });
        return Err(GraphQlErrors::ServerErrors { summary, response });
    }
    envelope.data.ok_or_else(missing_data)
}

#[cfg(feature = "http")]
fn missing_data() -> GraphQlErrors {
    GraphQlErrors::Http(HttpError::Decode("missing data field".into()))
}

#[cfg(not(feature = "http"))]
fn missing_data() -> GraphQlErrors {
    GraphQlErrors::Transport("missing data field".into())
}

#[derive(Debug, Clone)]
pub struct QueryRequest<'a> {
    pub endpoint: &'a str,
    pub query: &'a str,
    pub variables: Option<Value>,
    pub operation_name: Option<&'a str>,
    pub headers: Option<&'a HashMap<String, String>>,
    pub insecure: bool,
}

impl<'a> QueryRequest<'a> {
    #[must_use]
    pub const fn new(endpoint: &'a str, query: &'a str) -> Self {
        Self {
            endpoint,
            query,
            variables: None,
            operation_name: None,
            headers: None,
            insecure: false,
        }
    }
    #[must_use]
    pub fn variables(mut self, v: Value) -> Self {
        self.variables = Some(v);
        self
    }
    #[must_use]
    pub const fn headers(mut self, h: &'a HashMap<String, String>) -> Self {
        self.headers = Some(h);
        self
    }
    #[must_use]
    pub const fn payload(&self) -> QueryPayload<'_> {
        QueryPayload {
            query: self.query,
            variables: self.variables.as_ref(),
            operation_name: self.operation_name,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryPayload<'a> {
    pub query: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variables: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_name: Option<&'a str>,
}

/// Subset of the canonical GraphQL introspection query. Sufficient to
/// recover types, fields, and arguments — which is what every consumer
/// of `introspect` actually needs.
pub const INTROSPECTION_QUERY: &str = r"
query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types {
      kind
      name
      description
      fields(includeDeprecated: true) {
        name
        description
        args { name description type { kind name ofType { kind name } } defaultValue }
        type { kind name ofType { kind name } }
      }
      enumValues(includeDeprecated: true) { name description }
    }
  }
}
";

#[cfg(all(test, feature = "http"))]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn query_returns_data() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(header("Content-Type", "application/json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"ok": true}})))
            .mount(&server)
            .await;
        let endpoint = format!("{}/graphql", server.uri());
        let resp = Client::new()
            .query(QueryRequest::new(&endpoint, "{ ok }"))
            .await
            .unwrap();
        assert_eq!(resp.data["ok"], true);
        assert!(resp.errors.is_empty());
    }

    #[tokio::test]
    async fn server_errors_surface() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"errors": [{"message": "boom"}]})),
            )
            .mount(&server)
            .await;
        let endpoint = format!("{}/graphql", server.uri());
        let err = Client::new()
            .query(QueryRequest::new(&endpoint, "{ x }"))
            .await
            .unwrap_err();
        match err {
            GraphQlErrors::ServerErrors { summary, .. } => assert_eq!(summary, "boom"),
            other @ (GraphQlErrors::Http(_) | GraphQlErrors::Transport(_)) => {
                panic!("expected ServerErrors, got {other:?}")
            }
        }
    }

    #[tokio::test]
    async fn http_5xx_propagates_as_http_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let endpoint = format!("{}/graphql", server.uri());
        let err = Client::new()
            .query(QueryRequest::new(&endpoint, "{ x }"))
            .await
            .unwrap_err();
        match err {
            GraphQlErrors::Http(HttpError::Status { status, .. }) => assert_eq!(status, 503),
            other @ (GraphQlErrors::Http(_)
            | GraphQlErrors::Transport(_)
            | GraphQlErrors::ServerErrors { .. }) => {
                panic!("expected Http(Status), got {other:?}")
            }
        }
    }
}

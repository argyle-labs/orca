pub mod abi;
pub mod agents;
pub mod api;
#[cfg(all(feature = "http", not(feature = "delegated-http")))]
pub mod api_client;
#[cfg(any(feature = "http", feature = "delegated-http"))]
mod authorization;
#[cfg(feature = "tools")]
pub mod authz;
pub mod capsink;
pub mod client;
#[cfg(feature = "endpoints")]
pub mod core_tables;
#[cfg(feature = "descriptor")]
pub mod descriptor;
#[cfg(any(feature = "http", feature = "delegated-http"))]
pub mod envelope;
pub mod host_paths;
pub mod instrument;
pub mod io;
pub mod lifecycle;
pub mod logging;
pub mod lxc_exec;
pub mod lxc_push;
#[cfg(feature = "tools")]
pub mod network;
#[cfg(all(feature = "tools", feature = "endpoints"))]
pub mod plugin;
pub mod prelude;
pub mod privileged;
pub mod process;
pub mod reactor;
#[cfg(feature = "tools")]
pub mod remediation;
pub mod route;
#[cfg(feature = "endpoints")]
pub mod runtime;
#[cfg(all(feature = "in-process", feature = "tools", feature = "notify"))]
pub mod seam_domains;
#[cfg(feature = "endpoints")]
pub mod secrets;
pub mod serde_ext;
#[cfg(all(feature = "tools", feature = "endpoints"))]
pub mod serve;
#[cfg(feature = "socketio")]
pub mod socketio;
pub mod stream;
pub mod time;
pub mod tool_call;
#[cfg(feature = "tools")]
pub mod tool_manifest;
#[cfg(feature = "ui")]
pub mod ui;
pub mod validate;

#[cfg(feature = "tools")]
pub mod backend_def;

#[cfg(feature = "tools")]
pub mod backup;

pub mod mount_recover;

pub mod path;

pub use derive::orca_async;
#[cfg(feature = "endpoints")]
pub use derive_resource::endpoint_resource;
#[cfg(feature = "tools")]
pub use derive_tool::endpoint_tool;

pub use ::anyhow;
pub use ::async_trait;
pub use ::clap;
pub use ::inventory;
pub use ::schemars;
pub use ::serde;
pub use ::serde_json;
pub use ::thiserror;
#[cfg(feature = "jemalloc")]
pub use ::tikv_jemallocator;
pub use ::utils;
pub use ::utils::json;

#[cfg(feature = "tools")]
pub use ::contract;
#[cfg(feature = "db-incore")]
pub use ::db;
pub use ::derive;
#[cfg(feature = "endpoints")]
pub use ::derive_resource;
#[cfg(feature = "tools")]
pub use ::derive_tool;
#[cfg(feature = "db-incore")]
pub use ::rusqlite;
#[cfg(feature = "tools")]
pub use ::tool_registry;

#[cfg(feature = "graphql")]
pub use ::graphql_client;

#[cfg(all(feature = "openapi", not(feature = "delegated-http")))]
pub use ::{bytes, futures_core, progenitor_client, regress};
#[cfg(all(feature = "http", not(feature = "delegated-http")))]
pub use ::reqwest;

#[cfg(feature = "delegated-http")]
pub mod delegated_http;
#[cfg(feature = "delegated-ws")]
pub mod delegated_ws;
#[cfg(feature = "delegated-http")]
pub use ::regress;
#[cfg(feature = "delegated-http")]
pub use delegated_http::{api_client, progenitor_client, reqwest};

#[cfg(feature = "db-incore")]
pub use ::macro_runtime::ReplicatedRegistration;
#[cfg(feature = "endpoints")]
pub use ::macro_runtime::SchemaFragment;
#[cfg(feature = "endpoints")]
pub use ::macro_runtime::SharedEndpointProvider;
#[cfg(feature = "db-incore")]
pub use ::macro_runtime::allow_peer_delete;
#[cfg(feature = "db-incore")]
pub use ::macro_runtime::replicate_table;
pub use ::tracing;

#[cfg(feature = "mcp")]
pub use ::mcp;

#[cfg(feature = "http")]
pub mod http {
    pub use net::http::*;
}

#[cfg(feature = "http")]
pub mod json_schema {
    pub use wire::json_schema::*;
}

#[cfg(feature = "graphql")]
pub mod graphql {
    pub use ::graphql::*;
    pub use ::graphql_client::GraphQLQuery;
    #[cfg(not(feature = "http"))]
    pub use delegated::Client;

    #[cfg(not(feature = "http"))]
    mod delegated {
        use std::collections::HashMap;
        use std::future::{Future, ready};

        use ::graphql::{GraphQlErrors, GraphQlResponse, INTROSPECTION_QUERY, QueryRequest};

        #[derive(Debug, Clone, Copy, Default)]
        pub struct Client {
            http: crate::client::Client,
        }

        impl Client {
            #[must_use]
            pub fn new() -> Self {
                Self::default()
            }

            pub fn query(
                &self,
                req: QueryRequest<'_>,
            ) -> impl Future<Output = Result<GraphQlResponse, GraphQlErrors>> {
                let client = *self;
                ::futures_util::FutureExt::map(ready(req), move |req| client.send(&req))
            }

            pub fn query_typed<Q>(
                &self,
                endpoint: &str,
                variables: Q::Variables,
                headers: Option<&HashMap<String, String>>,
                insecure: bool,
            ) -> impl Future<Output = Result<Q::ResponseData, GraphQlErrors>>
            where
                Q: ::graphql_client::GraphQLQuery,
            {
                let body = Q::build_query(variables);
                ready(
                    self.post(endpoint, &body, headers, insecure)
                        .and_then(::graphql::check_typed),
                )
            }

            pub fn introspect(
                &self,
                endpoint: &str,
                headers: Option<&HashMap<String, String>>,
                insecure: bool,
            ) -> impl Future<Output = Result<GraphQlResponse, GraphQlErrors>> {
                let mut req = QueryRequest::new(endpoint, INTROSPECTION_QUERY);
                req.operation_name = Some("IntrospectionQuery");
                req.headers = headers;
                req.insecure = insecure;
                ready(self.send(&req))
            }

            fn send(self, req: &QueryRequest<'_>) -> Result<GraphQlResponse, GraphQlErrors> {
                let payload = req.payload();
                ::graphql::check_envelope(self.post(
                    req.endpoint,
                    &payload,
                    req.headers,
                    req.insecure,
                )?)
            }

            fn post<B: serde::Serialize, T: serde::de::DeserializeOwned>(
                self,
                endpoint: &str,
                body: &B,
                headers: Option<&HashMap<String, String>>,
                insecure: bool,
            ) -> Result<T, GraphQlErrors> {
                let transport = |e: anyhow::Error| GraphQlErrors::Transport(e.to_string());
                let mut req = crate::client::Request::new("POST", endpoint)
                    .json(body)
                    .map_err(transport)?
                    .insecure(insecure);
                for (k, v) in headers.into_iter().flatten() {
                    req = req.header(k.clone(), v.clone());
                }
                let resp = self.http.send(&req).map_err(transport)?;
                if !resp.is_success() {
                    return Err(GraphQlErrors::Transport(format!(
                        "HTTP {}: {}",
                        resp.status,
                        resp.text()
                    )));
                }
                resp.json().map_err(transport)
            }
        }
    }
}

#[cfg(feature = "openapi")]
pub mod openapi {
    pub use ::openapi::*;
}

#[cfg(feature = "notify")]
pub mod notify {
    pub use ::notifications::*;
}
#[cfg(feature = "containers")]
pub mod containers {
    pub use ::container_runtime::*;
}
pub mod storage {
    pub use ::storage::*;
}

pub mod media {
    pub use ::media::*;
}

pub mod acquisition {
    pub use ::acquisition::*;
}

pub mod deploy_target {
    pub use ::deploy_target::*;
}

pub mod service {
    pub use ::service::*;
}

#[cfg(feature = "xml")]
pub use ::roxmltree;

pub use ::scrub;
pub use ::scrub::{EXCERPT_CHARS, SchemeSet, Scrubber, excerpt};

pub use ::storage::{capacity_trend, mount_audit};

pub use ::wire::json_wire;

pub use ::utils::atomic;
pub use ::utils::encoding as base64;
pub use ::utils::fs;
pub use ::utils::hash;
pub use ::utils::id;
pub use ::utils::id::new as mint_uuidv7;
pub use ::utils::ini;
#[cfg(unix)]
pub use ::utils::privileged::is_root;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use ::utils::procs;
pub use ::utils::shell;
pub use ::utils::slug;
pub use ::utils::text;
pub use ::utils::time::now_millis_since_epoch;
#[cfg(unix)]
pub use ::utils::touch;
pub use ::utils::url;
pub use ::utils::version;

#[cfg(test)]
mod gateway_reexport_tests {
    #[test]
    fn mount_audit_and_capacity_trend_are_reachable_through_the_gateway() {
        use crate::{capacity_trend, mount_audit};

        let findings = mount_audit::audit(&[mount_audit::MountSpec {
            id: "113:mp2".into(),
            source: "/srv/jellyfin-transcode".into(),
            target: "/transcode".into(),
            kind: mount_audit::MountKind::Bind,
            size_limit_bytes: None,
            read_only: false,
            on_host_root_fs: true,
            consumed: None,
        }]);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].risk, mount_audit::Risk::UnboundedOnHostRootFs);

        let samples: Vec<capacity_trend::Sample> = [20.0, 30.0, 40.0, 50.0, 60.0]
            .iter()
            .enumerate()
            .map(|(i, &used)| capacity_trend::Sample {
                ts: i64::try_from(i).unwrap() * 86_400,
                used,
                total: 100.0,
            })
            .collect();
        let p = capacity_trend::project(&samples, 7.0);
        assert_eq!(p.trend, capacity_trend::Trend::FillingFast);
        assert!((p.days_to_full().expect("filling") - 4.0).abs() < 1e-9);
    }
}

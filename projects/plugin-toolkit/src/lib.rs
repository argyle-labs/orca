pub mod abi;
pub mod agents;
pub mod api;
#[cfg(all(feature = "http", not(feature = "delegated-http")))]
pub mod api_client;
#[cfg(feature = "tools")]
pub mod authz;
pub mod capsink;
pub mod client;
#[cfg(feature = "endpoints")]
pub mod core_tables;
#[cfg(feature = "descriptor")]
pub mod descriptor;
pub mod host_paths;
pub mod instrument;
pub mod io;
pub mod lifecycle;
pub mod logging;
pub mod lxc_exec;
pub mod lxc_push;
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
#[cfg(feature = "endpoints")]
pub mod secrets;
pub mod serde_ext;
#[cfg(all(feature = "tools", feature = "endpoints"))]
pub mod serve;
/// Generic async Socket.IO client transport (socket-only services like dockge).
#[cfg(feature = "socketio")]
pub mod socketio;
pub mod stream;
pub mod time;
pub mod tool_call;
#[cfg(feature = "tools")]
pub mod tool_manifest;
/// Serve an embedded built site on a web prefix ([`ui::EmbeddedSite`]) and
/// declare its route with the typed [`ui::web_backend`] builder.
#[cfg(feature = "ui")]
pub mod ui;
/// Input validators for endpoint names, path-segment ids, and required config fields.
pub mod validate;

#[cfg(feature = "tools")]
pub mod backend_def;

#[cfg(feature = "tools")]
pub mod backup;

pub mod mount_recover;

pub mod path;

// `endpoint_resource!` is a function-like proc-macro defined in the
// `derive` crate (alongside `#[orca_tool]` and `#[derive(Replicated)]`).
// Re-exported here so plugin authors only depend on the toolkit crate.
#[cfg(feature = "endpoints")]
pub use derive_resource::endpoint_resource;
// `#[orca_async]` — orca's native async-trait sugar. Plugins implement core
// domain traits (StorageBackend, RuntimeAdapter, notifications Backend) with
// ordinary `async fn` under this one attribute; orca owns the rest.
pub use derive::orca_async;
// `#[endpoint_tool]` — sugar for the resolve-client-call-return tool shape;
// generates the args struct + `#[orca_tool]` wrapper from a single fn.
#[cfg(feature = "tools")]
pub use derive_tool::endpoint_tool;

pub use ::anyhow;
pub use ::async_trait;
pub use ::clap;
pub use ::inventory;
pub use ::schemars;
// Re-exported so the `instrument::bootstrap!()` macro (and the serve macros'
// allocator injection) can name the allocator through `$crate` — a plugin
// depends only on `plugin-toolkit`, never `tikv-jemallocator` directly.
pub use ::serde;
pub use ::serde_json;
pub use ::thiserror;
#[cfg(feature = "jemalloc")]
pub use ::tikv_jemallocator;
pub use ::utils::json;
// NB: `tokio` is deliberately NOT re-exported. The runtime is an orca
// implementation detail — plugins reach async through the orca-owned
// `plugin_toolkit::{time, process}` surface and never name the executor. See
// [[plugins-stay-thin]] and [[orca-north-star-abstract-system-differences]].

#[cfg(feature = "tools")]
pub use ::contract;
// The `db` crate + `rusqlite` are the heavy in-core storage layer
// (reqwest/mysql/postgres/moka + the SQLite driver). Only the in-daemon
// `endpoint_resource!` path references them, so they ride the `db-incore`
// feature — a plugin on the light `db` feature links neither. See
// [[plugins-stay-thin]].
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

// GraphQL query trait + derive. The build-time codegen
// (`plugin_toolkit_build::graphql`) rewrites its emitted `graphql_client::`
// paths to `::plugin_toolkit::graphql_client::*`, so plugins never dep the
// crate directly.
#[cfg(feature = "graphql")]
pub use ::graphql_client;

// OpenAPI / progenitor codegen runtime. The build-time codegen
// (`plugin_toolkit_build::openapi`) rewrites the progenitor-emitted crate
// paths to `::plugin_toolkit::*`, so an OpenAPI plugin needs none of these as
// direct deps.
#[cfg(all(feature = "openapi", not(feature = "delegated-http")))]
pub use ::{bytes, futures_core, progenitor_client, regress};
// The real reqwest crate under the SAME name the codegen targets
// (`::plugin_toolkit::reqwest::*`). Under `delegated-http` this name resolves to
// the cap-backed shim (see below); on the linked HTTP path it must resolve to
// the real crate. `dep:reqwest` is pulled by `http`, so gate on `http` — every
// openapi plugin that generates a reqwest-based client also enables `http`. The
// guardrail bans HAND-WRITTEN direct reqwest use; the GENERATED progenitor layer
// legitimately needs this re-export to target.
#[cfg(all(feature = "http", not(feature = "delegated-http")))]
pub use ::reqwest;

// Delegated HTTP: the cap-backed shims stand in for the real crates under the
// SAME names the codegen references (`plugin_toolkit::{reqwest,
// progenitor_client, api_client}`), so a progenitor OpenAPI client executes over
// the `http.request` capability with no codegen change and links no reqwest.
#[cfg(feature = "delegated-http")]
pub mod delegated_http;
#[cfg(feature = "delegated-ws")]
pub mod delegated_ws;
#[cfg(feature = "delegated-http")]
pub use delegated_http::{api_client, progenitor_client, reqwest};
// Generated string-pattern validation needs `regress` even under delegated HTTP
// (it's small; only reqwest/progenitor-client are shed).
#[cfg(feature = "delegated-http")]
pub use ::regress;

// Macro-runtime registration target types (re-exported so endpoint_resource!
// emissions resolve through plugin_toolkit, not macro_runtime directly). Gated
// with `db`: only `endpoint_resource!` plugins reference these, and the crate
// pulls dispatch (→axum/reqwest) + rusqlite.
// `SchemaFragment` (name + SQL) is light — every `endpoint_resource!` plugin
// emits one and the daemon applies it, so it rides the light `db` feature.
#[cfg(feature = "endpoints")]
pub use ::macro_runtime::SchemaFragment;
#[cfg(feature = "endpoints")]
pub use ::macro_runtime::SharedEndpointProvider;
// `ReplicatedRegistration` carries `fn(&rusqlite::Connection)` and is emitted
// only by `#[derive(Replicated)]` (a core mesh-sync primitive), so it rides
// `db-incore`. A plugin's `endpoint_resource!` never references it.
#[cfg(feature = "db-incore")]
pub use ::macro_runtime::ReplicatedRegistration;
#[cfg(feature = "db-incore")]
pub use ::macro_runtime::allow_peer_delete;
// The generic column-list replicator behind `endpoint_resource!(… lww = …)`.
// Same rusqlite-backed, core-only footprint as `ReplicatedRegistration`.
#[cfg(feature = "db-incore")]
pub use ::macro_runtime::replicate_table;
pub use ::tracing;

// ── Runtime primitives ──────────────────────────────────────────────────
//
// Per [[feedback-plugin-toolkit-is-the-gateway]], plugins reach every
// orca-side capability through the toolkit. These submodules re-export the
// underlying crates so a plugin's only orca-side import is
// `use plugin_toolkit::prelude::*;` — `http`, `graphql`, `openapi`
// are then in scope as namespaced modules. All are feature-gated; the default
// `full` profile provides every one (existing plugins unchanged).

/// HTTP transport. Re-export of `utils::http` so HTTP bug fixes propagate
/// to every plugin from one place.
#[cfg(feature = "http")]
pub mod http {
    pub use utils::http::*;
}

#[cfg(feature = "http")]
pub mod json_schema {
    pub use utils::json_schema::*;
}

/// GraphQL client + envelope types. Re-export of the `graphql` crate so
/// plugins talk GraphQL transport without importing the crate directly.
#[cfg(feature = "graphql")]
pub mod graphql {
    pub use ::graphql::*;
    #[cfg(not(feature = "http"))]
    pub use delegated::Client;
    // The query trait the build-time codegen implements for each operation.
    // Re-exported here so a plugin's generic bounds read `graphql::GraphQLQuery`
    // — the plugin never names the backing `graphql_client` crate.
    pub use ::graphql_client::GraphQLQuery;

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

// ── Domain registration crates ──────────────────────────────────────────
//
// Per [[feedback-plugin-toolkit-only-no-exceptions]]: every orca capability,
// including the domain contracts plugins register with, reaches plugins ONLY
// through this gateway. Third-party plugin authors write
// `use plugin_toolkit::prelude::*;` + `use plugin_toolkit::<domain>::*;`
// and never direct-dep on a domain crate. Cycles are broken by relocating
// `#[orca_tool]` sites OUT of the domain crate into a sibling/system crate
// (see `system::notify_send` for the pattern). Domain crates here are
// pure plumbing: model + trait + dispatcher.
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

// ── Light utility seams, re-exported from `utils` ─────────────────────────
//
// `plugin_toolkit` is the single gateway, and the ONLY crate that re-exports.
// These are orca's OWN abstractions (`utils::{hash,id,url}`) — NOT third-party
// crates — so re-exporting is correct: it single-sources each seam instead of
// duplicating its body here (which would let `plugin_toolkit::url::join` and
// `utils::url::join` drift apart). The `utils` dep is the tree-shaken light
// core (default-features off → no contract/dispatch/tokio/glob), so even the
// thinnest plugin stays thin. Plugins reach `plugin_toolkit::{hash,id,url}`;
// the backing libs (sha2/uuid/urlencoding) never surface.

/// Crash-safe file primitives — see [`utils::atomic`]. Atomic mode-aware
/// writes, checksum sidecars, verified private copies, capped regular-file
/// reads. Re-exported so plugins stop carrying their own copies of the
/// temp+fsync+rename and verify-then-use patterns, which drift.
pub use ::utils::atomic;
/// Time-to-full projection from usage samples — see [`utils::capacity_trend`].
///
/// Same split: a plugin holds the series (guest rootfs, LVM-thin pool, share),
/// orca owns the fit and the "is this filling, and when does it run out" verdict.
/// Pure maths over `(ts, used, total)`, so it serves any resource that fills.
pub use ::utils::capacity_trend;
pub use ::utils::encoding as base64;
/// SHA-256 / hex helpers — see [`utils::hash`].
pub use ::utils::hash;
/// Time-ordered ID generation (`new` / `new_short` / `is_valid`) — see [`utils::id`].
pub use ::utils::id;
/// Mint a fresh time-ordered uuidv7 (as a String) — the id every generated
/// shared-endpoint insert stamps as the `endpoints.id` primary key.
pub use ::utils::id::new as mint_uuidv7;
/// Secret scrubbing — see [`utils::scrub`].
///
/// Re-exported so a plugin redacts against the SAME keyword list the daemon's
/// log sink and `contract::plan`'s dry-run redactor use. A plugin rolling its
/// own list is a list that drifts.
pub use ::utils::json_wire;
/// Mount-risk classification — see [`utils::mount_audit`].
///
/// Re-exported because the JUDGEMENT must live in one place while only a plugin
/// can gather the FACTS. Whether an uncapped bind mount shares a filesystem with
/// the hypervisor root is a `stat`-and-compare on the node; deciding that this
/// means "a guest can fill the host" is orca's call. Without this re-export every
/// plugin reimplements the severity rules and they drift.
pub use ::utils::mount_audit;
/// Process table inspection — see [`utils::procs`].
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use ::utils::procs;
#[cfg(feature = "xml")]
pub use ::utils::roxmltree;
pub use ::utils::scrub;
pub use ::utils::scrub::{EXCERPT_CHARS, Scrubber, excerpt};
/// Path slugs (`slug`, `slug_hex`) — see [`utils::slug`].
pub use ::utils::slug;
/// Unix-epoch millis wall clock (`now_millis_since_epoch`) — see [`utils::time`].
/// The canonical lww/tombstone clock for `endpoint_resource!(… lww = …)` tables;
/// always available (pure std) so `db-incore` generated code can stamp it
/// without the `tools`-gated `Timestamp`/`now` re-exports.
pub use ::utils::time::now_millis_since_epoch;
/// Symlink-refusing create-or-refresh of a file under a root — see [`utils::touch`].
#[cfg(unix)]
pub use ::utils::touch;
/// URL percent-encoding + base/path `join` — see [`utils::url`].
pub use ::utils::url;
/// Version-string parsing and comparison — see [`utils::version`].
pub use ::utils::version;

#[cfg(test)]
mod gateway_reexport_tests {
    /// Pins the re-exports a plugin actually reaches for. These are used by
    /// out-of-tree plugin repos (proxmox/unraid) that depend ONLY on
    /// `plugin-toolkit` — so dropping one here does not break this workspace, it
    /// breaks a separate repo's build with no local signal. This test is that
    /// signal.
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

        // 100 units total, +10/day, at 60 used => 4 days left.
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

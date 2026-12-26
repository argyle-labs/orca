pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

// ── Light always-on core ──────────────────────────────────────────────────
// These modules link only small, self-contained libs (uuid/urlencoding/base64/
// sha2/chrono/schemars) — no contract/dispatch/tokio/glob. This is the
// slice `plugin_toolkit` re-exports to plugins, so it must stay thin.
pub mod atomic;
pub mod build_info;
pub mod dev_mode;
pub mod encoding;
pub mod env;
pub mod env_flag;
#[cfg(feature = "xml")]
pub use roxmltree;
pub mod hash;
pub mod home;
pub mod id;
pub mod json;
pub mod json_schema;
pub mod json_validate;
pub mod json_wire;
pub mod jsonrpc;
pub mod marker;
pub mod mesh_compat;
pub mod mesh_status;
pub mod op_wire;
pub mod path;
/// Where a workload's published ports may bind.
pub mod publish;
pub mod reachability;
/// Ordered endpoint reachability paths — the ONE shared `Route` type used by
/// mesh (contract/db/mesh) and plugins alike. No scalar URL/host fields anywhere.
pub mod route;
/// Secret scrubbing — the one keyword list the whole stack redacts against.
pub mod scrub;
pub mod secret;
pub mod shared_buffer;
/// Shell argument quoting.
pub mod shell;
pub mod slug;
pub mod time;
#[cfg(unix)]
pub mod touch;
pub mod url;
pub mod version;

pub mod capacity_trend;

pub mod mount_audit;

pub mod probe_error;

pub mod refusal;

pub mod capabilities;
pub mod command;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod procs;

// ── Feature-gated modules (heavier deps) ──────────────────────────────────
#[cfg(feature = "config_format")]
pub mod config_format;
#[cfg(feature = "config_format")]
pub mod config_parse_log;
/// Async framing/shutdown helpers (tokio). Gated by the `rt` feature.
#[cfg(feature = "rt")]
pub mod framing;
/// HTTP client + TLS. Gated by the `http` feature (reqwest + rustls stack).
#[cfg(feature = "http")]
pub mod http;
pub mod invocation_scope;
#[cfg(feature = "tls")]
pub mod tls;
#[cfg(feature = "http")]
pub mod tls_pin;

pub const TEST_SCOPE: bool = cfg!(feature = "test-scope");

#[cfg(all(feature = "test-scope", not(debug_assertions)))]
compile_error!("orca-utils `test-scope` is test-only and must not reach an optimized build");
/// X.509 + key generation. Gated by the `pki` feature.
#[cfg(feature = "pki")]
pub mod pki;
#[cfg(feature = "reactor")]
pub mod privileged;
#[cfg(feature = "reactor")]
pub mod reactor;
/// Cron scheduling. Gated by the `schedule` feature; hides the cron lib (and,
/// with it, chrono) behind a `Timestamp`-only surface.
#[cfg(feature = "schedule")]
pub mod schedule;
/// Glob matching. Gated by the `search` feature.
#[cfg(feature = "search")]
pub mod search;
/// Cooperative shutdown token (tokio). Gated by the `rt` feature.
#[cfg(feature = "rt")]
pub mod shutdown;
/// Daemon state file. Gated by the `state` feature (pulls `contract` + tokio).
#[cfg(feature = "state")]
pub mod state;
#[cfg(all(unix, feature = "user"))]
pub mod user;
#[cfg(feature = "yaml")]
pub mod yaml;

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

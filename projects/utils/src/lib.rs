pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub mod atomic;
pub mod build_info;
pub mod capabilities;
pub mod command;
pub mod dev_mode;
pub mod encoding;
pub mod env;
pub mod env_flag;
pub mod hash;
pub mod home;
pub mod id;
pub mod invocation_scope;
pub mod json;
pub mod marker;
pub mod op_wire;
pub mod path;
pub mod privileged;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod procs;
pub mod reactor;
/// Ordered endpoint reachability paths — the ONE shared `Route` type used by
/// mesh (contract/db/mesh) and plugins alike. No scalar URL/host fields anywhere.
pub mod route;
pub mod secret;
pub mod shared_buffer;
/// Shell argument quoting.
pub mod shell;
pub mod shutdown;
pub mod slug;
pub mod state;
pub mod time;
#[cfg(unix)]
pub mod touch;
pub mod url;
pub mod version;

pub const TEST_SCOPE: bool = cfg!(feature = "test-scope");

#[cfg(all(feature = "test-scope", not(debug_assertions)))]
compile_error!("orca-utils `test-scope` is test-only and must not reach an optimized build");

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

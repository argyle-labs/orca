pub use clap;
pub use plugin_abi::{enum_str, sql_text_enum};
pub use schemars;
pub use serde;

#[doc(hidden)]
pub mod clap_in_scope {
    pub use ::clap;
}

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub mod atomic;
pub mod build_info;
pub mod bytes;
pub mod capabilities;
pub mod cmd;
pub mod command;
pub mod dev_mode;
pub mod encoding;
pub mod env;
pub mod env_flag;
pub mod extension;
pub mod field_path;
pub mod fs;
pub mod hash;
pub mod home;
pub mod id;
pub mod ini;
pub mod invocation_scope;
pub mod json;
pub mod latency;
pub mod marker;
pub mod mime;
pub mod op_wire;
pub mod path;
#[cfg(feature = "reactor")]
pub mod privileged;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod procs;
#[cfg(feature = "reactor")]
pub mod reactor;
pub mod route;
#[cfg(feature = "sqlite")]
pub mod rows;
pub mod secret;
pub mod shared_buffer;
pub mod shell;
#[cfg(feature = "rt")]
pub mod shutdown;
pub mod single_flight;
pub mod slug;
pub mod state;
pub mod sync;
#[cfg(feature = "reactor")]
pub mod task;
pub mod text;
pub mod time;
#[cfg(unix)]
pub mod touch;
pub mod url;
pub mod version;

pub const TEST_SCOPE: bool = cfg!(feature = "test-scope");

#[cfg(all(feature = "test-scope", not(debug_assertions)))]
compile_error!("orca-utils `test-scope` is test-only and must not reach an optimized build");

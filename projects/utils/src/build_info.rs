use std::sync::OnceLock;

pub use build_env::BuildKind;

static VERSION: OnceLock<&'static str> = OnceLock::new();
static KIND: OnceLock<BuildKind> = OnceLock::new();

pub fn set_version(version: &'static str) {
    VERSION.set(version).ok();
}

pub fn set_kind(kind: BuildKind) {
    KIND.set(kind).ok();
}

pub fn version() -> &'static str {
    VERSION
        .get()
        .copied()
        .unwrap_or(concat!(env!("CARGO_PKG_VERSION"), "-dev+local"))
}

pub fn kind() -> BuildKind {
    KIND.get().copied().unwrap_or(BuildKind::Dev)
}

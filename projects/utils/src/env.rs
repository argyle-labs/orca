use std::ffi::OsString;

#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "sole process-environment read seam"
)]
pub fn var_os(key: &str) -> Option<OsString> {
    std::env::var_os(key)
}

#[must_use]
pub fn var(key: &str) -> Option<String> {
    var_os(key).and_then(|v| v.into_string().ok())
}

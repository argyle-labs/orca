use std::ffi::OsString;

pub(crate) fn var_os(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

pub(crate) fn var(name: &str) -> Option<String> {
    var_os(name).and_then(|value| value.into_string().ok())
}

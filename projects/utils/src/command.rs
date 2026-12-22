use std::ffi::OsStr;

#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the core process runner every spawn goes through"
)]
pub fn new(program: impl AsRef<OsStr>) -> std::process::Command {
    std::process::Command::new(program)
}

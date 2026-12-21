use std::ffi::OsStr;

#[cfg(not(any(test, feature = "test-scope")))]
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the core process runner every spawn goes through"
)]
pub fn new(program: impl AsRef<OsStr>) -> std::process::Command {
    std::process::Command::new(program)
}

#[cfg(any(test, feature = "test-scope"))]
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the core process runner every spawn goes through"
)]
pub fn new(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    crate::env::testing::apply_to(&mut cmd);
    cmd
}

use std::ffi::OsStr;

#[must_use]
pub fn new(program: impl AsRef<OsStr>) -> std::process::Command {
    std::process::Command::new(program)
}

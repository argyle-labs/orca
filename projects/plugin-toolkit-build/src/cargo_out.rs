use std::ffi::OsString;
use std::fmt::Display;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub(crate) fn out_dir(caller: &str) -> Result<PathBuf> {
    out_dir_from(utils::env::var_os("OUT_DIR"), caller)
}

pub(crate) fn out_dir_from(value: Option<OsString>, caller: &str) -> Result<PathBuf> {
    value
        .map(PathBuf::from)
        .with_context(|| format!("OUT_DIR not set — {caller} must be called from build.rs"))
}

pub(crate) fn rerun_if_changed(path: &Path) -> io::Result<()> {
    directive("rerun-if-changed", path.display())
}

pub(crate) fn warning(message: impl Display) -> io::Result<()> {
    directive("warning", message)
}

fn directive(key: &str, value: impl Display) -> io::Result<()> {
    writeln!(io::stdout().lock(), "cargo:{key}={value}")
}

//! Shared helpers for plugin deploy-lifecycle tool surfaces (`*.install` /
//! `*.update` / `*.backup` / `*.restore`).
//!
//! Composition, not inheritance: these are small free functions a lifecycle
//! module calls, not a trait or base type it implements. They capture the
//! exec/stderr/timestamp boilerplate that was byte-identical across every
//! deploy-engine plugin (docker, dockge, jellyfin, homeassistant, plex, ntfy),
//! so the per-plugin `lifecycle.rs` keeps only the commands unique to that
//! service.

use anyhow::{Context, Result, bail};

use crate::process::{Command, Output};

pub async fn run(cmd: Command) -> Result<Output> {
    let output = cmd.output().await.context("failed to spawn command")?;
    if !output.status.success {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let status = output.status.code.map_or_else(
            || "killed by signal".to_owned(),
            |c| format!("exit status: {c}"),
        );
        bail!("command failed ({status}): {}", stderr.trim());
    }
    Ok(output)
}

/// Decode a command's captured `stdout` as a lossy UTF-8 `String` — the `log`
/// field every lifecycle tool returns. Pairs with [`run`].
#[must_use]
pub fn stdout_string(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[must_use]
pub fn timestamp() -> String {
    ::utils::time::now().compact()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_returns_stdout_on_success() {
        let out = run(Command::new("echo").arg("hello-orca"))
            .await
            .expect("echo succeeds");
        assert_eq!(stdout_string(&out).trim(), "hello-orca");
    }

    #[tokio::test]
    async fn run_surfaces_stderr_on_failure() {
        let err = run(Command::new("sh").args(["-c", "echo boom >&2; exit 3"]))
            .await
            .expect_err("non-zero exit is an error");
        let msg = format!("{err}");
        assert!(msg.contains("command failed"), "got: {msg}");
        assert!(msg.contains("boom"), "stderr not surfaced: {msg}");
    }

    #[test]
    fn timestamp_is_sortable_shape() {
        let t = timestamp();
        assert_eq!(t.len(), "YYYYMMDD-HHMMSS".len());
        let (date, time) = t.split_once('-').expect("has a dash");
        assert!(date.chars().all(|c| c.is_ascii_digit()));
        assert!(time.chars().all(|c| c.is_ascii_digit()));
    }
}

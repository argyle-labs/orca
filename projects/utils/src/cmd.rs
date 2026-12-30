use std::fmt::{self, Display};
use std::process::Output;

#[derive(Debug)]
pub enum CmdError {
    Spawn {
        what: String,
        source: std::io::Error,
    },
    Failed {
        what: String,
        code: Option<i32>,
        stderr: String,
    },
}

impl Display for CmdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn { what, source } => write!(f, "{what}: spawn failed: {source}"),
            Self::Failed {
                what,
                code: Some(code),
                stderr,
            } => write!(f, "{what} exited {code}: {stderr}"),
            Self::Failed {
                what,
                code: None,
                stderr,
            } => write!(f, "{what} killed by signal: {stderr}"),
        }
    }
}

impl CmdError {
    #[must_use]
    pub fn failed(what: impl Display, code: Option<i32>, stderr: &[u8]) -> Self {
        Self::Failed {
            what: what.to_string(),
            code,
            stderr: String::from_utf8_lossy(stderr).trim().to_owned(),
        }
    }
}

impl std::error::Error for CmdError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source, .. } => Some(source),
            Self::Failed { .. } => None,
        }
    }
}

pub fn run_checked(
    cmd: &mut std::process::Command,
    what: impl Display,
) -> Result<Output, CmdError> {
    checked(cmd.output(), what)
}

#[cfg(feature = "reactor")]
pub async fn run_checked_async(
    cmd: &mut tokio::process::Command,
    what: impl Display,
) -> Result<Output, CmdError> {
    checked(cmd.output().await, what)
}

fn checked(result: std::io::Result<Output>, what: impl Display) -> Result<Output, CmdError> {
    let out = result.map_err(|source| CmdError::Spawn {
        what: what.to_string(),
        source,
    })?;
    if out.status.success() {
        return Ok(out);
    }
    Err(CmdError::failed(what, out.status.code(), &out.stderr))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn success_returns_output() {
        let out = run_checked(crate::command::new("sh").args(["-c", "echo hi"]), "echo").unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
    }

    #[test]
    fn failure_carries_code_and_trimmed_stderr() {
        let err = run_checked(
            crate::command::new("sh").args(["-c", "echo ' boom ' >&2; exit 3"]),
            "probe",
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "probe exited 3: boom");
        assert!(matches!(err, CmdError::Failed { code: Some(3), .. }));
    }

    #[test]
    fn missing_program_is_spawn_error() {
        let err =
            run_checked(&mut crate::command::new("/nonexistent/orca-cmd"), "ghost").unwrap_err();
        assert!(matches!(err, CmdError::Spawn { .. }));
    }
}

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub(crate) enum RatchetError {
    #[error(
        "usage: lint-ratchet <check|update> --root <dir> --baseline <file> [--since <git-ref> | --crate <name>...]: {0}"
    )]
    Usage(String),
    #[error("reading {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("writing {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parsing {what}: {source}")]
    Parse {
        what: String,
        source: serde_json::Error,
    },
    #[error("running {command}: {source}")]
    Spawn {
        command: String,
        source: std::io::Error,
    },
    #[error("{command} failed: {stderr}")]
    Command { command: String, stderr: String },
    #[error("compile errors, the lint counts are incomplete:\n{0}")]
    Compile(String),
    #[error("unknown crate `{0}`")]
    UnknownCrate(String),
}

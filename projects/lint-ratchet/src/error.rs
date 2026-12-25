use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub(crate) enum RatchetError {
    #[error(
        "usage: lint-ratchet <check|update> --root <dir> --baseline <file> [--since <git-ref> | --crate <name>...] [--from-json <clippy.json>] [--allow-raise]: {0}"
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
    #[error("{0} exited non-zero without reporting an error")]
    Clippy(String),
    #[error("workspace members without `[lints] workspace = true`: {0}")]
    LintsNotInherited(String),
    #[error("rustflags allow lints ({0}); the counts would be incomplete")]
    RustflagsAllow(String),
    #[error(transparent)]
    Environment(#[from] environment::EnvReport),
    #[error("unknown crate `{0}`")]
    UnknownCrate(String),
}

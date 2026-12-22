//! Runtime configuration for the orca binary.
//!
//! `Config::load()` reads paths and env vars only — no DB access.
//! DB startup (migrations, API key loading) is handled by `db::startup`.

mod consts;
pub mod docs;
pub mod paths;
pub use consts::*;
pub use paths::{db_path, memory_root, orca_home, pki_dir, profiles_dir, state_dir};
pub use utils::dev_mode::DevMode;

use anyhow::Result;
use std::path::{Path, PathBuf};

/// All runtime configuration for the orca binary.
///
/// Static config (API keys, LLM endpoints) lives here.
/// Dynamic registries (MCP servers, Docker runtimes, etc.) live in `orca.db` — see the db crate.
///
/// Field naming note: `app_dir` is the legacy name for the app-dir
/// (`~/.orca/`). The "vault" concept (`~/orca/`) is dead — see
/// `project_kill_vault.md`. The field name is kept for now to avoid a
/// repo-wide rename in this commit; treat it as `app_dir`. The standalone
/// `vault_root` field (was `~/orca/`) has been removed.
#[derive(Debug, Clone)]
pub struct Config {
    pub anthropic_api_key: Option<String>,
    pub lmstudio_url: String,
    pub ollama_url: String,
    pub default_model: Model,
    /// App state/config dir: `~/.orca/` (db, logs, memory, config, profiles).
    pub app_dir: PathBuf,
    pub memory_root: PathBuf,
    pub db_path: PathBuf,
    /// All listening ports for this daemon. Defaults from
    /// `consts::APP_REST_HTTP_PORT` / `APP_REST_HTTPS_PORT` / `APP_PLUGIN_PORT`;
    /// each is overridable via env var (`ORCA_HTTP_PORT`, `ORCA_HTTPS_PORT`,
    /// `ORCA_MESH_PORT`). Daemon code reads from here, never from the raw
    /// consts, so a single override flows through to bind, loopback URLs,
    /// mesh dial targets, etc.
    pub ports: Ports,
    pub dev_mode: DevMode,
}

/// Network port assignments for the orca daemon. All three protocols listen
/// concurrently on distinct ports; nothing collapses them.
///
/// `Ports` is a value type — resolution (DB settings + env override) lives
/// in `db::ports` because `orca-utils` cannot depend on the DB crate.
/// Server code should call `db::ports::current()` instead of
/// constructing `Ports` directly.
#[derive(Debug, Clone, Copy)]
pub struct Ports {
    /// Plain HTTP REST + UI (homelab-friendly default, no cert needed).
    pub http: u16,
    /// HTTPS REST + UI (mesh CA server cert; Caddy front later).
    pub https: u16,
    /// Mesh mTLS — peer-to-peer plugin RPC.
    pub mesh: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            http: APP_REST_HTTP_PORT,
            https: APP_REST_HTTPS_PORT,
            mesh: APP_PLUGIN_PORT,
        }
    }
}

impl Ports {
    /// Layer env-var overrides onto a base set. Used by the DB-backed
    /// resolver in `db::ports` after it reads the persisted ports
    /// — env vars are the highest-precedence runtime knob and apply on
    /// top of whatever was stored.
    ///
    /// Unparseable values log a warning and pass the base through
    /// unchanged so operator typos don't take a daemon offline.
    #[must_use]
    pub fn apply_env_overrides(self) -> Self {
        Self {
            http: parse_port_env("ORCA_HTTP_PORT", self.http),
            https: parse_port_env("ORCA_HTTPS_PORT", self.https),
            mesh: parse_port_env("ORCA_MESH_PORT", self.mesh),
        }
    }
}

fn parse_port_env(name: &str, fallback: u16) -> u16 {
    utils::env::var(name).map_or(fallback, |raw| {
        raw.parse::<u16>().unwrap_or_else(|_| {
            tracing::warn!("{name}={raw:?} could not be parsed as u16; using default {fallback}");
            fallback
        })
    })
}

/// Which model backend and model ID to use for a session.
///
/// Defaults to `LMStudio` (local-first). Claude is escalation-only.
/// The `url` field on LMStudio/Ollama is empty when loaded from env/config —
/// `build_backend` then falls back to the global config URL. When populated
/// from discovery it carries the specific endpoint that answered.
#[derive(Debug, Clone)]
pub enum Model {
    /// Anthropic Claude API — requires `ANTHROPIC_API_KEY` or a DB secret entry.
    Claude(String),
    /// LM Studio (OpenAI-compatible local server) — no API key needed.
    LMStudio { id: String, url: String },
    /// Ollama (OpenAI-compatible local/network server) — no API key needed.
    Ollama { id: String, url: String },
}

impl Model {
    /// Parse a /model <spec> argument.
    /// Accepts: "claude-sonnet-4-6", "claude:claude-sonnet-4-6", "lmstudio:model-id", "ollama:model-id"
    #[must_use]
    pub fn parse(s: &str) -> Self {
        let lmstudio = |id: &str| Self::LMStudio {
            id: id.to_owned(),
            url: String::new(),
        };
        if let Some(m) = s.strip_prefix("lmstudio:") {
            return lmstudio(m);
        }
        if let Some(m) = s.strip_prefix("ollama:") {
            return Self::Ollama {
                id: m.to_owned(),
                url: String::new(),
            };
        }
        if let Some(m) = s.strip_prefix("claude:") {
            return Self::Claude(m.to_owned());
        }
        if s.starts_with("claude-") {
            return Self::Claude(s.to_owned());
        }
        lmstudio(s)
    }

    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Claude(id) | Self::LMStudio { id, .. } | Self::Ollama { id, .. } => id,
        }
    }
}

const DEFAULT_LMSTUDIO_URL: &str = "http://localhost:1234";
const DEFAULT_OLLAMA_URL: &str = "http://localhost:11434";

impl Config {
    /// Load config from the environment and filesystem paths only.
    pub fn load() -> Result<Self> {
        // Resolve through the canonical path module so `$ORCA_HOME` /
        // `$ORCA_DB_PATH` move the WHOLE instance (db included), not just the
        // loopback token. Previously this hard-coded `dirs::home_dir()` and
        // silently ignored `$ORCA_HOME`, so two instances shared one DB.
        let app_dir = state_dir()?;
        let memory_root = memory_root()?;
        let db_path = db_path()?;

        let api_key = utils::env::var("ANTHROPIC_API_KEY");
        let lmstudio_url =
            utils::env::var("LMSTUDIO_URL").unwrap_or_else(|| DEFAULT_LMSTUDIO_URL.to_owned());
        let ollama_url =
            utils::env::var("OLLAMA_URL").unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_owned());

        Ok(Self {
            anthropic_api_key: api_key,
            lmstudio_url,
            ollama_url,
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir,
            memory_root,
            db_path,
            // Compile-time-default ports. Runtime callers must read from
            // `db::ports::current()` to see operator overrides.
            ports: Ports::default(),
            dev_mode: DevMode::Off,
        })
    }

    #[must_use]
    pub fn under(app_dir: &Path) -> Self {
        Self {
            anthropic_api_key: None,
            lmstudio_url: DEFAULT_LMSTUDIO_URL.to_owned(),
            ollama_url: DEFAULT_OLLAMA_URL.to_owned(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: app_dir.to_path_buf(),
            memory_root: app_dir.to_path_buf(),
            db_path: app_dir.join("test.db"),
            ports: Ports::default(),
            dev_mode: DevMode::Off,
        }
    }

    #[must_use]
    pub const fn with_dev_mode(mut self, dev_mode: DevMode) -> Self {
        self.dev_mode = dev_mode;
        self
    }

    #[must_use]
    pub fn with_db_path(mut self, db_path: PathBuf) -> Self {
        self.db_path = db_path;
        self
    }

    #[must_use]
    pub fn orca_toml_path(&self) -> PathBuf {
        self.app_dir.join("orca.toml")
    }

    #[must_use]
    pub fn logs_dir(&self) -> PathBuf {
        self.app_dir.join("logs/sessions")
    }

    /// Deprecated: config docs are now embedded into the binary via
    /// `config::docs::get(name)` and `config::docs::list_basenames()`. Path
    /// returned here exists only for callers that haven't migrated yet — it
    /// will not exist on most installs.
    #[deprecated(note = "use config::docs::get(name) — config docs are embedded")]
    #[must_use]
    pub fn config_dir(&self) -> PathBuf {
        std::env::home_dir()
            .unwrap_or_default()
            .join("code/argyle-labs/orca/config")
    }

    /// Root directory for per-profile content: `~/.orca/profiles/`.
    /// Each profile's content lives under `<profiles_dir>/<profile-id>/`.
    #[must_use]
    pub fn profiles_dir(&self) -> PathBuf {
        self.app_dir.join(APP_PROFILES_DIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lmstudio_prefix() {
        let m = Model::parse("lmstudio:qwen3");
        assert!(
            matches!(m, Model::LMStudio { ref id, .. } if id == "qwen3"),
            "got: {m:?}"
        );
    }

    #[test]
    fn parse_claude_colon_prefix() {
        let m = Model::parse("claude:claude-opus-4-7");
        assert!(
            matches!(m, Model::Claude(ref s) if s == "claude-opus-4-7"),
            "got: {m:?}"
        );
    }

    #[test]
    fn parse_claude_dash_prefix() {
        let m = Model::parse("claude-sonnet-4-6");
        assert!(
            matches!(m, Model::Claude(ref s) if s == "claude-sonnet-4-6"),
            "got: {m:?}"
        );
    }

    #[test]
    fn parse_unknown_defaults_to_lmstudio() {
        let m = Model::parse("some-local-model");
        assert!(
            matches!(m, Model::LMStudio { ref id, .. } if id == "some-local-model"),
            "got: {m:?}"
        );
    }

    #[test]
    fn parse_empty_defaults_to_lmstudio() {
        let m = Model::parse("");
        assert!(
            matches!(m, Model::LMStudio { ref id, .. } if id.is_empty()),
            "got: {m:?}"
        );
    }

    // Ports resolution lives in `db::ports` because the DB is the
    // source of truth. See that module's tests for the precedence chain
    // (env > DB > const). `apply_env_overrides` is the only pure piece
    // that's testable here without a DB connection.

    #[test]
    fn apply_env_overrides_passes_through_when_unset() {
        // Don't touch env in this test — it'd race with other tests.
        // Just verify the no-op case using a sentinel base.
        let base = Ports {
            http: 11111,
            https: 22222,
            mesh: 33333,
        };
        // If env vars happen to be set in the calling shell they'd
        // override, but the typical test env has them unset. Skip the
        // assertion in that case to keep the test robust.
        let out = base.apply_env_overrides();
        if utils::env::var("ORCA_HTTP_PORT").is_none()
            && utils::env::var("ORCA_HTTPS_PORT").is_none()
            && utils::env::var("ORCA_MESH_PORT").is_none()
        {
            assert_eq!(out.http, base.http);
            assert_eq!(out.https, base.https);
            assert_eq!(out.mesh, base.mesh);
        }
    }
}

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
pub use environment::{ChildEnv, EntryPoint, EnvReport, OrcaEnv};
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
    pub env: OrcaEnv,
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
    #[must_use]
    pub fn apply_env_overrides(self, env: &OrcaEnv) -> Self {
        Self {
            http: env.http_port.unwrap_or(self.http),
            https: env.https_port.unwrap_or(self.https),
            mesh: env.mesh_port.unwrap_or(self.mesh),
        }
    }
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
    pub fn load(env: OrcaEnv) -> Result<Self> {
        let home = paths::home_env(&env);
        let app_dir = paths::state_dir_for(&home)?;
        let db_path = paths::db_path_from(env.db_path.clone(), &home)?;
        Ok(Self {
            anthropic_api_key: env
                .anthropic_api_key
                .as_ref()
                .map(|k| k.expose_secret().clone()),
            lmstudio_url: env.lmstudio_url.clone(),
            ollama_url: env.ollama_url.clone(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            memory_root: app_dir.join("memory"),
            app_dir,
            db_path,
            ports: Ports::default(),
            env,
            dev_mode: DevMode::Off,
        })
    }

    #[doc(hidden)]
    #[must_use]
    pub fn sandboxed() -> Self {
        let app_dir = utils::home::test_sandbox_home();
        Self {
            memory_root: app_dir.join("memory"),
            db_path: app_dir.join(APP_DB_FILE),
            ..Self::under(&app_dir)
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn isolated() -> Self {
        let app_dir = utils::home::test_sandbox_home().join(utils::id::new());
        if let Err(e) = std::fs::create_dir_all(&app_dir) {
            tracing::warn!(
                "could not create isolated config dir {}: {e}",
                app_dir.display()
            );
        }
        Self::under(&app_dir)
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
            env: OrcaEnv::default(),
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

    #[test]
    fn env_ports_override_the_base() {
        let base = Ports {
            http: 11111,
            https: 22222,
            mesh: 33333,
        };
        let unset = base.apply_env_overrides(&OrcaEnv::default());
        assert_eq!((unset.http, unset.https, unset.mesh), (11111, 22222, 33333));
        let env = OrcaEnv {
            https_port: Some(4443),
            ..OrcaEnv::default()
        };
        let out = base.apply_env_overrides(&env);
        assert_eq!((out.http, out.https, out.mesh), (11111, 4443, 33333));
    }
}

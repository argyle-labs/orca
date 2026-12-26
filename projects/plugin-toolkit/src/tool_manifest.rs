use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json as sj;

use crate::abi::ToolDef;
use crate::contract::ToolCtx;
use crate::contract::config::{Config, DevMode, Model, OrcaEnv, Ports};

#[must_use]
pub fn minimal_ctx(env: OrcaEnv) -> ToolCtx {
    let config = Config {
        anthropic_api_key: None,
        lmstudio_url: String::new(),
        ollama_url: String::new(),
        default_model: Model::LMStudio {
            id: String::new(),
            url: String::new(),
        },
        app_dir: std::env::temp_dir(),
        memory_root: std::env::temp_dir(),
        db_path: std::env::temp_dir().join("orca-plugin.db"),
        ports: Ports::default(),
        env,
        dev_mode: DevMode::Off,
    };
    ToolCtx::new(Arc::new(config))
}

pub fn manifest_for(dispatcher: &tool_registry::ToolDispatcher, prefix: &str) -> Result<String> {
    manifest_for_prefixes(dispatcher, &[prefix])
}

pub fn manifest_for_prefixes(
    dispatcher: &tool_registry::ToolDispatcher,
    prefixes: &[&str],
) -> Result<String> {
    let all: Vec<ToolDef> =
        sj::from_str(&(dispatcher.tool_manifest_json)()).context("parse linked tool manifest")?;
    let mine: Vec<ToolDef> = all
        .into_iter()
        .filter(|d| prefixes.iter().any(|p| d.name.starts_with(p)))
        .collect();
    sj::to_string(&mine).context("serialize tool manifest")
}

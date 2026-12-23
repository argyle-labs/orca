use std::path::Path;
use std::sync::Arc;

#[must_use]
pub fn ctx_as(dir: &Path, role: &str) -> contract::ToolCtx {
    contract::ToolCtx::new(Arc::new(contract::config::Config {
        anthropic_api_key: None,
        lmstudio_url: String::new(),
        ollama_url: String::new(),
        default_model: contract::config::Model::LMStudio {
            id: String::new(),
            url: String::new(),
        },
        app_dir: dir.to_path_buf(),
        memory_root: dir.to_path_buf(),
        db_path: dir.join("ctx.db"),
        ports: contract::config::Ports::default(),
        env: contract::config::OrcaEnv::default(),
        dev_mode: contract::config::DevMode::Off,
    }))
    .with_auth(contract::CallerIdentity {
        user_id: "u".into(),
        username: "u".into(),
        role: role.into(),
        can_mutate: false,
    })
}

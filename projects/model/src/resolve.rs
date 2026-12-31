use crate::discovery::{TaskKind, discover_all, select_for_task, to_config_model};
use anyhow::{Context, Result};
use contract::config::{Config, Model};
use db;

const KEY_AGENT_MODEL_PREFIX: &str = "agent.";
const KEY_AGENT_MODEL_SUFFIX: &str = ".model_id";

#[derive(Debug, Clone)]
pub enum Resolution {
    Local(Model),
    Server(Model),
    DelegateToAgentHost,
}

fn agent_pin_key(agent: &str) -> String {
    format!("{KEY_AGENT_MODEL_PREFIX}{agent}{KEY_AGENT_MODEL_SUFFIX}")
}

pub fn set_agent_model(agent: &str, model_id: Option<&str>) -> Result<()> {
    let conn = db::open_default()?;
    let key = agent_pin_key(agent);
    model_id.map_or_else(
        || db::settings::delete(&conn, &key).map(|_| ()),
        |id| db::settings::set(&conn, &key, id),
    )
}

pub fn get_agent_model(agent: &str) -> Result<Option<String>> {
    let conn = db::open_default()?;
    db::settings::get(&conn, &agent_pin_key(agent))
}

pub fn lookup_model_for_agent(agent: &str) -> Result<db::models::Model> {
    let conn = db::open_default()?;
    if let Some(pin) = db::settings::get(&conn, &agent_pin_key(agent))? {
        return db::models::get(&conn, &pin)?.with_context(|| {
            format!("agent '{agent}' pinned to model '{pin}' but that model does not exist")
        });
    }
    db::models::default(&conn)?
        .context("no default model installed — run `models create --is-default ...` to install one")
}

pub fn resolve(agent: &str, _config: &Config) -> Result<Resolution> {
    let row = lookup_model_for_agent(agent)?;
    if !row.enabled {
        anyhow::bail!(
            "model '{}' is disabled — enable it or pin a different model",
            row.id
        );
    }
    decide(&row)
}

pub fn decide(row: &db::models::Model) -> Result<Resolution> {
    match row.provider.as_str() {
        "lmstudio" => {
            let url = row
                .endpoint
                .clone()
                .ok_or_else(|| anyhow::anyhow!("model '{}' missing endpoint", row.id))?;
            Ok(Resolution::Local(Model::LMStudio {
                id: row.model_name.clone(),
                url,
            }))
        }
        "ollama" => {
            let url = row
                .endpoint
                .clone()
                .ok_or_else(|| anyhow::anyhow!("model '{}' missing endpoint", row.id))?;
            Ok(Resolution::Local(Model::Ollama {
                id: row.model_name.clone(),
                url,
            }))
        }
        "backend" => {
            let backend = row
                .endpoint
                .clone()
                .ok_or_else(|| anyhow::anyhow!("model '{}' names no backend", row.id))?;
            Ok(Resolution::Server(Model::Backend {
                backend,
                id: row.model_name.clone(),
            }))
        }
        "agent-host" => Ok(Resolution::DelegateToAgentHost),
        other => anyhow::bail!("unknown provider '{other}' in model '{}'", row.id),
    }
}

pub async fn resolve_model(config: &Config, task: Option<TaskKind>) -> Result<Model> {
    match &config.default_model {
        Model::Backend { backend, id } if !id.is_empty() => {
            return Ok(Model::Backend {
                backend: backend.clone(),
                id: id.clone(),
            });
        }
        Model::LMStudio { id, url } if !id.is_empty() => {
            return Ok(Model::LMStudio {
                id: id.clone(),
                url: url.clone(),
            });
        }
        Model::Ollama { id, url } if !id.is_empty() => {
            return Ok(Model::Ollama {
                id: id.clone(),
                url: url.clone(),
            });
        }
        Model::Backend { .. } | Model::LMStudio { .. } | Model::Ollama { .. } => {}
    }

    if let Ok(conn) = db::open_default()
        && let Ok(Some(row)) = db::models::default(&conn)
        && let Ok(res) = decide(&row)
        && let Resolution::Local(m) | Resolution::Server(m) = res
    {
        return Ok(m);
    }

    let available = discover_all(config).await;
    let task = task.unwrap_or(TaskKind::ToolUse);

    match select_for_task(&available, task) {
        Some(m) => Ok(to_config_model(m)),
        None => anyhow::bail!(
            "no models available — install one with `models create ...`, or start LM Studio / Ollama with a model loaded"
        ),
    }
}

#[must_use]
pub fn estimate_context_window(model: &Model) -> usize {
    use crate::discovery::classify_model;
    match model {
        Model::Backend { id, .. } | Model::LMStudio { id, .. } | Model::Ollama { id, .. } => {
            classify_model(id).context_window
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(provider: &str, endpoint: Option<&str>, name: &str) -> db::models::Model {
        db::models::Model {
            uuid: utils::id::new(),
            id: "test".into(),
            provider: provider.into(),
            endpoint: endpoint.map(str::to_owned),
            model_name: name.into(),
            is_default: true,
            enabled: true,
            created_at: String::new(),
        }
    }

    #[test]
    fn lmstudio_row_routes_local() {
        let r = decide(&row("lmstudio", Some("http://localhost:1234"), "llama3")).unwrap();
        assert!(matches!(r, Resolution::Local(Model::LMStudio { .. })));
    }

    #[test]
    fn ollama_row_routes_local() {
        let r = decide(&row("ollama", Some("http://localhost:11434"), "llama3:70b")).unwrap();
        assert!(matches!(r, Resolution::Local(Model::Ollama { .. })));
    }

    #[test]
    fn agent_host_routes_delegate() {
        let r = decide(&row("agent-host", None, "")).unwrap();
        assert!(matches!(r, Resolution::DelegateToAgentHost));
    }

    #[test]
    fn backend_row_routes_to_its_named_backend() {
        let r = decide(&row("backend", Some("remote"), "big")).unwrap();
        assert!(
            matches!(r, Resolution::Server(Model::Backend { ref backend, ref id }) if backend == "remote" && id == "big")
        );
        assert!(decide(&row("backend", None, "big")).is_err());
    }

    #[test]
    fn unknown_provider_errors() {
        assert!(decide(&row("bogus", None, "")).is_err());
    }

    #[test]
    fn local_row_missing_endpoint_errors() {
        assert!(decide(&row("lmstudio", None, "llama3")).is_err());
    }
}

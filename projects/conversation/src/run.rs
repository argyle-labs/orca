//! `agent.run` tool — one-shot agent execution. Drives the resolver
//! (`model::resolve`) and runs a `Session` or returns a delegation envelope.
//! Moved from `server::mcp::handlers::run`.

use crate::sessions::context::ProjectContext;
use crate::sessions::session::Session;
use anyhow::Result;
use contract::ToolCtx;
use derive_tool::orca_tool;
use model::buffer_sink;
use model::resolve::{self, Resolution};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(
    description = "The `agent.create` action. Only `run` today; the discriminant keeps the surface six-verb-uniform and leaves room for future create actions."
)]
pub enum AgentCreateAction {
    #[default]
    #[orca(description = "One-shot agent execution.")]
    Run,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct AgentRunArgs {
    #[arg(long, value_enum, default_value = "run")]
    #[serde(default)]
    #[schemars(description = "Which create action to run. Defaults to `run`.")]
    #[arg(help = "Which create action to run. Defaults to `run`.")]
    pub action: AgentCreateAction,
    #[arg(short, long, default_value = "wolf")]
    #[serde(default = "default_agent")]
    #[schemars(description = "Agent name (e.g. wolf, owl, fox, crow, raven, badger).")]
    #[arg(help = "Agent name (e.g. wolf, owl, fox, crow, raven, badger).")]
    pub agent: String,
    #[schemars(description = "Task or question to send to the agent.")]
    #[arg(help = "Task or question to send to the agent")]
    pub prompt: String,
}

fn default_agent() -> String {
    "wolf".to_owned()
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct AgentRunOutput {
    #[schemars(
        description = "Raw text returned by the local/server run, OR a JSON envelope `{action:\"delegate_to_claude_code\", agent, agent_prompt, task}` the caller must execute itself."
    )]
    pub output: String,
    #[schemars(
        description = "True when the output is a delegation envelope rather than completed text."
    )]
    pub delegated: bool,
}

#[orca_tool(
    id = "47999857-3a9e-73fc-8d8a-0ca818922e0b",
    domain = "agent",
    verb = "create",
    description = "[MUTATES STATE] Delegate a task to an orca agent. The model used is resolved via the `model.*` registry — per-agent pin (`agent.<name>.model_id` setting) wins, otherwise the global `is_default` model row. Prefer deterministic tools (read_doc, search_docs, list_services, etc.) over this — only use when the task genuinely needs language model reasoning. `action=run` (the default and only action) executes the agent."
)]
async fn agent_run(args: AgentRunArgs, ctx: &ToolCtx) -> Result<AgentRunOutput> {
    let AgentCreateAction::Run = args.action;
    let config = &*ctx.config;
    let agent = args.agent.as_str();
    let prompt = args.prompt.as_str();

    let full_prompt = if agent != "wolf" && agent != "orca" {
        format!("Delegate this to @{agent}: {prompt}")
    } else {
        prompt.to_owned()
    };

    let resolution = resolve::resolve(agent, config)?;

    match resolution {
        Resolution::Local(_) => {
            let out = run_session(&full_prompt, config, None).await?;
            Ok(AgentRunOutput {
                output: out,
                delegated: false,
            })
        }
        Resolution::ServerClaude(m) => {
            let out = run_session(&full_prompt, config, Some(m)).await?;
            Ok(AgentRunOutput {
                output: out,
                delegated: false,
            })
        }
        Resolution::DelegateToClaudeCode => Ok(AgentRunOutput {
            output: delegate_envelope(agent, prompt, config)?,
            delegated: true,
        }),
    }
}

async fn run_session(
    full_prompt: &str,
    config: &contract::config::Config,
    forced_model: Option<contract::config::Model>,
) -> Result<String> {
    let (sink, buf) = buffer_sink();
    let pctx = ProjectContext::default();
    let mut session =
        Session::new_with_output_and_model(config.clone(), pctx, sink, forced_model).await?;
    session.one_shot(full_prompt.to_owned()).await?;
    let bytes = buf
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn delegate_envelope(
    agent: &str,
    prompt: &str,
    config: &contract::config::Config,
) -> Result<String> {
    let agent_prompt = agents::resolve::load_agent_prompt(agent, config)
        .ok_or_else(|| anyhow::anyhow!("agent not found: {agent}"))?;
    let envelope = json!({
        "action": "delegate_to_claude_code",
        "agent": agent,
        "agent_prompt": agent_prompt,
        "task": prompt,
    });
    Ok(serde_json::to_string_pretty(&envelope)?)
}

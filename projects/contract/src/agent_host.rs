use std::collections::BTreeMap;
use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;

#[derive::orca_struct(
    copy,
    eq,
    hash,
    ord,
    rename_all = "PascalCase",
    description = "A lifecycle event an agent host runs hooks on."
)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PreCompact,
    PostCompact,
    Stop,
    Notification,
    SessionStart,
    UserPromptSubmit,
}

#[derive::orca_struct(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "How capable a model an agent asks for; the host maps it to one of its own models."
)]
pub enum ModelTier {
    #[default]
    Inherit,
    Fast,
    Balanced,
    Deep,
}

impl ModelTier {
    #[must_use]
    pub fn parse(tier: &str) -> Self {
        match tier.trim() {
            "fast" => Self::Fast,
            "balanced" => Self::Balanced,
            "deep" => Self::Deep,
            _ => Self::Inherit,
        }
    }
}

#[derive::orca_struct(eq, description = "One agent in the roster an agent host offers.")]
pub struct AgentRole {
    #[orca(description = "kebab-case agent name.")]
    pub name: String,
    pub description: String,
    #[orca(default, description = "Tools the agent may use; empty means all.")]
    pub tools: Vec<String>,
    #[orca(default)]
    pub model_tier: ModelTier,
    #[orca(description = "The agent's system prompt, markdown.")]
    pub prompt: String,
}

#[derive::orca_struct(
    eq,
    description = "A command the agent host runs on a lifecycle event."
)]
pub struct AgentHook {
    pub event: HookEvent,
    #[orca(
        default,
        description = "Tool matcher, e.g. `Write|Edit`; empty means all tools."
    )]
    pub matcher: String,
    pub command: String,
}

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
pub enum McpTransport {
    Stdio,
    Http,
}

#[derive::orca_struct(
    eq,
    no_debug,
    description = "An MCP server the agent host connects to."
)]
pub struct McpServer {
    pub name: String,
    pub transport: McpTransport,
    #[orca(optional, description = "The program a `stdio` server runs.")]
    pub command: Option<String>,
    #[orca(default)]
    pub args: Vec<String>,
    #[orca(optional, description = "The URL an `http` server answers at.")]
    pub url: Option<String>,
    #[orca(
        default,
        description = "Environment for the server, values given as secret references."
    )]
    pub env: BTreeMap<String, String>,
    #[orca(
        optional,
        description = "Bearer token the host sends to an `http` server."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub bearer_token: Option<String>,
    #[orca(
        default,
        description = "Earlier names of this server; the host removes entries under them."
    )]
    pub replaces: Vec<String>,
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServer")
            .field("name", &self.name)
            .field("transport", &self.transport)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("url", &self.url)
            .field("env", &self.env)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "<redacted>"),
            )
            .field("replaces", &self.replaces)
            .finish()
    }
}

#[derive::orca_struct(eq, default, description = "Tool permission rules.")]
pub struct AgentPermissions {
    #[orca(default)]
    pub allow: Vec<String>,
    #[orca(default)]
    pub deny: Vec<String>,
    #[orca(default)]
    pub ask: Vec<String>,
}

#[derive::orca_struct(eq, description = "Turns one agent-host plugin on or off.")]
pub struct PluginToggle {
    pub name: String,
    pub enabled: bool,
}

#[derive::orca_struct(eq, description = "Where on this machine an agent host is set up.")]
pub struct AgentHostScope {
    #[orca(description = "The user's home directory.")]
    pub home: String,
    #[orca(description = "The directory orca keeps per-project memory in.")]
    pub memory_dir: String,
}

#[derive::orca_struct(
    eq,
    no_debug,
    description = "Everything orca wants an agent host to be set up with."
)]
pub struct AgentHostConfig {
    pub scope: AgentHostScope,
    #[orca(default)]
    pub agents: Vec<AgentRole>,
    #[orca(default)]
    pub hooks: Vec<AgentHook>,
    #[orca(default)]
    pub mcp_servers: Vec<McpServer>,
    #[orca(default, description = "Global instructions, markdown.")]
    pub instructions: String,
    #[orca(default)]
    pub permissions: AgentPermissions,
    #[orca(default)]
    pub plugins: Vec<PluginToggle>,
}

impl std::fmt::Debug for AgentHostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentHostConfig")
            .field("scope", &self.scope)
            .field("agents", &self.agents.len())
            .field("hooks", &self.hooks)
            .field("mcp_servers", &self.mcp_servers)
            .field("permissions", &self.permissions)
            .field("plugins", &self.plugins)
            .finish_non_exhaustive()
    }
}

#[derive::orca_struct(eq, description = "Whether an agent host is installed here.")]
pub struct AgentHostDetection {
    pub installed: bool,
    #[orca(optional, description = "The host's configuration directory.")]
    pub config_dir: Option<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(tag = "kind")]
pub enum AgentHostChange {
    #[orca(description = "Create the directory and its parents.")]
    CreateDir {
        path: String,
    },
    #[orca(
        description = "Atomically write `contents` to `path` with unix permission bits `mode`, replacing a symlink there without following it."
    )]
    WriteFile {
        path: String,
        contents: String,
        mode: u32,
    },
    RemoveFile {
        path: String,
    },
    Rename {
        from: String,
        to: String,
    },
    #[orca(description = "Point `link` at `target`, replacing what is at `link`.")]
    Symlink {
        target: String,
        link: String,
    },
    #[orca(description = "Nothing to do for `item`; `reason` says why.")]
    Keep {
        item: String,
        reason: String,
    },
    #[orca(description = "`item` cannot be set up; `reason` says why.")]
    Refuse {
        item: String,
        reason: String,
    },
}

#[derive::orca_struct(
    eq,
    default,
    description = "The file changes that set an agent host up, in order."
)]
pub struct AgentHostPlan {
    #[orca(default)]
    pub changes: Vec<AgentHostChange>,
}

#[derive::orca_struct(eq, description = "How an agent host is set up on this machine.")]
pub struct AgentHostStatus {
    pub host: String,
    pub installed: bool,
    #[orca(
        optional,
        description = "Where the global instructions are written; absent until they are."
    )]
    pub instructions_path: Option<String>,
    #[orca(optional)]
    pub agents_dir: Option<String>,
    pub mcp_registered: bool,
}

#[derive::orca_seam(domain = "agent_host", register = register_host, deregister = deregister_host)]
pub trait AgentHost: Send + Sync {
    #[orca_seam(name)]
    fn name(&self) -> &str;

    fn detect(&self, scope: AgentHostScope) -> BoxFuture<'_, Result<AgentHostDetection>>;

    fn materialize(&self, config: AgentHostConfig) -> BoxFuture<'_, Result<AgentHostPlan>>;

    fn remove(&self, config: AgentHostConfig) -> BoxFuture<'_, Result<AgentHostPlan>>;

    fn status(&self, config: AgentHostConfig) -> BoxFuture<'_, Result<AgentHostStatus>>;

    fn mcp_servers(&self, scope: AgentHostScope) -> BoxFuture<'_, Result<Vec<McpServer>>>;
}

impl crate::host_registry::Named for dyn AgentHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn AgentHost> =
    crate::host_registry::HostRegistry::new(
        "agent host",
        "no agent host registered; install a plugin that sets one up",
    );

pub fn register_host(host: Arc<dyn AgentHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn AgentHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

fn decoded<T: serde::de::DeserializeOwned>(
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<T, JsonRpcValue> {
    serde_json::from_value(args).map_err(|e| op_error(format!("decode {op} args: {e}")))
}

pub async fn dispatch_op(
    host: &dyn AgentHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        AgentHostOp::DETECT => {
            encode_reply(&host.detect(decoded(op, args)?).await.map_err(op_failed)?)
        }
        AgentHostOp::MATERIALIZE => encode_reply(
            &host
                .materialize(decoded(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        AgentHostOp::REMOVE => {
            encode_reply(&host.remove(decoded(op, args)?).await.map_err(op_failed)?)
        }
        AgentHostOp::STATUS => {
            encode_reply(&host.status(decoded(op, args)?).await.map_err(op_failed)?)
        }
        AgentHostOp::MCP_SERVERS => encode_reply(
            &host
                .mcp_servers(decoded(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        other => Err(op_error(format!("unknown agent_host op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(&'static str);

    impl AgentHost for Fixed {
        fn name(&self) -> &str {
            self.0
        }

        fn detect(&self, scope: AgentHostScope) -> BoxFuture<'_, Result<AgentHostDetection>> {
            Box::pin(async move {
                Ok(AgentHostDetection {
                    installed: true,
                    config_dir: Some(format!("{}/.host", scope.home)),
                })
            })
        }

        fn materialize(&self, config: AgentHostConfig) -> BoxFuture<'_, Result<AgentHostPlan>> {
            Box::pin(async move {
                Ok(AgentHostPlan {
                    changes: vec![AgentHostChange::WriteFile {
                        path: format!("{}/.host/rules.md", config.scope.home),
                        contents: config.instructions,
                        mode: 0o644,
                    }],
                })
            })
        }

        fn remove(&self, config: AgentHostConfig) -> BoxFuture<'_, Result<AgentHostPlan>> {
            Box::pin(async move {
                Ok(AgentHostPlan {
                    changes: vec![AgentHostChange::RemoveFile {
                        path: format!("{}/.host/rules.md", config.scope.home),
                    }],
                })
            })
        }

        fn status(&self, _config: AgentHostConfig) -> BoxFuture<'_, Result<AgentHostStatus>> {
            Box::pin(async move {
                Ok(AgentHostStatus {
                    host: self.0.to_owned(),
                    installed: true,
                    instructions_path: None,
                    agents_dir: None,
                    mcp_registered: false,
                })
            })
        }

        fn mcp_servers(&self, _scope: AgentHostScope) -> BoxFuture<'_, Result<Vec<McpServer>>> {
            Box::pin(async {
                Ok(vec![McpServer {
                    name: "docs".to_owned(),
                    transport: McpTransport::Stdio,
                    command: Some("node".to_owned()),
                    args: Vec::new(),
                    url: None,
                    env: BTreeMap::new(),
                    bearer_token: None,
                    replaces: Vec::new(),
                }])
            })
        }
    }

    fn config() -> JsonRpcValue {
        serde_json::json!({
            "scope": { "home": "/h", "memoryDir": "/h/.orca/memory" },
            "instructions": "be kind",
        })
    }

    #[tokio::test]
    async fn every_op_round_trips_through_the_op_wire() {
        let host = Fixed("ah-wire");
        let detected: AgentHostDetection = serde_json::from_value(
            dispatch_op(
                &host,
                AgentHostOp::DETECT,
                serde_json::json!({ "home": "/h", "memoryDir": "/m" }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(detected.config_dir.as_deref(), Some("/h/.host"));
        let plan: AgentHostPlan = serde_json::from_value(
            dispatch_op(&host, AgentHostOp::MATERIALIZE, config())
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            plan.changes,
            vec![AgentHostChange::WriteFile {
                path: "/h/.host/rules.md".to_owned(),
                contents: "be kind".to_owned(),
                mode: 0o644,
            }]
        );
        let removed: AgentHostPlan = serde_json::from_value(
            dispatch_op(&host, AgentHostOp::REMOVE, config())
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(removed.changes.len(), 1);
        let status: AgentHostStatus = serde_json::from_value(
            dispatch_op(&host, AgentHostOp::STATUS, config())
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(status.host, "ah-wire");
        let servers: Vec<McpServer> = serde_json::from_value(
            dispatch_op(
                &host,
                AgentHostOp::MCP_SERVERS,
                serde_json::json!({ "home": "/h", "memoryDir": "/m" }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(servers[0].command.as_deref(), Some("node"));
        assert!(
            dispatch_op(&host, "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn hosts_register_and_deregister_by_name() {
        register_host(Arc::new(Fixed("ah-registry")));
        assert!(hosts().iter().any(|h| h.name() == "ah-registry"));
        assert!(deregister_host("ah-registry"));
        assert!(!deregister_host("ah-registry"));
    }

    #[test]
    fn model_tier_parses_known_words_and_inherits_otherwise() {
        assert_eq!(ModelTier::parse("deep"), ModelTier::Deep);
        assert_eq!(ModelTier::parse(" fast "), ModelTier::Fast);
        assert_eq!(ModelTier::parse("whatever"), ModelTier::Inherit);
    }
}

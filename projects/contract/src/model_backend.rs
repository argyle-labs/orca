use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;
use crate::types::{ToolCall, ToolDef, ToolResult};

#[orca_macros::object(copy, eq, hash, rename_all = "snake_case")]
pub enum TaskKind {
    Coding,
    Reasoning,
    ToolUse,
    Analysis,
    Chat,
}

#[orca_macros::object(verbatim)]
pub struct ModelOffer {
    pub id: String,
    pub supports_tools: bool,
    pub is_reasoning: bool,
    pub context_window: usize,
    pub preferred_tasks: Vec<TaskKind>,
    pub rank: u8,
}

#[orca_macros::object(copy, verbatim, default)]
pub struct CatalogQuery {}

#[orca_macros::object(rename_all = "snake_case")]
#[orca(tag = "role")]
pub enum PromptMessage {
    User {
        content: String,
    },
    Assistant {
        text: Option<String>,
        tool_calls: Vec<ToolCall>,
    },
    ToolResults {
        results: Vec<ToolResult>,
    },
}

#[orca_macros::object(verbatim, no_debug)]
pub struct PromptRequest {
    pub model: String,
    pub api_key: Option<String>,
    pub system: String,
    pub messages: Vec<PromptMessage>,
    pub tools: Vec<ToolDef>,
}

impl std::fmt::Debug for PromptRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptRequest")
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("messages", &self.messages.len())
            .field("tools", &self.tools.len())
            .finish_non_exhaustive()
    }
}

#[orca_macros::object(copy, eq, default, rename_all = "snake_case")]
pub enum ChatStop {
    #[default]
    EndTurn,
    ToolUse,
    MaxTokens,
}

#[orca_macros::object(verbatim, default)]
pub struct ChatReply {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub stop: ChatStop,
}

#[orca_macros::seam(
    description = "Runs prompts against a model server.",
    domain = "model_backend",
    feeds = "models",
    register = register_backend,
    deregister = deregister_backend,
)]
pub trait ModelBackendProvider: Send + Sync {
    fn name(&self) -> &str;

    fn catalog(&self, query: CatalogQuery) -> BoxFuture<'_, Result<Vec<ModelOffer>>>;

    fn chat(&self, request: PromptRequest) -> BoxFuture<'_, Result<ChatReply>>;
}

impl crate::host_registry::Named for dyn ModelBackendProvider {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn ModelBackendProvider> =
    crate::host_registry::HostRegistry::new(
        "model backend",
        "no model backend registered; install a plugin that serves models",
    );

pub fn register_backend(backend: Arc<dyn ModelBackendProvider>) {
    GLOBAL.register(backend);
}

pub fn backends() -> Vec<Arc<dyn ModelBackendProvider>> {
    GLOBAL.all()
}

pub fn deregister_backend(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_backend(name: Option<&str>) -> Result<Arc<dyn ModelBackendProvider>> {
    GLOBAL.select(name)
}

pub async fn dispatch_op(
    backend: &dyn ModelBackendProvider,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    let decode_err = |e: serde_json::Error| op_error(format!("decode {op} args: {e}"));
    match op {
        ModelBackendProviderSeam::CATALOG => {
            let query: CatalogQuery = serde_json::from_value(args).map_err(decode_err)?;
            encode_reply(&backend.catalog(query).await.map_err(op_failed)?)
        }
        ModelBackendProviderSeam::CHAT => {
            let request: PromptRequest = serde_json::from_value(args).map_err(decode_err)?;
            encode_reply(&backend.chat(request).await.map_err(op_failed)?)
        }
        other => Err(op_error(format!("unknown model_backend op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo(&'static str);

    impl ModelBackendProvider for Echo {
        fn name(&self) -> &str {
            self.0
        }

        fn catalog(&self, _query: CatalogQuery) -> BoxFuture<'_, Result<Vec<ModelOffer>>> {
            Box::pin(async {
                Ok(vec![ModelOffer {
                    id: "m1".to_owned(),
                    supports_tools: true,
                    is_reasoning: false,
                    context_window: 1000,
                    preferred_tasks: vec![TaskKind::Chat],
                    rank: 1,
                }])
            })
        }

        fn chat(&self, request: PromptRequest) -> BoxFuture<'_, Result<ChatReply>> {
            Box::pin(async move {
                Ok(ChatReply {
                    text: request.model,
                    ..ChatReply::default()
                })
            })
        }
    }

    #[tokio::test]
    async fn catalog_and_chat_round_trip_through_the_op_wire() {
        let backend = Echo("mb-wire");
        let offers: Vec<ModelOffer> = serde_json::from_value(
            dispatch_op(
                &backend,
                ModelBackendProviderSeam::CATALOG,
                serde_json::json!({}),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(offers[0].preferred_tasks, vec![TaskKind::Chat]);
        let reply: ChatReply = serde_json::from_value(
            dispatch_op(
                &backend,
                ModelBackendProviderSeam::CHAT,
                serde_json::json!({
                    "model": "m1",
                    "api_key": null,
                    "system": "",
                    "messages": [{ "role": "user", "content": "hi" }],
                    "tools": [],
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(reply.text, "m1");
        assert_eq!(reply.stop, ChatStop::EndTurn);
        assert!(
            dispatch_op(&backend, "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn a_lone_backend_is_selected_and_task_kinds_parse() {
        register_backend(Arc::new(Echo("mb-select")));
        assert_eq!(
            select_backend(Some("mb-select")).unwrap().name(),
            "mb-select"
        );
        assert!(deregister_backend("mb-select"));
        assert_eq!(TaskKind::parse("tool_use"), Ok(TaskKind::ToolUse));
        assert_eq!(TaskKind::ToolUse.as_str(), "tool_use");
        assert!(TaskKind::parse("x").is_err());
    }
}

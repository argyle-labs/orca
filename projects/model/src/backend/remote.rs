use super::{BoxFuture, ModelBackend, OutputSink, Prompt, sink_writeln};
use crate::types::{BackendResponse, Message, StopReason};
use anyhow::Result;
use contract::model_backend::{ChatStop, PromptMessage, PromptRequest, select_backend};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub struct RemoteBackend {
    backend: String,
    model: String,
    api_key: Option<String>,
}

impl RemoteBackend {
    pub fn new(
        backend: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            backend: backend.into(),
            model: model.into(),
            api_key,
        }
    }
}

fn wire_message(message: &Message) -> PromptMessage {
    match message {
        Message::User { content } => PromptMessage::User {
            content: content.clone(),
        },
        Message::Assistant { text, tool_calls } => PromptMessage::Assistant {
            text: text.clone(),
            tool_calls: tool_calls.clone(),
        },
        Message::ToolResults(results) => PromptMessage::ToolResults {
            results: results.clone(),
        },
    }
}

const fn stop_reason(stop: ChatStop) -> StopReason {
    match stop {
        ChatStop::EndTurn => StopReason::EndTurn,
        ChatStop::ToolUse => StopReason::ToolUse,
        ChatStop::MaxTokens => StopReason::MaxTokens,
    }
}

impl ModelBackend for RemoteBackend {
    fn name(&self) -> &str {
        &self.backend
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    fn is_local(&self) -> bool {
        false
    }

    fn chat<'a>(
        &'a self,
        prompt: Prompt<'a>,
        cancel: CancellationToken,
        output: &'a OutputSink,
    ) -> BoxFuture<'a, Result<BackendResponse>> {
        Box::pin(async move {
            let backend = select_backend(Some(&self.backend))?;
            let request = PromptRequest {
                model: self.model.clone(),
                api_key: self.api_key.clone(),
                system: prompt.system.to_owned(),
                messages: prompt.messages.iter().map(wire_message).collect(),
                tools: prompt.tools.to_vec(),
            };
            let reply = tokio::select! {
                reply = backend.chat(request) => reply?,
                () = cancel.cancelled() => anyhow::bail!("cancelled"),
            };
            if !reply.text.is_empty() {
                sink_writeln(output, &reply.text);
            }
            Ok(BackendResponse {
                text: reply.text,
                tool_calls: reply.tool_calls,
                input_tokens: reply.input_tokens,
                output_tokens: reply.output_tokens,
                stop_reason: stop_reason(reply.stop),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::buffer_sink;
    use contract::model_backend::{
        CatalogQuery, ChatReply, ModelBackendProvider, ModelOffer, deregister_backend,
        register_backend,
    };
    use std::sync::Arc;

    struct Echo;

    impl ModelBackendProvider for Echo {
        fn name(&self) -> &'static str {
            "remote-echo"
        }

        fn catalog(&self, _query: CatalogQuery) -> BoxFuture<'_, Result<Vec<ModelOffer>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn chat(&self, request: PromptRequest) -> BoxFuture<'_, Result<ChatReply>> {
            Box::pin(async move {
                Ok(ChatReply {
                    text: format!("{}:{}", request.model, request.messages.len()),
                    output_tokens: 3,
                    stop: ChatStop::ToolUse,
                    ..ChatReply::default()
                })
            })
        }
    }

    #[tokio::test]
    async fn a_chat_goes_to_the_named_backend_and_echoes_to_the_sink() {
        register_backend(Arc::new(Echo));
        let backend = RemoteBackend::new("remote-echo", "m", None);
        assert!(!backend.is_local());
        assert_eq!(backend.name(), "remote-echo");
        let (sink, buf) = buffer_sink();
        let messages = [Message::user("hi")];
        let reply = backend
            .chat(
                Prompt {
                    messages: &messages,
                    tools: &[],
                    system: "",
                },
                CancellationToken::new(),
                &sink,
            )
            .await
            .unwrap();
        deregister_backend("remote-echo");
        assert_eq!(reply.text, "m:1");
        assert_eq!(reply.stop_reason, StopReason::ToolUse);
        assert_eq!(reply.output_tokens, 3);
        assert!(String::from_utf8_lossy(&buf.lock().unwrap()).contains("m:1"));
    }

    #[tokio::test]
    async fn an_unregistered_backend_is_an_error() {
        let (sink, _buf) = buffer_sink();
        let backend = RemoteBackend::new("remote-missing", "m", None);
        let result = backend
            .chat(
                Prompt {
                    messages: &[],
                    tools: &[],
                    system: "",
                },
                CancellationToken::new(),
                &sink,
            )
            .await;
        assert!(result.is_err());
    }
}

use super::openai_compat::{
    ChatChunk, ModelList, OpenAiEndpoint, ToolAccumulator, apply_finish_reason, apply_usage,
    open_chat_stream, take_sse_payloads,
};
use super::{BoxFuture, ModelBackend, OutputSink, sink_write, sink_writeln};
use crate::types::BackendResponse;
use anyhow::{Context, Result, bail};
use colored::Colorize;
use futures_util::StreamExt;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use utils::http::{Client, StreamResponse};

/// Bail if no streamed chunk arrives for this long. Reasoning models can sit
/// silently producing internal tokens with no visible output; this keeps the
/// CLI from hanging forever when the server is genuinely stuck (model crashed,
/// runtime deadlocked) without penalizing legitimate slow generation —
/// chunks normally arrive ≪1s apart even on heavily-loaded local hardware.
const STREAM_INACTIVITY: Duration = Duration::from_mins(1);

/// First-chunk hint — emit a dimmed status line if no token has streamed yet
/// after this delay. Reassures the user the CLI is alive while a reasoning
/// model warms up its scratchpad.
const FIRST_CHUNK_HINT_AFTER: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub struct LMStudioBackend {
    client: Client,
    base_url: String,
    model: String,
}

impl LMStudioBackend {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        crate::ensure_crypto_provider();
        Self {
            // The shared pooled client applies a 10s connect timeout but no
            // total-request timeout, so slow local models can stream for as
            // long as they need.
            client: utils::http::shared().clone(),
            base_url: base_url.into(),
            model: model.into(),
        }
    }

    /// Fetch available model IDs from the LM Studio server.
    pub async fn list_models(&self) -> Result<Vec<String>> {
        // `send()` errors on a non-2xx status, so a failed /v1/models surfaces
        // through `?` here.
        let url = utils::url::join(&self.base_url, "v1/models");
        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .context("failed to connect to LM Studio")?;

        Ok(resp.json::<ModelList>()?.ids())
    }
}

impl ModelBackend for LMStudioBackend {
    fn name(&self) -> &'static str {
        "lmstudio"
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    fn supports_tools(&self) -> bool {
        false
    }

    fn chat<'a>(
        &'a self,
        prompt: crate::backend::Prompt<'a>,
        cancel: CancellationToken,
        output: &'a OutputSink,
    ) -> BoxFuture<'a, Result<BackendResponse>> {
        Box::pin(async move {
            let response = open_chat_stream(
                OpenAiEndpoint {
                    client: &self.client,
                    base_url: &self.base_url,
                    model: &self.model,
                    label: "LM Studio",
                },
                prompt,
                Some(0.7),
            )
            .await?;

            if !response.is_success() {
                let status = response.status();
                let text = response.text().await.unwrap_or_default();
                // Detect "model can't load" — separate from generic errors so callers
                // can distinguish "model not available" from "bad request".
                if text.contains("Failed to load model")
                    || text.contains("insufficient system resources")
                {
                    bail!(
                        "model not available: {} — it may require more memory than is currently free. \
                       Try unloading other models first.",
                        self.model
                    );
                }
                bail!("LM Studio error {status}: {text}");
            }

            parse_lmstudio_stream(response, cancel, output, &self.model).await
        })
    }
}

#[derive(Debug, Default)]
struct LmStudioStream {
    result: BackendResponse,
    reasoning: String,
    tools: ToolAccumulator,
}

impl LmStudioStream {
    fn apply(&mut self, chunk: &ChatChunk, output: &OutputSink) {
        let Some(choice) = chunk.choices.as_ref().and_then(|c| c.first()) else {
            return;
        };
        if let Some(usage) = &chunk.usage {
            apply_usage(&mut self.result, usage);
        }
        if let Some(delta) = &choice.delta {
            if let Some(thinking) = delta.reasoning_content() {
                sink_write(output, &format!("{}", thinking.dimmed()));
                self.reasoning.push_str(thinking);
            }
            if let Some(text) = delta.content() {
                sink_write(output, text);
                self.result.text.push_str(text);
            }
            for tc in delta.tool_calls.iter().flatten() {
                self.tools.push(tc, output);
            }
        }
        apply_finish_reason(&mut self.result, choice.finish_reason.as_deref());
    }

    fn finish(self, cancelled: bool, output: &OutputSink) -> Result<BackendResponse> {
        let Self {
            mut result,
            reasoning,
            tools,
        } = self;
        if result.text.is_empty() && !reasoning.is_empty() {
            result.text = reasoning;
        }
        if result.text.is_empty() && tools.is_empty() && !cancelled {
            bail!(
                "model returned an empty response — is the model loaded and responding correctly?"
            );
        }
        result.tool_calls = tools.into_calls();
        if !result.text.is_empty() || !result.tool_calls.is_empty() {
            sink_writeln(output, "");
        }
        Ok(result)
    }
}

async fn parse_lmstudio_stream(
    response: StreamResponse,
    cancel: CancellationToken,
    output: &OutputSink,
    model_id: &str,
) -> Result<BackendResponse> {
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut state = LmStudioStream::default();
    let mut got_first_chunk = false;
    let mut hinted_first_chunk_wait = false;

    loop {
        let chunk = tokio::select! {
            () = cancel.cancelled() => {
                sink_writeln(output, &format!("{}", "\n[interrupted]".yellow()));
                break;
            }
            () = tokio::time::sleep(FIRST_CHUNK_HINT_AFTER), if !got_first_chunk && !hinted_first_chunk_wait => {
                sink_writeln(
                    output,
                    &format!("{}", format!("  … waiting for first token from {model_id}").dimmed()),
                );
                hinted_first_chunk_wait = true;
                continue;
            }
            result = tokio::time::timeout(STREAM_INACTIVITY, stream.next()) => {
                match result {
                    Ok(Some(c)) => c,
                    Ok(None) => break,
                    Err(_) => bail!(
                        "lmstudio: no streamed chunk for {}s (model={model_id}) — \
                         server appears stuck. The model may be in an unbounded \
                         reasoning loop; try a more specific prompt or switch model.",
                        STREAM_INACTIVITY.as_secs(),
                    ),
                }
            }
        };
        got_first_chunk = true;
        let chunk = chunk.context("stream error")?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        for data in take_sse_payloads(&mut buffer) {
            if let Ok(event) = serde_json::from_str::<ChatChunk>(&data) {
                state.apply(&event, output);
            }
        }
    }

    state.finish(cancel.is_cancelled(), output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::ModelBackend;
    use crate::backend::openai_compat::fixtures::{self, spawn_server, sse};
    use crate::types::Message;
    use crate::types::StopReason;

    // ── construction / accessors ──────────────────────────────────────────────

    #[test]
    fn new_stores_base_url_and_model() {
        let b = LMStudioBackend::new("http://localhost:1234", "qwen3-8b");
        assert_eq!(b.base_url, "http://localhost:1234");
        assert_eq!(b.model, "qwen3-8b");
    }

    #[test]
    fn new_accepts_owned_strings() {
        let b = LMStudioBackend::new(String::from("http://host:1/"), String::from("phi"));
        assert_eq!(b.base_url, "http://host:1/");
        assert_eq!(b.model, "phi");
    }

    #[test]
    fn name_is_lmstudio() {
        let b = LMStudioBackend::new("http://localhost:1234", "m");
        assert_eq!(b.name(), "lmstudio");
    }

    #[test]
    fn model_id_returns_configured_model() {
        let b = LMStudioBackend::new("http://localhost:1234", "deepseek-r1");
        assert_eq!(b.model_id(), "deepseek-r1");
    }

    #[test]
    fn supports_tools_is_false() {
        let b = LMStudioBackend::new("http://localhost:1234", "m");
        assert!(!b.supports_tools());
    }

    // ── request body / URL construction ───────────────────────────────────────

    fn user_msg(s: &str) -> Message {
        Message::User {
            content: s.to_owned(),
        }
    }

    #[test]
    fn chat_url_is_openai_compat_completions() {
        let url = utils::url::join("http://localhost:1234", "v1/chat/completions");
        assert!(url.ends_with("/v1/chat/completions"));
    }

    #[test]
    fn list_models_url_is_well_formed() {
        assert!(utils::url::join("http://h:1", "v1/models").ends_with("/v1/models"));
        assert_eq!(
            utils::url::join("http://h:1/", "v1/models"),
            utils::url::join("http://h:1", "v1/models")
        );
    }

    // ── end-to-end over a local mock HTTP server ──────────────────────────────

    #[tokio::test]
    async fn list_models_reads_data_ids() {
        let url = spawn_server(|_p| {
            (
                200,
                r#"{"data":[{"id":"gpt-oss"},{"id":"phi"}]}"#.to_owned(),
            )
        })
        .await;
        let b = LMStudioBackend::new(url, "m");
        let models = b.list_models().await.unwrap();
        assert_eq!(models, vec!["gpt-oss".to_owned(), "phi".to_owned()]);
    }

    #[tokio::test]
    async fn list_models_empty_when_data_not_array() {
        let url = spawn_server(|_p| (200, r#"{"data":"nope"}"#.to_owned())).await;
        let b = LMStudioBackend::new(url, "m");
        let models = b.list_models().await.unwrap();
        assert!(models.is_empty());
    }

    fn chat_reply(status: u16, body: String) -> Result<BackendResponse> {
        fixtures::chat_reply(|url| LMStudioBackend::new(url, "m"), status, body)
    }

    fn run_chat(url: String) -> Result<BackendResponse> {
        fixtures::run_chat(&LMStudioBackend::new(url, "m"), user_msg("hi"))
    }

    #[test]
    fn chat_collects_streamed_text_and_usage() {
        fixtures::assert_text_and_usage(&chat_reply(200, sse(fixtures::TEXT_AND_USAGE)).unwrap());
    }

    #[test]
    fn chat_keeps_valid_fields_when_siblings_have_the_wrong_type() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| {
            let body = sse(&[
                r#"{"choices":[{"delta":{"content":"Hello","reasoning_content":5},"finish_reason":7}],"usage":"bogus"}"#,
                r#"{"choices":[{"delta":{"tool_calls":[{"index":"x","id":"c1","function":{"name":"t","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":"n","completion_tokens":3}}"#,
            ]);
            (200, body)
        }));
        let resp = run_chat(url).unwrap();
        assert_eq!(resp.text, "Hello");
        assert_eq!(resp.stop_reason, StopReason::ToolUse);
        assert_eq!(resp.output_tokens, 3);
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "t");
    }

    #[test]
    fn chat_reasoning_content_falls_back_to_text_when_content_empty() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| {
            let body = sse(&[
                r#"{"choices":[{"delta":{"reasoning_content":"thinking hard "},"finish_reason":null}]}"#,
                r#"{"choices":[{"delta":{"reasoning_content":"about it"},"finish_reason":"stop"}]}"#,
            ]);
            (200, body)
        }));
        let resp = run_chat(url).unwrap();
        assert_eq!(resp.text, "thinking hard about it");
    }

    #[test]
    fn chat_content_wins_over_reasoning() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| {
            let body = sse(&[
                r#"{"choices":[{"delta":{"reasoning_content":"scratch"},"finish_reason":null}]}"#,
                r#"{"choices":[{"delta":{"content":"answer"},"finish_reason":"stop"}]}"#,
            ]);
            (200, body)
        }));
        let resp = run_chat(url).unwrap();
        assert_eq!(resp.text, "answer");
    }

    #[test]
    fn chat_accumulates_tool_calls() {
        fixtures::assert_split_tool_call(&chat_reply(200, sse(fixtures::SPLIT_TOOL_CALL)).unwrap());
    }

    #[test]
    fn chat_tool_call_without_id_gets_generated_id() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| {
            let body = sse(&[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"noop","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
            ]);
            (200, body)
        }));
        let resp = run_chat(url).unwrap();
        assert_eq!(resp.tool_calls.len(), 1);
        assert!(!resp.tool_calls[0].id.is_empty());
        assert_eq!(resp.tool_calls[0].name, "noop");
    }

    #[test]
    fn chat_length_finish_maps_to_max_tokens() {
        fixtures::assert_length_finish(&chat_reply(200, sse(fixtures::LENGTH_FINISH)).unwrap());
    }

    #[test]
    fn chat_errors_on_non_success_status() {
        let err = chat_reply(500, "boom".to_owned()).unwrap_err();
        fixtures::assert_status_error(&err, "LM Studio", "boom");
    }

    #[test]
    fn chat_model_load_failure_gives_specific_error() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| {
            (400, "Failed to load model: out of memory".to_owned())
        }));
        let err = run_chat(url).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("model not available"), "got: {msg}");
    }

    #[test]
    fn chat_insufficient_resources_gives_specific_error() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| {
            (400, "insufficient system resources available".to_owned())
        }));
        let err = run_chat(url).unwrap_err();
        assert!(format!("{err}").contains("model not available"));
    }

    #[test]
    fn chat_empty_stream_bails() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| (200, "data: [DONE]\n".to_owned())));
        let err = run_chat(url).unwrap_err();
        assert!(format!("{err}").contains("empty response"));
    }
}

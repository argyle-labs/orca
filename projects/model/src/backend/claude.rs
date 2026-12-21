use super::openai_compat::{saturating_u32, take_sse_payloads};
use super::{BoxFuture, ModelBackend, OutputSink, serialize, sink_write, sink_writeln};
use crate::types::{BackendResponse, Message, StopReason};
use anyhow::{Context, Result, bail};
use colored::Colorize;
use contract::{ToolCall, ToolDef};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio_util::sync::CancellationToken;
use utils::http::{Client, StreamResponse};

#[derive(Debug, Serialize)]
struct MessagesRequest<'a, M, T> {
    model: &'a str,
    max_tokens: u32,
    system: &'a str,
    messages: M,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<T>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StreamEvent {
    MessageStart {
        #[serde(default)]
        message: MessageStart,
    },
    ContentBlockStart {
        #[serde(default)]
        index: usize,
        #[serde(default)]
        content_block: ContentBlock,
    },
    ContentBlockDelta {
        #[serde(default)]
        index: usize,
        #[serde(default)]
        delta: BlockDelta,
    },
    ContentBlockStop {
        #[serde(default)]
        index: usize,
    },
    MessageDelta {
        #[serde(default)]
        usage: Option<OutputUsage>,
        #[serde(default)]
        delta: MessageDeltaBody,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MessageStart {
    usage: Option<InputUsage>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct InputUsage {
    input_tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OutputUsage {
    output_tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MessageDeltaBody {
    stop_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ContentBlock {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct BlockDelta {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
    partial_json: Option<String>,
}

pub struct ClaudeBackend {
    client: Client,
    api_key: String,
    model: String,
}

impl std::fmt::Debug for ClaudeBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeBackend")
            .field("client", &self.client)
            .field("api_key", &"<redacted>")
            .field("model", &self.model)
            .finish()
    }
}

impl ClaudeBackend {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        crate::ensure_crypto_provider();
        Self {
            client: utils::http::shared().clone(),
            api_key: api_key.into(),
            model: model.into(),
        }
    }

    /// Anthropic models available for server-side use, newest-first.
    #[must_use]
    pub const fn known_models() -> &'static [&'static str] {
        &[
            "claude-sonnet-4-6",
            "claude-opus-4-7",
            "claude-haiku-4-5-20251001",
        ]
    }
}

impl ModelBackend for ClaudeBackend {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    fn is_local(&self) -> bool {
        false
    }

    fn chat<'a>(
        &'a self,
        messages: &'a [Message],
        tools: &'a [ToolDef],
        system: &'a str,
        cancel: CancellationToken,
        output: &'a OutputSink,
    ) -> BoxFuture<'a, Result<BackendResponse>> {
        Box::pin(async move {
            let body = MessagesRequest {
                model: &self.model,
                max_tokens: 8192,
                system,
                messages: serialize::anthropic_messages(messages),
                stream: true,
                tools: (!tools.is_empty()).then(|| serialize::anthropic_tools(tools)),
            };

            let response = self
                .client
                .post("https://api.anthropic.com/v1/messages")
                .header("x-api-key", &self.api_key)
                .header("anthropic-version", "2023-06-01")
                .header("content-type", "application/json")
                .json(&body)
                .send_stream()
                .await
                .context("failed to connect to Anthropic API")?;

            if !response.is_success() {
                let status = response.status();
                let text = response.text().await.unwrap_or_default();
                bail!("Anthropic API error {status}: {text}");
            }

            parse_claude_stream(response, cancel, output).await
        })
    }
}

#[derive(Debug, Default)]
struct ClaudeStream {
    result: BackendResponse,
    tool_blocks: HashMap<usize, (String, String, String)>,
}

impl ClaudeStream {
    fn apply(&mut self, event: StreamEvent, output: &OutputSink) {
        match event {
            StreamEvent::MessageStart { message } => {
                if let Some(usage) = message.usage {
                    self.result.input_tokens = saturating_u32(usage.input_tokens.unwrap_or(0));
                }
            }
            StreamEvent::ContentBlockStart {
                index,
                content_block,
            } => self.start_block(index, content_block, output),
            StreamEvent::ContentBlockDelta { index, delta } => {
                self.apply_delta(index, delta, output);
            }
            StreamEvent::ContentBlockStop { index } => {
                if let Some((id, name, json_str)) = self.tool_blocks.remove(&index) {
                    let input =
                        serde_json::from_str(&json_str).unwrap_or_else(|_| serde_json::json!({}));
                    self.result.tool_calls.push(ToolCall { id, name, input });
                }
            }
            StreamEvent::MessageDelta { usage, delta } => {
                if let Some(usage) = usage {
                    self.result.output_tokens = saturating_u32(usage.output_tokens.unwrap_or(0));
                }
                self.result.stop_reason = match delta.stop_reason.as_deref() {
                    Some("tool_use") => StopReason::ToolUse,
                    Some("max_tokens") => StopReason::MaxTokens,
                    _ => StopReason::EndTurn,
                };
            }
            StreamEvent::Other => {}
        }
    }

    fn start_block(&mut self, index: usize, block: ContentBlock, output: &OutputSink) {
        match block.kind.as_str() {
            "tool_use" => {
                let name = block.name.unwrap_or_default();
                sink_write(output, &format!("\n{}", format!("⚙ {name}").cyan()));
                self.tool_blocks
                    .insert(index, (block.id.unwrap_or_default(), name, String::new()));
            }
            "text" => {
                self.tool_blocks.remove(&index);
            }
            _ => {}
        }
    }

    fn apply_delta(&mut self, index: usize, delta: BlockDelta, output: &OutputSink) {
        match delta.kind.as_str() {
            "text_delta" => {
                if let Some(text) = delta.text {
                    sink_write(output, &text);
                    self.result.text.push_str(&text);
                }
            }
            "input_json_delta" => {
                if let (Some(partial), Some(entry)) =
                    (delta.partial_json, self.tool_blocks.get_mut(&index))
                {
                    entry.2.push_str(&partial);
                }
            }
            _ => {}
        }
    }
}

async fn parse_claude_stream(
    response: StreamResponse,
    cancel: CancellationToken,
    output: &OutputSink,
) -> Result<BackendResponse> {
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut state = ClaudeStream::default();

    loop {
        let chunk = tokio::select! {
            () = cancel.cancelled() => {
                sink_writeln(output, &format!("{}", "\n[interrupted]".yellow()));
                break;
            }
            chunk = stream.next() => {
                match chunk {
                    Some(c) => c,
                    None => break,
                }
            }
        };
        let chunk = chunk.context("stream error")?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        for data in take_sse_payloads(&mut buffer) {
            if let Ok(event) = serde_json::from_str::<StreamEvent>(&data) {
                state.apply(event, output);
            }
        }
    }

    let result = state.result;
    if !result.text.is_empty() || !result.tool_calls.is_empty() {
        sink_writeln(output, "");
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::buffer_sink;
    use serde_json::json;
    use std::io::{Read, Write as _};
    use std::net::TcpListener;

    /// Spawn a one-shot HTTP/1.1 server on 127.0.0.1 that replies to the first
    /// connection with `body` as the response body, then returns its URL.
    fn serve_once(body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                // Read request headers (until CRLFCRLF) so the client isn't reset.
                let mut buf = [0u8; 1024];
                _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                _ = stream.write_all(resp.as_bytes());
                _ = stream.flush();
            }
        });
        format!("http://{addr}/v1/messages")
    }

    /// Format a list of JSON events into an SSE body.
    fn sse<T: Serialize>(events: &[T]) -> String {
        let mut s = String::new();
        for e in events {
            s.push_str("data: ");
            s.push_str(&serde_json::to_string(e).unwrap());
            s.push_str("\n\n");
        }
        s
    }

    async fn run_stream(body: String, cancel: CancellationToken) -> BackendResponse {
        let url = serve_once(body);
        let (sink, _buf) = buffer_sink();
        let resp = Client::new()
            .post(url)
            .send_stream()
            .await
            .expect("connect to test server");
        assert!(resp.is_success());
        parse_claude_stream(resp, cancel, &sink).await.unwrap()
    }

    #[test]
    fn backend_metadata_and_known_models() {
        let b = ClaudeBackend::new("sk-test", "claude-sonnet-4-6");
        assert_eq!(b.name(), "claude");
        assert_eq!(b.model_id(), "claude-sonnet-4-6");
        assert!(!b.is_local());
        assert!(b.supports_tools());

        let models = ClaudeBackend::known_models();
        assert_eq!(models[0], "claude-sonnet-4-6");
        assert!(models.contains(&"claude-opus-4-7"));
    }

    #[tokio::test]
    async fn parses_text_and_tool_use_stream() {
        let events = vec![
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 42}}}),
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text"}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "Hello"}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": " world"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1,
                   "content_block": {"type": "tool_use", "id": "t1", "name": "get_weather"}}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "input_json_delta", "partial_json": "{\"city\":"}}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "input_json_delta", "partial_json": "\"SF\"}"}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "message_delta", "usage": {"output_tokens": 7},
                   "delta": {"stop_reason": "tool_use"}}),
        ];
        let mut body = sse(&events);
        // Exercise the ignored-line branches: non-data line, [DONE], empty data,
        // malformed JSON, and an unknown event type.
        body.push_str(": comment line\n\n");
        body.push_str("data: [DONE]\n\n");
        body.push_str("data: \n\n");
        body.push_str("data: {not json}\n\n");
        body.push_str("data: {\"type\":\"ping\"}\n\n");

        let r = run_stream(body, CancellationToken::new()).await;
        assert_eq!(r.text, "Hello world");
        assert_eq!(r.input_tokens, 42);
        assert_eq!(r.output_tokens, 7);
        assert_eq!(r.stop_reason, StopReason::ToolUse);
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.tool_calls[0].id, "t1");
        assert_eq!(r.tool_calls[0].name, "get_weather");
        assert_eq!(r.tool_calls[0].input, json!({"city": "SF"}));
    }

    #[tokio::test]
    async fn max_tokens_stop_reason_and_empty_tool_json_defaults() {
        let events = vec![
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "tool_use", "id": "t9", "name": "noargs"}}),
            // no input_json_delta at all -> accumulated json is empty -> defaults to {}
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}}),
        ];
        let r = run_stream(sse(&events), CancellationToken::new()).await;
        assert_eq!(r.stop_reason, StopReason::MaxTokens);
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.tool_calls[0].input, json!({}));
        assert!(r.text.is_empty());
    }

    #[tokio::test]
    async fn end_turn_is_the_default_stop_reason() {
        let events = vec![
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text"}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "done"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
        ];
        let r = run_stream(sse(&events), CancellationToken::new()).await;
        assert_eq!(r.text, "done");
        assert_eq!(r.stop_reason, StopReason::EndTurn);
        assert!(r.tool_calls.is_empty());
    }
}

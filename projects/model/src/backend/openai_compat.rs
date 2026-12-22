use super::{OutputSink, sink_write};
use crate::types::{BackendResponse, StopReason};
use colored::Colorize;
use contract::ToolCall;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub(super) struct OpenAiEndpoint<'a> {
    pub client: &'a utils::http::Client,
    pub base_url: &'a str,
    pub model: &'a str,
    pub label: &'a str,
}

pub(super) async fn open_chat_stream(
    endpoint: OpenAiEndpoint<'_>,
    prompt: super::Prompt<'_>,
    temperature: Option<f32>,
) -> anyhow::Result<utils::http::StreamResponse> {
    use anyhow::Context;
    let super::Prompt {
        messages,
        tools,
        system,
    } = prompt;
    let has_tools = !tools.is_empty();
    let body = ChatRequest {
        model: endpoint.model,
        messages: super::serialize::openai_messages(messages, system),
        stream: true,
        temperature,
        max_tokens: 8192,
        tools: has_tools.then(|| super::serialize::openai_tools(tools)),
        tool_choice: has_tools.then_some("auto"),
    };
    let url = utils::url::join(endpoint.base_url, "v1/chat/completions");
    endpoint
        .client
        .post(&url)
        .header("content-type", "application/json")
        .json(&body)
        .send_stream()
        .await
        .with_context(|| format!("failed to connect to {}", endpoint.label))
}

#[derive(Debug, Serialize)]
pub(super) struct ChatRequest<'a, M, T> {
    pub model: &'a str,
    pub messages: M,
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    pub max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<&'static str>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Lenient<T> {
    Valid(T),
    Invalid(serde::de::IgnoredAny),
}

impl<T> Default for Lenient<T> {
    fn default() -> Self {
        Self::Invalid(serde::de::IgnoredAny)
    }
}

impl<T> Lenient<T> {
    fn valid(self) -> Option<T> {
        match self {
            Self::Valid(value) => Some(value),
            Self::Invalid(_) => None,
        }
    }
}

fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Lenient::<T>::deserialize(deserializer)?.valid())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct ModelList {
    pub data: Lenient<Vec<Lenient<ModelEntry>>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct ModelEntry {
    pub id: Lenient<String>,
}

impl ModelList {
    pub(super) fn ids(self) -> Vec<String> {
        self.data
            .valid()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| entry.valid()?.id.valid())
            .collect()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct ChatChunk {
    #[serde(deserialize_with = "lenient")]
    pub choices: Option<Vec<Choice>>,
    #[serde(deserialize_with = "lenient")]
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct TokenUsage {
    #[serde(deserialize_with = "lenient")]
    pub prompt_tokens: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    pub completion_tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Choice {
    #[serde(deserialize_with = "lenient")]
    pub delta: Option<Delta>,
    #[serde(deserialize_with = "lenient")]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Delta {
    #[serde(deserialize_with = "lenient")]
    pub content: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub reasoning: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub thinking: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub reasoning_content: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct ToolCallDelta {
    #[serde(deserialize_with = "lenient")]
    pub index: Option<usize>,
    #[serde(deserialize_with = "lenient")]
    pub id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub function: Option<FunctionDelta>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct FunctionDelta {
    #[serde(deserialize_with = "lenient")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub arguments: Option<String>,
}

fn non_empty(s: Option<&String>) -> Option<&str> {
    s.map(String::as_str).filter(|s| !s.is_empty())
}

impl Delta {
    pub(super) fn content(&self) -> Option<&str> {
        non_empty(self.content.as_ref())
    }

    pub(super) fn reasoning(&self) -> Option<&str> {
        non_empty(self.reasoning.as_ref()).or_else(|| non_empty(self.thinking.as_ref()))
    }

    pub(super) fn reasoning_content(&self) -> Option<&str> {
        non_empty(self.reasoning_content.as_ref())
    }
}

pub(super) fn saturating_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

pub(super) fn apply_usage(result: &mut BackendResponse, usage: &TokenUsage) {
    if let Some(n) = usage.prompt_tokens {
        result.input_tokens = saturating_u32(n);
    }
    if let Some(n) = usage.completion_tokens {
        result.output_tokens = saturating_u32(n);
    }
}

pub(super) fn apply_finish_reason(result: &mut BackendResponse, reason: Option<&str>) {
    match reason {
        Some("tool_calls") => result.stop_reason = StopReason::ToolUse,
        Some("length") => result.stop_reason = StopReason::MaxTokens,
        _ => {}
    }
}

pub(super) async fn drain_sse(
    response: utils::http::StreamResponse,
    cancel: &tokio_util::sync::CancellationToken,
    output: &OutputSink,
    mut on_payload: impl FnMut(&str),
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    use futures_util::StreamExt as _;
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    loop {
        let chunk = tokio::select! {
            () = cancel.cancelled() => {
                super::sink_writeln(output, &format!("{}", "\n[interrupted]".yellow()));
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
            on_payload(&data);
        }
    }
    Ok(())
}

pub(super) fn take_sse_payloads(buffer: &mut String) -> Vec<String> {
    let mut payloads = Vec::new();
    while let Some(pos) = buffer.find('\n') {
        let line: String = buffer.drain(..=pos).collect();
        let Some(data) = line.trim().strip_prefix("data: ") else {
            continue;
        };
        if data != "[DONE]" && !data.is_empty() {
            payloads.push(data.to_owned());
        }
    }
    payloads
}

#[derive(Debug, Default)]
pub(super) struct ToolAccumulator(HashMap<usize, (String, String, String)>);

impl ToolAccumulator {
    pub(super) fn push(&mut self, delta: &ToolCallDelta, output: &OutputSink) {
        let function = delta.function.as_ref();
        let entry = self.0.entry(delta.index.unwrap_or(0)).or_insert_with(|| {
            let id = delta.id.clone().unwrap_or_default();
            let name = function.and_then(|f| f.name.clone()).unwrap_or_default();
            if !name.is_empty() {
                sink_write(output, &format!("\n{}", format!("⚙ {name}").cyan()));
            }
            (id, name, String::new())
        });
        if let Some(args) = function.and_then(|f| f.arguments.as_deref()) {
            entry.2.push_str(args);
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn into_calls(self) -> Vec<ToolCall> {
        let mut indexed: Vec<(usize, ToolCall)> = self
            .0
            .into_iter()
            .map(|(idx, (id, name, args_str))| {
                let input =
                    serde_json::from_str(&args_str).unwrap_or_else(|_| serde_json::json!({}));
                let id = if id.is_empty() { utils::id::new() } else { id };
                (idx, ToolCall { id, name, input })
            })
            .collect();
        indexed.sort_by_key(|(i, _)| *i);
        indexed.into_iter().map(|(_, tc)| tc).collect()
    }
}

#[cfg(test)]
pub(super) mod fixtures {
    use crate::types::{BackendResponse, StopReason};

    pub(in crate::backend) const TEXT_AND_USAGE: &[&str] = &[
        r#"{"choices":[{"delta":{"content":"Hello "},"finish_reason":null}]}"#,
        r#"{"choices":[{"delta":{"content":"world"},"finish_reason":null}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":11,"completion_tokens":7}}"#,
    ];

    pub(in crate::backend) fn run_chat(
        backend: &dyn crate::backend::ModelBackend,
        message: crate::types::Message,
    ) -> anyhow::Result<BackendResponse> {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (sink, _) = crate::backend::buffer_sink();
            let msgs = [message];
            backend
                .chat(
                    crate::backend::Prompt {
                        messages: &msgs,
                        tools: &[],
                        system: "sys",
                    },
                    tokio_util::sync::CancellationToken::new(),
                    &sink,
                )
                .await
        })
    }

    pub(in crate::backend) fn assert_text_and_usage(resp: &BackendResponse) {
        assert_eq!(resp.text, "Hello world");
        assert_eq!(resp.stop_reason, StopReason::EndTurn);
        assert_eq!(resp.input_tokens, 11);
        assert_eq!(resp.output_tokens, 7);
    }
}

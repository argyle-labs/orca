use super::openai_compat::{
    ChatChunk, ModelList, OpenAiEndpoint, ToolAccumulator, apply_finish_reason, apply_usage,
    drain_sse, open_chat_stream,
};
use super::{BoxFuture, ModelBackend, OutputSink, sink_write, sink_writeln};
use crate::types::BackendResponse;
use anyhow::{Context, Result, bail};
use colored::Colorize;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use utils::http::{Client, StreamResponse};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Tags {
    models: Option<Vec<TagEntry>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TagEntry {
    name: Option<String>,
}

#[derive(Debug)]
pub struct OllamaBackend {
    client: Client,
    base_url: String,
    model: String,
}

impl OllamaBackend {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        crate::ensure_crypto_provider();
        Self {
            client: utils::http::shared().clone(),
            base_url: base_url.into(),
            model: model.into(),
        }
    }

    pub async fn list_models(&self) -> Result<Vec<String>> {
        // Prefer native /api/tags endpoint; fall back to OpenAI-compat /v1/models.
        let url = utils::url::join(&self.base_url, "api/tags");
        let tags_failure = match self.client.get(&url).send().await {
            Ok(resp) => match resp.json::<Tags>() {
                Ok(Tags {
                    models: Some(models),
                }) => return Ok(models.into_iter().filter_map(|m| m.name).collect()),
                Ok(Tags { models: None }) => "no models array".to_owned(),
                Err(e) => e.to_string(),
            },
            Err(e) => e.to_string(),
        };

        let url = utils::url::join(&self.base_url, "v1/models");
        let resp = self.client.get(&url).send().await.with_context(|| {
            format!("Ollama /v1/models unreachable (and /api/tags: {tags_failure})")
        })?;
        Ok(resp.json::<ModelList>()?.ids())
    }
}

impl ModelBackend for OllamaBackend {
    fn name(&self) -> &'static str {
        "ollama"
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    // Ollama handles tool routing server-side for capable models.
    fn supports_tools(&self) -> bool {
        true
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
                    label: "Ollama",
                },
                prompt,
                None,
            )
            .await?;

            if !response.is_success() {
                let status = response.status();
                let text = response.text().await.unwrap_or_default();
                bail!("Ollama error {status}: {text}");
            }

            parse_ollama_stream(response, cancel, output).await
        })
    }
}

#[derive(Debug, Default)]
struct OllamaStream {
    result: BackendResponse,
    tools: ToolAccumulator,
    in_think_block: bool,
    think_buf: String,
    saw_stop: bool,
}

impl OllamaStream {
    fn apply(&mut self, chunk: &ChatChunk, output: &OutputSink) {
        let Some(choice) = chunk.choices.as_ref().and_then(|c| c.first()) else {
            return;
        };
        if let Some(usage) = &chunk.usage {
            apply_usage(&mut self.result, usage);
        }
        if let Some(delta) = &choice.delta {
            if let Some(thinking) = delta.reasoning() {
                sink_write(output, &format!("{}", thinking.dimmed()));
            }
            if let Some(text) = delta.content() {
                let visible = filter_think_tokens(
                    text,
                    &mut self.in_think_block,
                    &mut self.think_buf,
                    output,
                );
                if !visible.is_empty() {
                    sink_write(output, &visible);
                    self.result.text.push_str(&visible);
                }
            }
            for tc in delta.tool_calls.iter().flatten() {
                self.tools.push(tc, output);
            }
        }
        let finish_reason = choice.finish_reason.as_deref();
        apply_finish_reason(&mut self.result, finish_reason);
        if finish_reason == Some("stop") {
            self.saw_stop = true;
        }
    }
}

async fn parse_ollama_stream(
    response: StreamResponse,
    cancel: CancellationToken,
    output: &OutputSink,
) -> Result<BackendResponse> {
    let mut state = OllamaStream::default();
    drain_sse(response, &cancel, output, |data| {
        if let Ok(event) = serde_json::from_str::<ChatChunk>(data) {
            state.apply(&event, output);
        }
    })
    .await?;

    let OllamaStream {
        mut result,
        tools,
        saw_stop,
        ..
    } = state;
    if result.text.is_empty() && tools.is_empty() && !cancel.is_cancelled() && !saw_stop {
        bail!("Ollama returned an empty response — is the model loaded?");
    }

    result.tool_calls = tools.into_calls();

    if !result.text.is_empty() || !result.tool_calls.is_empty() {
        sink_writeln(output, "");
    }

    if !result.text.is_empty() {
        result.text = dedupe_paragraphs(&result.text);
    }

    Ok(result)
}

/// Pass content tokens through, stripping `<think>…</think>` blocks.
/// Returns the visible (non-thinking) portion of `chunk`.
fn filter_think_tokens(
    chunk: &str,
    in_think: &mut bool,
    buf: &mut String,
    output: &OutputSink,
) -> String {
    let mut visible = String::new();
    let mut rest = chunk;
    loop {
        if *in_think {
            if let Some((thought, after)) = rest.split_once("</think>") {
                buf.push_str(thought);
                sink_write(output, &format!("{}", buf.dimmed()));
                buf.clear();
                *in_think = false;
                rest = after;
            } else {
                buf.push_str(rest);
                break;
            }
        } else if let Some((before, after)) = rest.split_once("<think>") {
            visible.push_str(before);
            *in_think = true;
            rest = after;
        } else {
            visible.push_str(rest);
            break;
        }
    }
    visible
}

/// Remove duplicate paragraphs from a response — local models sometimes repeat themselves.
fn dedupe_paragraphs(text: &str) -> String {
    let paragraphs: Vec<&str> = text.split("\n\n").collect();
    let mut seen: Vec<&str> = Vec::new();
    let mut out: Vec<&str> = Vec::new();
    for p in &paragraphs {
        let trimmed = p.trim();
        if trimmed.is_empty() {
            out.push(p);
            continue;
        }
        // Check if this paragraph is substantially the same as one already seen
        // (exact match or starts with the same 60 chars).
        let key = trimmed
            .char_indices()
            .nth(60)
            .map_or(trimmed, |(end, _)| trimmed.get(..end).unwrap_or(trimmed));
        if seen.iter().any(|s| s.trim().starts_with(key)) {
            continue; // skip duplicate
        }
        seen.push(trimmed);
        out.push(p);
    }
    out.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::openai_compat::fixtures::{self, spawn_server, sse};
    use crate::backend::{ModelBackend, buffer_sink};
    use crate::types::Message;
    use crate::types::StopReason;

    // ── OllamaBackend construction / accessors ────────────────────────────────

    #[test]
    fn new_stores_base_url_and_model() {
        let b = OllamaBackend::new("http://localhost:11434", "qwen3:8b");
        assert_eq!(b.base_url, "http://localhost:11434");
        assert_eq!(b.model, "qwen3:8b");
    }

    #[test]
    fn new_accepts_owned_strings() {
        let b = OllamaBackend::new(String::from("http://host:1/"), String::from("llama3"));
        assert_eq!(b.base_url, "http://host:1/");
        assert_eq!(b.model, "llama3");
    }

    #[test]
    fn name_is_ollama() {
        let b = OllamaBackend::new("http://localhost:11434", "m");
        assert_eq!(b.name(), "ollama");
    }

    #[test]
    fn model_id_returns_configured_model() {
        let b = OllamaBackend::new("http://localhost:11434", "deepseek-r1:14b");
        assert_eq!(b.model_id(), "deepseek-r1:14b");
    }

    #[test]
    fn supports_tools_is_true() {
        let b = OllamaBackend::new("http://localhost:11434", "m");
        assert!(b.supports_tools());
    }

    #[test]
    fn ollama_is_local_by_default() {
        let b = OllamaBackend::new("http://localhost:11434", "m");
        assert!(b.is_local());
    }

    // ── request body / URL construction ───────────────────────────────────────

    fn user_msg(s: &str) -> Message {
        Message::User {
            content: s.to_owned(),
        }
    }

    #[test]
    fn chat_url_is_openai_compat_completions() {
        let url = utils::url::join("http://localhost:11434", "v1/chat/completions");
        assert!(url.ends_with("/v1/chat/completions"));
    }

    #[test]
    fn list_models_urls_are_well_formed() {
        assert!(utils::url::join("http://h:1", "api/tags").ends_with("/api/tags"));
        assert!(utils::url::join("http://h:1", "v1/models").ends_with("/v1/models"));
        // Trailing slash in base should not double up.
        assert_eq!(
            utils::url::join("http://h:1/", "api/tags"),
            utils::url::join("http://h:1", "api/tags")
        );
    }

    // ── filter_think_tokens ───────────────────────────────────────────────────

    fn run_filter(chunk: &str, in_think: &mut bool, buf: &mut String) -> String {
        let (sink, _) = buffer_sink();
        filter_think_tokens(chunk, in_think, buf, &sink)
    }

    #[test]
    fn filter_passes_plain_text_unchanged() {
        let mut in_think = false;
        let mut buf = String::new();
        let visible = run_filter("just some text", &mut in_think, &mut buf);
        assert_eq!(visible, "just some text");
        assert!(!in_think);
        assert!(buf.is_empty());
    }

    #[test]
    fn filter_strips_complete_think_block() {
        let mut in_think = false;
        let mut buf = String::new();
        let visible = run_filter("before<think>hidden</think>after", &mut in_think, &mut buf);
        assert_eq!(visible, "beforeafter");
        assert!(!in_think);
        assert!(buf.is_empty());
    }

    #[test]
    fn filter_enters_think_on_unterminated_open() {
        let mut in_think = false;
        let mut buf = String::new();
        let visible = run_filter("visible<think>partial thought", &mut in_think, &mut buf);
        assert_eq!(visible, "visible");
        assert!(in_think);
        assert_eq!(buf, "partial thought");
    }

    #[test]
    fn filter_resumes_across_chunk_boundary() {
        let mut in_think = false;
        let mut buf = String::new();
        // First chunk opens the think block and leaves us inside it.
        let v1 = run_filter("a<think>thinking ", &mut in_think, &mut buf);
        assert_eq!(v1, "a");
        assert!(in_think);
        // Second chunk closes it and resumes visible output.
        let v2 = run_filter("more</think>done", &mut in_think, &mut buf);
        assert_eq!(v2, "done");
        assert!(!in_think);
        assert!(buf.is_empty());
    }

    #[test]
    fn filter_starts_inside_think_block() {
        let mut in_think = true;
        let mut buf = String::new();
        let visible = run_filter("still hidden", &mut in_think, &mut buf);
        assert_eq!(visible, "");
        assert!(in_think);
        assert_eq!(buf, "still hidden");
    }

    #[test]
    fn filter_handles_multiple_think_blocks_in_one_chunk() {
        let mut in_think = false;
        let mut buf = String::new();
        let visible = run_filter(
            "x<think>a</think>y<think>b</think>z",
            &mut in_think,
            &mut buf,
        );
        assert_eq!(visible, "xyz");
        assert!(!in_think);
    }

    // ── dedupe_paragraphs ─────────────────────────────────────────────────────

    #[test]
    fn dedupe_leaves_unique_paragraphs() {
        let text = "first paragraph\n\nsecond paragraph";
        assert_eq!(dedupe_paragraphs(text), text);
    }

    #[test]
    fn dedupe_removes_exact_duplicate() {
        let text = "hello world this is a repeated line\n\nhello world this is a repeated line";
        let out = dedupe_paragraphs(text);
        assert_eq!(out, "hello world this is a repeated line");
    }

    #[test]
    fn dedupe_removes_prefix_duplicate() {
        let long = "the quick brown fox jumps over the lazy dog again and again forever";
        let text = format!("{long}\n\n{long} plus extra tail content here");
        let out = dedupe_paragraphs(&text);
        // Second paragraph shares the first 60 chars, so it is dropped.
        assert_eq!(out, long);
    }

    #[test]
    fn dedupe_preserves_blank_paragraphs() {
        let text = "alpha\n\n\n\nbeta";
        let out = dedupe_paragraphs(text);
        assert_eq!(out, text);
    }

    #[test]
    fn dedupe_empty_string_is_empty() {
        assert_eq!(dedupe_paragraphs(""), "");
    }

    // ── end-to-end over a local mock HTTP server ──────────────────────────────
    //
    // `list_models`, `chat`, and `parse_ollama_stream` all take a real
    // `StreamResponse` / go through the reqwest-backed `Client`, so we exercise
    // them against a throwaway TCP server that speaks just enough HTTP/1.1 to
    // return canned bodies. The handler routes by request path so a single
    // server can back both the native `/api/tags` and fallback `/v1/models`
    // probes in `list_models`.

    #[tokio::test]
    async fn list_models_uses_native_tags() {
        let url = spawn_server(|_path| {
            (
                200,
                r#"{"models":[{"name":"qwen3:8b"},{"name":"llama3"}]}"#.to_owned(),
            )
        })
        .await;
        let b = OllamaBackend::new(url, "m");
        let models = b.list_models().await.unwrap();
        assert_eq!(models, vec!["qwen3:8b".to_owned(), "llama3".to_owned()]);
    }

    #[tokio::test]
    async fn list_models_falls_back_to_v1_models() {
        // /api/tags 500s (send() errors) so we drop through to /v1/models.
        let url = spawn_server(|path| {
            if path.contains("api/tags") {
                (500, "nope".to_owned())
            } else {
                (
                    200,
                    r#"{"data":[{"id":"gpt-oss"},{"id":"phi"}]}"#.to_owned(),
                )
            }
        })
        .await;
        let b = OllamaBackend::new(url, "m");
        let models = b.list_models().await.unwrap();
        assert_eq!(models, vec!["gpt-oss".to_owned(), "phi".to_owned()]);
    }

    #[tokio::test]
    async fn list_models_falls_back_when_tags_is_not_json() {
        let url = spawn_server(|path| {
            if path.contains("api/tags") {
                (200, "<html>proxy</html>".to_owned())
            } else {
                (200, r#"{"data":[{"id":"phi"}]}"#.to_owned())
            }
        })
        .await;
        let b = OllamaBackend::new(url, "m");
        let models = b.list_models().await.unwrap();
        assert_eq!(models, vec!["phi".to_owned()]);
    }

    #[tokio::test]
    async fn list_models_empty_when_no_arrays() {
        let url = spawn_server(|path| {
            if path.contains("api/tags") {
                // "models" present but not an array -> as_array() is None, fall through.
                (200, r#"{"models":null}"#.to_owned())
            } else {
                // "data" present but not an array -> unwrap_or_default gives empty vec.
                (200, r#"{"data":"nope"}"#.to_owned())
            }
        })
        .await;
        let b = OllamaBackend::new(url, "m");
        let models = b.list_models().await.unwrap();
        assert!(models.is_empty());
    }

    fn chat_reply(status: u16, body: String) -> Result<BackendResponse> {
        fixtures::chat_reply(|url| OllamaBackend::new(url, "m"), status, body)
    }

    fn run_chat(url: String) -> Result<BackendResponse> {
        fixtures::run_chat(&OllamaBackend::new(url, "m"), user_msg("hi"))
    }

    #[test]
    fn chat_collects_streamed_text_and_usage() {
        fixtures::assert_text_and_usage(&chat_reply(200, sse(fixtures::TEXT_AND_USAGE)).unwrap());
    }

    #[test]
    fn chat_strips_leaked_think_blocks_from_content() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| {
            let body = sse(&[
                r#"{"choices":[{"delta":{"content":"a<think>secret</think>b"},"finish_reason":null}]}"#,
                r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            ]);
            (200, body)
        }));
        let resp = run_chat(url).unwrap();
        assert_eq!(resp.text, "ab");
    }

    #[test]
    fn chat_accumulates_tool_calls() {
        fixtures::assert_split_tool_call(&chat_reply(200, sse(fixtures::SPLIT_TOOL_CALL)).unwrap());
    }

    #[test]
    fn chat_reasoning_tokens_do_not_appear_in_text() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = rt.block_on(spawn_server(|_p| {
            let body = sse(&[
                r#"{"choices":[{"delta":{"reasoning":"pondering"},"finish_reason":null}]}"#,
                r#"{"choices":[{"delta":{"thinking":"more"},"finish_reason":null}]}"#,
                r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            ]);
            (200, body)
        }));
        // Empty visible text but a proper stop signal => clean EndTurn, no bail.
        let resp = run_chat(url).unwrap();
        assert!(resp.text.is_empty());
        assert_eq!(resp.stop_reason, StopReason::EndTurn);
    }

    #[test]
    fn chat_length_finish_maps_to_max_tokens() {
        fixtures::assert_length_finish(&chat_reply(200, sse(fixtures::LENGTH_FINISH)).unwrap());
    }

    #[test]
    fn chat_errors_on_non_success_status() {
        let err = chat_reply(500, "model exploded".to_owned()).unwrap_err();
        fixtures::assert_status_error(&err, "Ollama", "model exploded");
    }

    #[test]
    fn chat_empty_stream_without_stop_bails() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        // Only [DONE]; no content, no tool calls, no stop signal.
        let url = rt.block_on(spawn_server(|_p| (200, "data: [DONE]\n".to_owned())));
        let err = run_chat(url).unwrap_err();
        assert!(format!("{err}").contains("empty response"));
    }

    #[test]
    fn chat_dedupes_repeated_paragraphs_in_stream() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dup = "the exact same long paragraph repeated twice over and over here";
        let events = format!(
            r#"{{"choices":[{{"delta":{{"content":"{dup}\n\n{dup}"}},"finish_reason":"stop"}}]}}"#
        );
        let url = rt.block_on(spawn_server(move |_p| (200, sse(&[events.as_str()]))));
        let resp = run_chat(url).unwrap();
        assert_eq!(resp.text, dup);
    }
}

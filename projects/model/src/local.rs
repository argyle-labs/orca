use serde::{Deserialize, Serialize};
use std::time::Duration;
use utils::http::Client;

#[derive(Debug, Deserialize)]
struct ModelList {
    data: Vec<ModelEntry>,
}

#[derive(Debug, Deserialize)]
struct ModelEntry {
    id: String,
}

#[derive(Debug, Serialize)]
struct CompletionRequest<'a> {
    model: &'a str,
    messages: [ChatMessage<'a>; 1],
    stream: bool,
    max_tokens: u32,
    temperature: f32,
}

#[derive(Debug, Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, Deserialize)]
struct CompletionResponse {
    choices: Vec<CompletionChoice>,
}

#[derive(Debug, Deserialize)]
struct CompletionChoice {
    message: CompletionMessage,
}

#[derive(Debug, Deserialize)]
struct CompletionMessage {
    content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchHit {
    pub root: String,
    pub path: String,
    pub matches: Vec<String>,
}

/// A local LLM provider endpoint.
#[derive(Debug, Clone)]
pub struct LocalLlm {
    pub url: String,
    pub kind: LocalLlmKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub enum LocalLlmKind {
    LmStudio,
    Ollama,
}

impl LocalLlm {
    pub fn lmstudio(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            kind: LocalLlmKind::LmStudio,
        }
    }

    pub fn ollama(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            kind: LocalLlmKind::Ollama,
        }
    }

    fn of_kind(kind: &str, url: String) -> Self {
        if kind == "ollama" {
            Self::ollama(url)
        } else {
            Self::lmstudio(url)
        }
    }

    fn completions_url(&self) -> String {
        utils::url::join(&self.url, "v1/chat/completions")
    }
}

/// Try to discover available local LLM providers.
///
/// Returns the first reachable provider with at least one chat model.
pub async fn discover_local_llm(config: &contract::config::Config) -> Option<LocalLlm> {
    // 1. DB-registered providers
    if let Some(llm) = first_registered_provider().await {
        return Some(llm);
    }
    let lms_url = config.lmstudio_url.clone();
    let ollama_url = config.ollama_url.clone();

    let (lms, ollama) = tokio::join!(probe_lmstudio(&lms_url), probe_ollama(&ollama_url),);

    // Prefer LM Studio; fall back to Ollama
    if lms {
        return Some(LocalLlm::lmstudio(lms_url));
    }
    if ollama {
        return Some(LocalLlm::ollama(ollama_url));
    }
    None
}

async fn first_registered_provider() -> Option<LocalLlm> {
    let conn = db::open_default().ok()?;
    let providers = crate::llm::list(&conn).ok()?;
    let probes = providers
        .into_iter()
        .filter(|p| p.enabled)
        .map(|p| probe_provider(LocalLlm::of_kind(&p.kind, p.url)));
    futures_util::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .next()
}

async fn probe_provider(llm: LocalLlm) -> Option<LocalLlm> {
    let reachable = match llm.kind {
        LocalLlmKind::Ollama => probe_ollama(&llm.url).await,
        LocalLlmKind::LmStudio => probe_lmstudio(&llm.url).await,
    };
    reachable.then_some(llm)
}

fn probe_client() -> &'static Client {
    static CLIENT: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .connect_timeout(Duration::from_millis(500))
            .build()
    })
}

async fn probe_lmstudio(base_url: &str) -> bool {
    // Fast probe: give up on a dead endpoint in 500ms (connect) / 2s (total).
    let client = probe_client();

    // `send()` errors on a non-2xx status, so a bad status hits this else.
    let Ok(resp) = client
        .get(utils::url::join(base_url, "v1/models"))
        .timeout(Duration::from_secs(2))
        .send()
        .await
    else {
        return false;
    };

    resp.json::<ModelList>()
        .is_ok_and(|list| list.data.iter().any(|m| !m.id.contains("embed")))
}

async fn probe_ollama(base_url: &str) -> bool {
    // Fast probe: give up on a dead endpoint in 500ms (connect) / 2s (total).
    let client = probe_client();

    // Ollama exposes /api/tags or /v1/models (via OpenAI compat layer).
    // `send()` succeeds only on a 2xx, so reachability == `is_ok`.
    client
        .get(utils::url::join(base_url, "api/tags"))
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .is_ok()
}

/// POST a single-turn prompt to a local LLM and return the response text.
/// Returns `None` on any error, connection failure, or timeout.
pub async fn complete(llm: &LocalLlm, prompt: &str, timeout_ms: u64) -> Option<String> {
    static CLIENT: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .build()
    });

    let body = CompletionRequest {
        model: "",
        messages: [ChatMessage {
            role: "user",
            content: prompt,
        }],
        stream: false,
        max_tokens: 2000,
        temperature: 0.1,
    };

    // `send()` returns `Err` on a non-2xx status, so `.ok()?` folds the old
    // explicit status check into the `None` path.
    let resp = client
        .post(llm.completions_url())
        .header("content-type", "application/json")
        .json(&body)
        .timeout(Duration::from_millis(timeout_ms))
        .send()
        .await
        .ok()?;

    let reply: CompletionResponse = resp.json().ok()?;
    reply.choices.into_iter().next().map(|c| c.message.content)
}

/// Rerank and filter a JSON search result list using a local LLM.
///
/// Input: `[{root, path, matches}]`. Returns the same structure sorted by
/// relevance, with irrelevant entries removed. Returns `None` if no local
/// LLM is available or the response can't be parsed.
pub async fn rerank_results(
    llm: &LocalLlm,
    query: &str,
    results: &[SearchHit],
    timeout_ms: u64,
) -> Option<Vec<SearchHit>> {
    if results.is_empty() {
        return None;
    }
    let results_json = serde_json::to_string(results).ok()?;
    let prompt = format!(
        "Search query: \"{query}\"\n\n\
         Results (JSON):\n{results_json}\n\n\
         Return a JSON array of the most relevant results, sorted by relevance, \
         most relevant first. Remove results irrelevant to the query. \
         Keep the same structure: [{{\"root\":\"...\",\"path\":\"...\",\"matches\":[...]}}]. \
         Return only valid JSON, no explanation."
    );

    let text = complete(llm, &prompt, timeout_ms).await?;
    extract_json_array(&text)
}

/// Format raw text search results into a readable summary using a local LLM.
///
/// Input is the raw text from `search_docs` (path + matching lines).
/// Returns a formatted, relevance-sorted presentation, or `None` if no
/// local LLM is available.
pub async fn present_text_results(
    llm: &LocalLlm,
    query: &str,
    raw_results: &str,
    timeout_ms: u64,
) -> Option<String> {
    if raw_results.trim().is_empty() {
        return None;
    }
    let prompt = format!(
        "Search query: \"{query}\"\n\nRaw results:\n{raw_results}\n\n\
         Present the most relevant results in a concise, readable format. \
         Group related results, note what each file covers, and explain \
         relevance briefly. Omit clearly irrelevant results. \
         Prioritize signal over completeness."
    );

    complete(llm, &prompt, timeout_ms).await
}

/// Extract the first JSON array from an LLM response, handling markdown fences.
fn extract_json_array(text: &str) -> Option<Vec<SearchHit>> {
    let text = text.trim();
    let inner = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .map_or(text, |s| s.trim_start_matches('\n'))
        .trim_end_matches("```")
        .trim();

    let start = inner.find('[')?;
    let end = inner.rfind(']')?;
    let array = inner.get(start..=end)?;
    serde_json::from_str(array).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── LocalLlm constructors / kind ─────────────────────────────────────────

    #[test]
    fn lmstudio_constructor_sets_kind_and_url() {
        let llm = LocalLlm::lmstudio("http://localhost:1234");
        assert_eq!(llm.url, "http://localhost:1234");
        assert_eq!(llm.kind, LocalLlmKind::LmStudio);
    }

    #[test]
    fn ollama_constructor_sets_kind_and_url() {
        let llm = LocalLlm::ollama(String::from("http://host:11434"));
        assert_eq!(llm.url, "http://host:11434");
        assert_eq!(llm.kind, LocalLlmKind::Ollama);
    }

    #[test]
    fn kind_eq_and_clone_distinguish_variants() {
        assert_eq!(LocalLlmKind::Ollama, LocalLlmKind::Ollama.clone());
        assert_ne!(LocalLlmKind::Ollama, LocalLlmKind::LmStudio);
    }

    #[test]
    fn clone_preserves_all_fields() {
        let llm = LocalLlm::ollama("http://h:1");
        let dup = llm.clone();
        assert_eq!(dup.url, llm.url);
        assert_eq!(dup.kind, llm.kind);
    }

    // ── completions_url ──────────────────────────────────────────────────────

    #[test]
    fn completions_url_appends_openai_path() {
        let llm = LocalLlm::lmstudio("http://localhost:1234");
        assert_eq!(
            llm.completions_url(),
            "http://localhost:1234/v1/chat/completions"
        );
    }

    #[test]
    fn completions_url_does_not_double_slash_on_trailing_base() {
        let with = LocalLlm::ollama("http://h:11434/").completions_url();
        let without = LocalLlm::ollama("http://h:11434").completions_url();
        assert_eq!(with, without);
        assert!(with.ends_with("/v1/chat/completions"));
        assert!(!with.contains("//v1"));
    }

    const HIT: &str = r#"{"root":"a","path":"b","matches":["m"]}"#;

    fn hit() -> SearchHit {
        SearchHit {
            root: "a".into(),
            path: "b".into(),
            matches: vec!["m".into()],
        }
    }

    #[test]
    fn extract_plain_array() {
        assert_eq!(extract_json_array(&format!("[{HIT}]")), Some(vec![hit()]));
    }

    #[test]
    fn extract_strips_json_fence() {
        let text = format!("```json\n[{HIT}]\n```");
        assert_eq!(extract_json_array(&text), Some(vec![hit()]));
    }

    #[test]
    fn extract_strips_bare_fence() {
        let text = format!("```\n[{HIT}]\n```");
        assert_eq!(extract_json_array(&text), Some(vec![hit()]));
    }

    #[test]
    fn extract_finds_array_amid_prose() {
        let text = format!("Here are the results: [{HIT}] — done.");
        assert_eq!(extract_json_array(&text), Some(vec![hit()]));
    }

    #[test]
    fn extract_returns_none_without_brackets() {
        assert!(extract_json_array("no array here").is_none());
    }

    #[test]
    fn extract_returns_none_when_close_precedes_open() {
        assert!(extract_json_array("] then [").is_none());
    }

    #[test]
    fn extract_returns_none_on_invalid_json_inside_brackets() {
        assert!(extract_json_array("[not, valid, json]").is_none());
    }

    #[test]
    fn extract_refuses_entries_that_are_not_search_hits() {
        assert!(extract_json_array("[1,2,3]").is_none());
        assert!(
            extract_json_array(r#"[{"root":"a","path":"b","matches":[],"extra":1}]"#).is_none()
        );
    }

    #[test]
    fn extract_handles_empty_array() {
        assert_eq!(extract_json_array("[]"), Some(Vec::new()));
    }

    #[test]
    fn extract_handles_multibyte_text_around_the_array() {
        let text = format!("résumé → [{HIT}] ✓");
        assert_eq!(extract_json_array(&text), Some(vec![hit()]));
    }

    // ── async early-return guards (no network reached) ───────────────────────

    #[tokio::test]
    async fn rerank_results_empty_input_returns_none_without_calling_llm() {
        let llm = LocalLlm::ollama("http://127.0.0.1:1"); // never dialed
        let out = rerank_results(&llm, "q", &[], 10).await;
        assert!(out.is_none());
    }

    #[tokio::test]
    async fn present_text_results_blank_raw_returns_none_without_calling_llm() {
        let llm = LocalLlm::lmstudio("http://127.0.0.1:1"); // never dialed
        assert!(present_text_results(&llm, "q", "", 10).await.is_none());
        assert!(
            present_text_results(&llm, "q", "   \n\t ", 10)
                .await
                .is_none()
        );
    }

    // ── network error paths (dead endpoint → false / None) ───────────────────
    //
    // Port 1 on loopback refuses the connection immediately, so these exercise
    // the connection-failure branches deterministically and fast.

    #[tokio::test]
    async fn probe_lmstudio_unreachable_returns_false() {
        assert!(!probe_lmstudio("http://127.0.0.1:1").await);
    }

    #[tokio::test]
    async fn probe_ollama_unreachable_returns_false() {
        assert!(!probe_ollama("http://127.0.0.1:1").await);
    }

    #[tokio::test]
    async fn complete_unreachable_returns_none() {
        let llm = LocalLlm::lmstudio("http://127.0.0.1:1");
        assert!(complete(&llm, "hello", 500).await.is_none());
    }

    #[tokio::test]
    async fn rerank_results_unreachable_llm_returns_none() {
        // Non-empty input passes the early guard, then complete() fails to dial.
        let llm = LocalLlm::ollama("http://127.0.0.1:1");
        let results = vec![hit()];
        assert!(rerank_results(&llm, "q", &results, 500).await.is_none());
    }

    #[tokio::test]
    async fn present_text_results_unreachable_llm_returns_none() {
        // Non-blank raw passes the early guard, then complete() fails to dial.
        let llm = LocalLlm::lmstudio("http://127.0.0.1:1");
        assert!(
            present_text_results(&llm, "q", "some raw text", 500)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn discover_local_llm_all_unreachable_returns_none() {
        let home = std::env::temp_dir();
        let config = contract::config::Config {
            lmstudio_url: "http://127.0.0.1:1".to_owned(),
            ollama_url: "http://127.0.0.1:1".to_owned(),
            ..contract::config::Config::under(&home)
        };
        assert!(discover_local_llm(&config).await.is_none());
    }
}

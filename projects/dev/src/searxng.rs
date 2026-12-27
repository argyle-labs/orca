use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use url::Url;

use crate::web_search::{
    TimeRange, WebCategory, WebSearchBackend, WebSearchRequest, WebSearchResponse, WebSearchResult,
};

pub const CONFIG_NOUN: &str = "web_search";
pub const CONFIG_NAME: &str = "searxng";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearxngConfig {
    base_url: Url,
}

#[derive::orca_struct(deserialize_only, no_schema, no_clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearxngRow {
    base_url: String,
}

impl SearxngConfig {
    pub fn new(base_url: &str) -> Result<Self> {
        let base_url = Url::parse(base_url)
            .with_context(|| format!("SearXNG baseUrl `{base_url}` is not a URL"))?;
        ensure!(
            matches!(base_url.scheme(), "http" | "https"),
            "SearXNG baseUrl must be http or https, got `{}`",
            base_url.scheme()
        );
        ensure!(base_url.host().is_some(), "SearXNG baseUrl has no host");
        ensure!(
            base_url.query().is_none() && base_url.fragment().is_none(),
            "SearXNG baseUrl must not carry a query or fragment"
        );
        Ok(Self { base_url })
    }

    pub fn parse(json: &str) -> Result<Self> {
        let row: SearxngRow = serde_json::from_str(json).with_context(|| {
            format!("config {CONFIG_NOUN}/{CONFIG_NAME} is not a valid SearXNG row")
        })?;
        Self::new(&row.base_url)
    }

    pub fn load() -> Result<Self> {
        let row = db::pool::with_pooled_or_open(|conn| {
            db::config_store::get(conn, CONFIG_NOUN, CONFIG_NAME)
        })?;
        let Some(row) = row else {
            bail!(
                "no web search backend configured: set config {CONFIG_NOUN}/{CONFIG_NAME} to {{\"baseUrl\":\"http://<host>:<port>\"}} (the SearXNG plugin writes it when it deploys)"
            );
        };
        Self::parse(&row.json)
    }

    fn search_url(&self) -> String {
        utils::url::join(self.base_url.as_str(), "search")
    }
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct SearxngResponse {
    results: Vec<SearxngResult>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct SearxngResult {
    url: String,
    title: String,
    #[serde(default)]
    content: String,
    engine: String,
}

#[derive(Debug, Clone)]
pub struct SearxngBackend {
    config: SearxngConfig,
}

impl SearxngBackend {
    #[must_use]
    pub const fn new(config: SearxngConfig) -> Self {
        Self { config }
    }
}

const fn category_name(category: WebCategory) -> &'static str {
    match category {
        WebCategory::General => "general",
        WebCategory::It => "it",
        WebCategory::Science => "science",
        WebCategory::News => "news",
        WebCategory::Videos => "videos",
    }
}

const fn time_range_name(range: TimeRange) -> &'static str {
    match range {
        TimeRange::Day => "day",
        TimeRange::Week => "week",
        TimeRange::Month => "month",
        TimeRange::Year => "year",
    }
}

const TITLE_CHARS: usize = 300;
const SNIPPET_CHARS: usize = 2000;
const ENGINE_CHARS: usize = 64;

fn valid_result_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let web = matches!(url.scheme(), "http" | "https") && url.host().is_some();
    let no_userinfo = url.username().is_empty() && url.password().is_none();
    (web && no_userinfo).then(|| url.into())
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn into_response(query: &str, max: usize, body: SearxngResponse) -> WebSearchResponse {
    let mut results = Vec::new();
    let mut rejected: u32 = 0;
    for r in body.results {
        if results.len() >= max {
            break;
        }
        match valid_result_url(&r.url) {
            Some(url) => results.push(WebSearchResult {
                title: clip(&r.title, TITLE_CHARS),
                url,
                snippet: clip(&r.content, SNIPPET_CHARS),
                engine: clip(&r.engine, ENGINE_CHARS),
            }),
            None => rejected = rejected.saturating_add(1),
        }
    }
    WebSearchResponse {
        query: query.to_owned(),
        results,
        rejected,
    }
}

fn explain(err: net::http::HttpError) -> anyhow::Error {
    if matches!(err, net::http::HttpError::Status { status: 403, .. }) {
        return anyhow::anyhow!(
            "SearXNG refused format=json (403); enable `json` under `search.formats` in its settings.yml"
        );
    }
    anyhow::Error::new(err).context("SearXNG request failed")
}

impl WebSearchBackend for SearxngBackend {
    async fn search(&self, request: &WebSearchRequest) -> Result<WebSearchResponse> {
        let mut call = net::http::shared()
            .get(self.config.search_url())
            .query("q", request.query.as_str())
            .query("format", "json");
        if !request.categories.is_empty() {
            let names: Vec<&str> = request
                .categories
                .iter()
                .copied()
                .map(category_name)
                .collect();
            call = call.query("categories", names.join(","));
        }
        if let Some(range) = request.time_range {
            call = call.query("time_range", time_range_name(range));
        }
        let response = call.send_bytes().await.map_err(explain)?;
        let body: SearxngResponse = serde_json::from_slice(&response.body)
            .context("SearXNG returned a body that is not a search result document")?;
        Ok(into_response(&request.query, request.max_results, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn request(categories: Vec<WebCategory>, time_range: Option<TimeRange>) -> WebSearchRequest {
        WebSearchRequest {
            query: "rust grep".to_owned(),
            max_results: 2,
            categories,
            time_range,
        }
    }

    fn backend(server: &MockServer) -> Result<SearxngBackend> {
        Ok(SearxngBackend::new(SearxngConfig::new(&server.uri())?))
    }

    #[tokio::test]
    async fn results_are_typed_validated_and_capped() -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .and(query_param("q", "rust grep"))
            .and(query_param("format", "json"))
            .and(query_param("categories", "it,news"))
            .and(query_param("time_range", "week"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                r#"{"query":"rust grep","number_of_results":3,"results":[
                    {"url":"javascript:alert(1)","title":"bad","content":"x","engine":"e1","score":1.0},
                    {"url":"https://docs.rs/grep","title":"grep","content":"ripgrep as a library","engine":"duckduckgo","score":0.9},
                    {"url":"https://crates.io/crates/ignore","title":"ignore","engine":"brave"},
                    {"url":"https://example.com/c","title":"c","content":"","engine":"e3"}
                ],"answers":[]}"#,
                "application/json",
            ))
            .mount(&server)
            .await;
        let out = backend(&server)?
            .search(&request(
                vec![WebCategory::It, WebCategory::News],
                Some(TimeRange::Week),
            ))
            .await?;
        assert_eq!(out.rejected, 1);
        assert_eq!(
            out.results,
            vec![
                WebSearchResult {
                    title: "grep".into(),
                    url: "https://docs.rs/grep".into(),
                    snippet: "ripgrep as a library".into(),
                    engine: "duckduckgo".into(),
                },
                WebSearchResult {
                    title: "ignore".into(),
                    url: "https://crates.io/crates/ignore".into(),
                    snippet: String::new(),
                    engine: "brave".into(),
                },
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_disabled_json_format_is_explained() -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let err = backend(&server)?
            .search(&request(Vec::new(), None))
            .await
            .err();
        assert!(err.is_some_and(|e| e.to_string().contains("search.formats")));
        Ok(())
    }

    #[tokio::test]
    async fn a_malformed_body_is_refused() -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(r#"{"results":[{"title":1}]}"#, "application/json"),
            )
            .mount(&server)
            .await;
        assert!(
            backend(&server)?
                .search(&request(Vec::new(), None))
                .await
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn credentials_in_result_urls_are_rejected_and_long_fields_clipped() {
        let body = SearxngResponse {
            results: vec![
                SearxngResult {
                    url: "https://user:pw@example.com/".into(),
                    title: "t".into(),
                    content: String::new(),
                    engine: "e".into(),
                },
                SearxngResult {
                    url: "https://example.com/".into(),
                    title: "t".repeat(TITLE_CHARS + 50),
                    content: "s".repeat(SNIPPET_CHARS + 50),
                    engine: "e".into(),
                },
            ],
        };
        let out = into_response("q", 10, body);
        assert_eq!(out.rejected, 1);
        let kept = out
            .results
            .first()
            .map(|r| (r.title.chars().count(), r.snippet.chars().count()));
        assert_eq!(kept, Some((TITLE_CHARS, SNIPPET_CHARS)));
    }

    #[test]
    fn the_config_row_is_validated() {
        assert!(SearxngConfig::parse(r#"{"baseUrl":"http://searxng.lan:8080"}"#).is_ok());
        assert!(SearxngConfig::parse(r#"{"baseUrl":"ftp://searxng.lan"}"#).is_err());
        assert!(SearxngConfig::parse(r#"{"baseUrl":"http://h/?q=1"}"#).is_err());
        assert!(SearxngConfig::parse(r#"{"baseUrl":"http://h","extra":1}"#).is_err());
        assert!(SearxngConfig::parse("{}").is_err());
    }
}

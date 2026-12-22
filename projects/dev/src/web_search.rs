use std::future::Future;

use anyhow::{Result, ensure};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::searxng::{SearxngBackend, SearxngConfig};

pub const MAX_RESULTS_CEILING: u32 = 50;
const DEFAULT_MAX_RESULTS: u32 = 10;

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Search category.")]
pub enum WebCategory {
    #[default]
    #[orca(description = "General web results.")]
    General,
    #[orca(description = "IT and programming sources.")]
    It,
    #[orca(description = "Science sources.")]
    Science,
    #[orca(description = "News sources.")]
    News,
    #[orca(description = "Video sources.")]
    Videos,
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Restrict results to a recent period.")]
pub enum TimeRange {
    #[default]
    #[orca(description = "The last day.")]
    Day,
    #[orca(description = "The last week.")]
    Week,
    #[orca(description = "The last month.")]
    Month,
    #[orca(description = "The last year.")]
    Year,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct WebSearchArgs {
    #[orca(description = "Search query.")]
    pub query: String,
    #[arg(long)]
    #[orca(description = "Maximum results to return (1-50, default 10).")]
    pub max_results: Option<u32>,
    #[arg(long)]
    #[orca(description = "Categories to search. Default: the backend's general category.")]
    pub category: Vec<WebCategory>,
    #[arg(long)]
    #[orca(description = "Only results from this recent period.")]
    pub time_range: Option<TimeRange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchRequest {
    pub query: String,
    pub max_results: usize,
    pub categories: Vec<WebCategory>,
    pub time_range: Option<TimeRange>,
}

impl WebSearchRequest {
    pub fn from_args(args: WebSearchArgs) -> Result<Self> {
        let query = args.query.trim().to_owned();
        ensure!(!query.is_empty(), "query must not be empty");
        let max = args.max_results.unwrap_or(DEFAULT_MAX_RESULTS);
        ensure!(
            (1..=MAX_RESULTS_CEILING).contains(&max),
            "maxResults must be between 1 and {MAX_RESULTS_CEILING}, got {max}"
        );
        Ok(Self {
            query,
            max_results: usize::try_from(max)?,
            categories: args.category,
            time_range: args.time_range,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub engine: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchResponse {
    pub query: String,
    pub results: Vec<WebSearchResult>,
    #[schemars(
        description = "Backend results dropped because their URL was not a valid http(s) URL."
    )]
    pub rejected: u32,
}

pub trait WebSearchBackend {
    fn search(
        &self,
        request: &WebSearchRequest,
    ) -> impl Future<Output = Result<WebSearchResponse>> + Send;
}

#[orca_tool(
    domain = "web",
    verb = "search",
    id = "01a29bf4-3e46-7486-900d-346014acc365",
    role = "admin",
    dev_only = true,
    description = "Search the web through the configured self-hosted SearXNG instance. Returns typed results (title, url, snippet, engine); URLs are validated. Errors when no backend is configured. Dev mode only."
)]
async fn web_search(args: WebSearchArgs, _ctx: &contract::ToolCtx) -> Result<WebSearchResponse> {
    let request = WebSearchRequest::from_args(args)?;
    let config = tokio::task::spawn_blocking(SearxngConfig::load).await??;
    SearxngBackend::new(config).search(&request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_validated() {
        let args = |query: &str, max: Option<u32>| WebSearchArgs {
            query: query.to_owned(),
            max_results: max,
            ..WebSearchArgs::default()
        };
        assert!(WebSearchRequest::from_args(args("  ", None)).is_err());
        assert!(WebSearchRequest::from_args(args("rust", Some(0))).is_err());
        assert!(WebSearchRequest::from_args(args("rust", Some(MAX_RESULTS_CEILING + 1))).is_err());
        let ok = WebSearchRequest::from_args(args(" rust ", None)).ok();
        assert_eq!(
            ok.map(|r| (r.query, r.max_results)),
            Some(("rust".to_owned(), 10))
        );
    }
}

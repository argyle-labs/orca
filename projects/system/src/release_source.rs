use anyhow::{Result, bail};
use contract::config::{APP_REPO_API_URL, APP_REPO_GITEA_API_URL};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const SOURCES_NOUN: &str = "release_sources";
const SOURCES_NAME: &str = "fleet";
const FAILURE_TTL: Duration = Duration::from_mins(1);

#[derive::orca_struct(
    eq,
    hash,
    rename_all = "snake_case",
    description = "One place releases are listed and downloaded from, as its repo API base URL."
)]
pub enum ReleaseSource {
    #[orca(description = "A Gitea repo API base, `http(s)://<host>/api/v1/repos/<org>/<repo>`.")]
    Gitea(String),
    #[orca(description = "A GitHub repo API base, `https://api.github.com/repos/<org>/<repo>`.")]
    Github(String),
}

impl ReleaseSource {
    #[must_use]
    pub fn api(&self) -> &str {
        match self {
            Self::Gitea(api) | Self::Github(api) => api,
        }
    }

    #[must_use]
    pub fn defaults() -> Vec<Self> {
        vec![
            Self::Gitea(APP_REPO_GITEA_API_URL.to_owned()),
            Self::Github(APP_REPO_API_URL.to_owned()),
        ]
    }

    pub fn validate(&self) -> Result<(), String> {
        let api = self.api();
        let host = api
            .strip_prefix("https://")
            .or_else(|| api.strip_prefix("http://"));
        match host {
            Some(rest) if !rest.is_empty() && !rest.starts_with('/') => Ok(()),
            _ => Err(format!("release source URL must be http(s), got `{api}`")),
        }
    }
}

impl std::fmt::Display for ReleaseSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self {
            Self::Gitea(_) => "gitea",
            Self::Github(_) => "github",
        };
        write!(f, "{kind}={}", self.api())
    }
}

impl std::str::FromStr for ReleaseSource {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let (kind, url) = raw
            .split_once('=')
            .map_or((raw, None), |(k, u)| (k, Some(u.trim())));
        let url = |default: &str| url.unwrap_or(default).trim_end_matches('/').to_owned();
        let source = match kind.trim().to_ascii_lowercase().as_str() {
            "gitea" => Self::Gitea(url(APP_REPO_GITEA_API_URL)),
            "github" => Self::Github(url(APP_REPO_API_URL)),
            other => {
                return Err(format!(
                    "unknown release source `{other}` (want `gitea[=URL]` or `github[=URL]`)"
                ));
            }
        };
        source.validate()?;
        Ok(source)
    }
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct SourcesValue {
    sources: Vec<ReleaseSource>,
}

pub fn configured() -> Result<Vec<ReleaseSource>> {
    db::pool::Db::process().read(load)
}

pub fn set(sources: Vec<ReleaseSource>) -> Result<()> {
    db::pool::Db::process().write(|c| store(c, sources))
}

pub fn load(conn: &rusqlite::Connection) -> Result<Vec<ReleaseSource>> {
    let newest = db::config_store::newest_per_name::<SourcesValue>(conn, SOURCES_NOUN)?;
    Ok(newest
        .into_iter()
        .find(|(name, _)| name == SOURCES_NAME)
        .map(|(_, v)| v.sources)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(ReleaseSource::defaults))
}

pub fn store(conn: &rusqlite::Connection, sources: Vec<ReleaseSource>) -> Result<()> {
    if sources.is_empty() {
        bail!("at least one release source is required");
    }
    db::config_store::set_local(conn, SOURCES_NOUN, SOURCES_NAME, &SourcesValue { sources })
}

#[derive(Debug)]
pub struct FailureCache {
    ttl: Duration,
    failed_at: Mutex<HashMap<ReleaseSource, Instant>>,
}

impl FailureCache {
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            failed_at: Mutex::new(HashMap::new()),
        }
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<ReleaseSource, Instant>> {
        self.failed_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub fn is_cooling(&self, source: &ReleaseSource, now: Instant) -> bool {
        self.entries()
            .get(source)
            .is_some_and(|at| now.saturating_duration_since(*at) < self.ttl)
    }

    pub fn record_failure(&self, source: &ReleaseSource, now: Instant) {
        self.entries().insert(source.clone(), now);
    }

    pub fn record_success(&self, source: &ReleaseSource) {
        self.entries().remove(source);
    }
}

#[must_use]
pub fn failures() -> &'static FailureCache {
    static FAILURES: LazyLock<FailureCache> = LazyLock::new(|| FailureCache::new(FAILURE_TTL));
    &FAILURES
}

#[must_use]
pub fn preferred() -> ReleaseSource {
    let sources = configured().unwrap_or_else(|e| {
        tracing::warn!("release sources unreadable, using the defaults: {e:#}");
        ReleaseSource::defaults()
    });
    let now = Instant::now();
    sources
        .iter()
        .find(|s| !failures().is_cooling(s, now))
        .or_else(|| sources.first())
        .cloned()
        .unwrap_or_else(|| ReleaseSource::Github(APP_REPO_API_URL.to_owned()))
}

#[derive(Debug, Clone, Copy)]
pub struct SourceAttempt<'a> {
    pub sources: &'a [ReleaseSource],
    pub failures: &'a FailureCache,
    pub now: Instant,
}

impl SourceAttempt<'_> {
    pub async fn first_success<T, F, Fut>(self, mut attempt: F) -> Result<T>
    where
        F: FnMut(ReleaseSource) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let mut errors = Vec::new();
        for source in self.sources {
            if self.failures.is_cooling(source, self.now) {
                errors.push(format!("{}: skipped, failed recently", source.api()));
                continue;
            }
            match attempt(source.clone()).await {
                Ok(found) => {
                    self.failures.record_success(source);
                    return Ok(found);
                }
                Err(e) => {
                    self.failures.record_failure(source, self.now);
                    errors.push(format!("{}: {e:#}", source.api()));
                }
            }
        }
        bail!("every release source failed: {}", errors.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_parse_with_and_without_a_url() {
        assert_eq!(
            "gitea".parse::<ReleaseSource>(),
            Ok(ReleaseSource::Gitea(APP_REPO_GITEA_API_URL.to_owned()))
        );
        assert_eq!(
            "github=https://api.github.com/repos/o/r/".parse::<ReleaseSource>(),
            Ok(ReleaseSource::Github(
                "https://api.github.com/repos/o/r".to_owned()
            ))
        );
        assert!("gitlab".parse::<ReleaseSource>().is_err());
        assert!("gitea=ftp://x".parse::<ReleaseSource>().is_err());
        assert!("gitea=https://".parse::<ReleaseSource>().is_err());
    }

    #[tokio::test]
    async fn configured_sources_default_to_gitea_then_github_and_round_trip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            assert_eq!(configured().unwrap(), ReleaseSource::defaults());
            let order = vec![
                ReleaseSource::Github(APP_REPO_API_URL.to_owned()),
                ReleaseSource::Gitea("http://g.test/api/v1/repos/o/r".to_owned()),
            ];
            set(order.clone()).unwrap();
            assert_eq!(configured().unwrap(), order);
            assert!(set(Vec::new()).is_err());
        })
        .await;
    }
}

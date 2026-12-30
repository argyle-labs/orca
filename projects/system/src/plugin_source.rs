use anyhow::Result;
use contract::OrcaError;
use contract::config::{
    PLUGIN_SOURCE_GITEA_HOST, PLUGIN_SOURCE_GITHUB_HOST, PLUGIN_SOURCE_ORG,
    PLUGIN_SOURCE_PUBLIC_KEY,
};

use crate::release_source::ReleaseSource;

const SOURCES_NOUN: &str = "plugin_sources";
const SOURCES_NAME: &str = "fleet";

#[derive::orca_struct(
    args,
    copy,
    eq,
    hash,
    rename_all = "snake_case",
    description = "The forge API a plugin source speaks."
)]
pub enum Forge {
    Gitea,
    Github,
}

#[derive::orca_struct(
    eq,
    description = "One place plugins are discovered: every repo of `org`, or the single `repo`, on `host`. Exactly one of `org` / `repo` is set."
)]
pub struct PluginOrigin {
    pub forge: Forge,
    #[orca(
        description = "Forge host, e.g. `forge.example`; an `http(s)://` base is used as given."
    )]
    pub host: String,
    #[orca(optional, description = "Scan every repo in this org.")]
    pub org: Option<String>,
    #[orca(optional, description = "Check only this repo, `<owner>/<name>`.")]
    pub repo: Option<String>,
    #[orca(
        optional,
        description = "The minisign public key that signs this source's plugins; their signatures verify against it alone."
    )]
    pub public_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope<'a> {
    Org(&'a str),
    Repo(&'a str),
}

fn is_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_owner_repo(s: &str) -> bool {
    s.split_once('/')
        .is_some_and(|(owner, name)| is_segment(owner) && is_segment(name))
}

fn invalid(field: &str, msg: &str) -> OrcaError {
    OrcaError::invalid(msg)
        .with_code("args.invalid")
        .with_field(field)
}

impl PluginOrigin {
    #[must_use]
    pub fn org(forge: Forge, host: &str, org: &str) -> Self {
        Self {
            forge,
            host: host.to_owned(),
            org: Some(org.to_owned()),
            repo: None,
            public_key: None,
        }
    }

    #[must_use]
    pub fn repo(forge: Forge, host: &str, repo: &str) -> Self {
        Self {
            forge,
            host: host.to_owned(),
            org: None,
            repo: Some(repo.to_owned()),
            public_key: None,
        }
    }

    #[must_use]
    pub fn signed_by(self, public_key: &str) -> Self {
        Self {
            public_key: Some(public_key.to_owned()),
            ..self
        }
    }

    pub fn scope(&self) -> Result<Scope<'_>, OrcaError> {
        match (self.org.as_deref(), self.repo.as_deref()) {
            (Some(_), Some(_)) => Err(invalid("repo", "give `org` or `repo`, not both")),
            (None, None) => Err(invalid("org", "give `org` or `repo`")),
            (Some(org), None) if is_segment(org) => Ok(Scope::Org(org)),
            (Some(_), None) => Err(invalid("org", "`org` must be a single name")),
            (None, Some(repo)) if is_owner_repo(repo) => Ok(Scope::Repo(repo)),
            (None, Some(_)) => Err(invalid("repo", "`repo` must be `<owner>/<name>`")),
        }
    }

    #[must_use]
    pub fn web_base(&self) -> String {
        let host = self.host.trim_end_matches('/');
        if host.contains("://") {
            host.to_owned()
        } else {
            format!("https://{host}")
        }
    }

    #[must_use]
    pub fn api_base(&self) -> String {
        match self.forge {
            Forge::Gitea => format!("{}/api/v1", self.web_base()),
            Forge::Github if self.host == PLUGIN_SOURCE_GITHUB_HOST => {
                format!("https://api.{PLUGIN_SOURCE_GITHUB_HOST}")
            }
            Forge::Github => format!("{}/api/v3", self.web_base()),
        }
    }

    #[must_use]
    pub fn repo_url(&self, full_name: &str) -> String {
        format!("{}/{full_name}", self.web_base())
    }

    #[must_use]
    pub fn covered_repo(&self, repo_url: &str) -> Option<String> {
        let path = repo_url.strip_prefix(&format!("{}/", self.web_base()))?;
        let mut parts = path.splitn(3, '/');
        let (owner, name) = (parts.next()?, parts.next()?);
        let covered = match self.scope() {
            Ok(Scope::Org(org)) => owner == org && is_segment(name),
            Ok(Scope::Repo(repo)) => repo.split_once('/') == Some((owner, name)),
            Err(_) => false,
        };
        covered.then(|| format!("{owner}/{name}"))
    }

    #[must_use]
    pub fn covers(&self, repo_url: &str) -> bool {
        self.covered_repo(repo_url).is_some()
    }

    #[must_use]
    pub fn release_source(&self, repo_url: &str) -> Option<ReleaseSource> {
        let api = format!("{}/repos/{}", self.api_base(), self.covered_repo(repo_url)?);
        Some(match self.forge {
            Forge::Gitea => ReleaseSource::Gitea(api),
            Forge::Github => ReleaseSource::Github(api),
        })
    }

    #[must_use]
    pub fn defaults() -> Vec<Self> {
        vec![
            Self::org(Forge::Gitea, PLUGIN_SOURCE_GITEA_HOST, PLUGIN_SOURCE_ORG)
                .signed_by(PLUGIN_SOURCE_PUBLIC_KEY),
            Self::org(Forge::Github, PLUGIN_SOURCE_GITHUB_HOST, PLUGIN_SOURCE_ORG)
                .signed_by(PLUGIN_SOURCE_PUBLIC_KEY),
        ]
    }
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct SourcesValue {
    sources: Vec<PluginOrigin>,
}

pub fn configured() -> Result<Vec<PluginOrigin>> {
    let newest = db::pool::Db::process()
        .read(|c| db::config_store::newest_per_name::<SourcesValue>(c, SOURCES_NOUN))?;
    Ok(newest
        .into_iter()
        .find(|(name, _)| name == SOURCES_NAME)
        .map(|(_, v)| v.sources)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(PluginOrigin::defaults))
}

#[must_use]
pub fn configured_or_defaults() -> Vec<PluginOrigin> {
    configured().unwrap_or_else(|e| {
        tracing::warn!("plugin sources unreadable, using the defaults: {e:#}");
        PluginOrigin::defaults()
    })
}

pub fn set(sources: Vec<PluginOrigin>) -> Result<()> {
    if sources.is_empty() {
        return Err(invalid("pluginSources", "at least one plugin source is required").into());
    }
    for source in &sources {
        source.scope()?;
        if source.public_key.as_deref().is_none_or(str::is_empty) {
            return Err(invalid(
                "publicKey",
                "a plugin source needs a pinned `publicKey`; plan the source to fetch and confirm its published key",
            )
            .into());
        }
    }
    db::pool::Db::process().write(|c| {
        db::config_store::set_local(c, SOURCES_NOUN, SOURCES_NAME, &SourcesValue { sources })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_is_exactly_one_of_org_or_repo() {
        let org = PluginOrigin::org(Forge::Gitea, "forge.test", "acme");
        assert_eq!(org.scope().unwrap(), Scope::Org("acme"));
        let repo = PluginOrigin::repo(Forge::Gitea, "forge.test", "someone/tool");
        assert_eq!(repo.scope().unwrap(), Scope::Repo("someone/tool"));
        let both = PluginOrigin {
            repo: Some("a/b".to_owned()),
            ..org.clone()
        };
        assert_eq!(both.scope().unwrap_err().field.as_deref(), Some("repo"));
        let neither = PluginOrigin { org: None, ..org };
        assert_eq!(neither.scope().unwrap_err().field.as_deref(), Some("org"));
        for bad in ["tool", "a/b/c", "../x", "a/"] {
            let source = PluginOrigin::repo(Forge::Gitea, "forge.test", bad);
            assert_eq!(
                source.scope().unwrap_err().field.as_deref(),
                Some("repo"),
                "{bad}"
            );
        }
    }

    #[test]
    fn forge_adapters_map_host_to_api_and_web() {
        let gitea = PluginOrigin::org(Forge::Gitea, "forge.test", "acme");
        assert_eq!(gitea.api_base(), "https://forge.test/api/v1");
        assert_eq!(gitea.repo_url("acme/nut"), "https://forge.test/acme/nut");
        let hub = PluginOrigin::org(Forge::Github, PLUGIN_SOURCE_GITHUB_HOST, "acme");
        assert_eq!(
            hub.api_base(),
            format!("https://api.{PLUGIN_SOURCE_GITHUB_HOST}")
        );
        let local = PluginOrigin::org(Forge::Gitea, "http://127.0.0.1:9/", "acme");
        assert_eq!(local.api_base(), "http://127.0.0.1:9/api/v1");
    }

    #[test]
    fn a_source_covers_only_its_org_or_repo() {
        let org = PluginOrigin::org(Forge::Gitea, "forge.test", "acme");
        assert!(org.covers("https://forge.test/acme/nut"));
        assert!(!org.covers("https://forge.test/acme.evil/nut"));
        assert!(!org.covers("https://forge.test.evil/acme/nut"));
        assert!(!org.covers("https://forge.test/evil/nut"));
        let repo = PluginOrigin::repo(Forge::Gitea, "forge.test", "someone/tool");
        assert!(repo.covers("https://forge.test/someone/tool"));
        assert!(!repo.covers("https://forge.test/someone/other"));
    }

    #[test]
    fn a_covered_repo_downloads_from_its_own_source_api() {
        let repo = PluginOrigin::repo(Forge::Gitea, "http://127.0.0.1:9", "someone/tool");
        assert_eq!(
            repo.release_source("http://127.0.0.1:9/someone/tool/tree/main"),
            Some(ReleaseSource::Gitea(
                "http://127.0.0.1:9/api/v1/repos/someone/tool".to_owned()
            ))
        );
        assert_eq!(
            repo.release_source("http://127.0.0.1:9/someone/other"),
            None
        );
        let hub = PluginOrigin::org(Forge::Github, PLUGIN_SOURCE_GITHUB_HOST, "acme");
        assert_eq!(
            hub.release_source(&format!("https://{PLUGIN_SOURCE_GITHUB_HOST}/acme/nut")),
            Some(ReleaseSource::Github(format!(
                "https://api.{PLUGIN_SOURCE_GITHUB_HOST}/repos/acme/nut"
            )))
        );
    }

    #[tokio::test]
    async fn configured_sources_default_then_round_trip_and_reject_invalid() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            assert_eq!(configured().unwrap(), PluginOrigin::defaults());
            let unkeyed = PluginOrigin::repo(Forge::Github, "forge.test", "o/r");
            let err = set(vec![unkeyed.clone()]).unwrap_err();
            assert!(format!("{err:#}").contains("publicKey"), "{err:#}");
            let order = vec![unkeyed.signed_by("RWkey")];
            set(order.clone()).unwrap();
            assert_eq!(configured().unwrap(), order);
            assert!(set(Vec::new()).is_err());
            let bad = PluginOrigin {
                org: Some("o".to_owned()),
                ..order[0].clone()
            };
            assert!(set(vec![bad]).is_err());
        })
        .await;
    }
}

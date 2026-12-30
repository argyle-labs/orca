use std::sync::LazyLock;

use anyhow::{Context, Result};
use contract::OrcaError;

pub use crate::forge::Forge;
use crate::release_source::ReleaseSource;

const SOURCES_NOUN: &str = "plugin_sources";
const SOURCES_NAME: &str = "fleet";
const DEFAULT_SOURCES: &str = include_str!("default_plugin_sources.json");
const METADATA_HOSTS: &[&str] = &["metadata", "metadata.google.internal"];

#[derive::orca_struct(
    eq,
    description = "One place plugins are discovered: every repo of `org`, or the single `repo`, on `host`. Exactly one of `org` / `repo` is set."
)]
pub struct PluginOrigin {
    pub forge: Forge,
    #[orca(
        description = "Forge host, e.g. `forge.example`, or an `https://` base. Plain `http://` is accepted only for loopback hosts."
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
    #[orca(
        optional,
        description = "Name of the orca secret holding this source's API token; it is sent only to this source's hosts."
    )]
    pub token_ref: Option<String>,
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

fn is_link_local_v6(ip: std::net::Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

fn is_blocked(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(d) => METADATA_HOSTS.contains(&d.to_ascii_lowercase().as_str()),
        url::Host::Ipv4(ip) => ip.is_link_local() || ip.is_unspecified(),
        url::Host::Ipv6(ip) => {
            is_link_local_v6(*ip)
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_link_local() || v4.is_unspecified())
        }
    }
}

fn is_loopback(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    }
}

static DEFAULTS: LazyLock<Vec<PluginOrigin>> =
    LazyLock::new(|| serde_json::from_str(DEFAULT_SOURCES).unwrap_or_default());

#[derive(Debug, Clone)]
pub struct SourceToken {
    hosts: Vec<String>,
    token: utils::secret::Secret<String>,
}

impl SourceToken {
    #[must_use]
    pub fn none() -> Self {
        Self {
            hosts: Vec::new(),
            token: utils::secret::Secret::new(String::new()),
        }
    }

    #[must_use]
    pub fn for_url(&self, url: &str) -> &str {
        if crate::forge::is_on_hosts(url, &self.hosts) {
            self.token.expose_secret()
        } else {
            ""
        }
    }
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
            token_ref: None,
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
            token_ref: None,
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

    pub fn base_url(&self) -> Result<url::Url, OrcaError> {
        let raw = self.host.trim();
        let raw = if raw.contains("://") {
            raw.to_owned()
        } else {
            format!("https://{raw}")
        };
        let url =
            url::Url::parse(&raw).map_err(|_| invalid("host", "`host` is not a forge host"))?;
        let host = url
            .host()
            .ok_or_else(|| invalid("host", "`host` names no host"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("host", "`host` must not carry credentials"));
        }
        if url.query().is_some() || url.fragment().is_some() || url.path() != "/" {
            return Err(invalid(
                "host",
                "`host` must be a bare host, without a path",
            ));
        }
        if is_blocked(&host) {
            return Err(invalid(
                "host",
                "`host` must not be a link-local or metadata address",
            ));
        }
        match url.scheme() {
            "https" => Ok(url),
            "http" if is_loopback(&host) => Ok(url),
            _ => Err(invalid(
                "host",
                "`host` must be https; plain http is allowed only on loopback",
            )),
        }
    }

    pub fn validate(&self) -> Result<Scope<'_>, OrcaError> {
        self.base_url()?;
        if let Some(name) = self.token_ref.as_deref() {
            secrets::ensure_valid_name(name).map_err(|e| invalid("tokenRef", &format!("{e:#}")))?;
        }
        self.scope()
    }

    #[must_use]
    pub fn web_base(&self) -> String {
        self.base_url().map_or_else(
            |_| self.host.trim_end_matches('/').to_owned(),
            |u| u.as_str().trim_end_matches('/').to_owned(),
        )
    }

    pub fn api_base(&self) -> Result<String, OrcaError> {
        Ok(self.forge.api_base(&self.base_url()?))
    }

    #[must_use]
    pub fn repo_url(&self, full_name: &str) -> String {
        format!("{}/{full_name}", self.web_base())
    }

    #[must_use]
    pub fn same_place(&self, other: &Self) -> bool {
        self.forge == other.forge
            && self.web_base() == other.web_base()
            && self.org == other.org
            && self.repo == other.repo
    }

    #[must_use]
    pub fn covered_repo(&self, repo_url: &str) -> Option<String> {
        let base = self.base_url().ok()?;
        let path = repo_url.strip_prefix(&format!("{}/", base.as_str().trim_end_matches('/')))?;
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
        let api = crate::forge::repo_api(&self.api_base().ok()?, &self.covered_repo(repo_url)?);
        Some(match self.forge {
            Forge::Gitea => ReleaseSource::Gitea(api),
            Forge::Github => ReleaseSource::Github(api),
        })
    }

    pub async fn token(&self, shared_token: &str) -> Result<SourceToken> {
        let web = self.base_url()?;
        let token = match self.token_ref.as_deref() {
            Some(name) => {
                secrets::resolve(name)
                    .await
                    .with_context(|| format!("token for plugin source {}", self.web_base()))?
                    .1
            }
            None if self.forge.takes_shared_token(&web) => shared_token.to_owned(),
            None => String::new(),
        };
        Ok(SourceToken {
            hosts: self.forge.token_hosts(&web),
            token: utils::secret::Secret::new(token),
        })
    }

    #[must_use]
    pub fn defaults() -> Vec<Self> {
        DEFAULTS.clone()
    }

    #[must_use]
    pub fn default_public_key() -> Option<String> {
        DEFAULTS.iter().find_map(|s| s.public_key.clone())
    }

    #[must_use]
    pub fn signing_keys(sources: &[Self], repo_url: Option<&str>) -> Vec<String> {
        let covering: Vec<String> = repo_url
            .map(|url| {
                sources
                    .iter()
                    .filter(|s| s.covers(url))
                    .filter_map(|s| s.public_key.clone())
                    .collect()
            })
            .unwrap_or_default();
        if covering.is_empty() {
            Self::default_public_key().into_iter().collect()
        } else {
            covering
        }
    }
}

fn seeded_from(release_sources: &[ReleaseSource]) -> Vec<PluginOrigin> {
    let defaults = PluginOrigin::defaults();
    let Some(template) = defaults.first().cloned() else {
        return defaults;
    };
    let from_release = release_sources.iter().filter_map(|s| {
        let forge = match s {
            ReleaseSource::Gitea(_) => Forge::Gitea,
            ReleaseSource::Github(_) => Forge::Github,
        };
        let web = forge.web_base_of_api(s.host_api())?;
        Some(PluginOrigin {
            forge,
            host: web.strip_prefix("https://").unwrap_or(&web).to_owned(),
            ..template.clone()
        })
    });
    let mut seeded: Vec<PluginOrigin> = Vec::new();
    for source in from_release.chain(defaults) {
        if source.validate().is_ok() && !seeded.iter().any(|s| s.same_place(&source)) {
            seeded.push(source);
        }
    }
    seeded
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct SourcesValue {
    sources: Vec<PluginOrigin>,
}

pub fn configured() -> Result<Vec<PluginOrigin>> {
    let newest = db::pool::Db::process()
        .read(|c| db::config_store::newest_per_name::<SourcesValue>(c, SOURCES_NOUN))?;
    if let Some(stored) = newest
        .into_iter()
        .find(|(name, _)| name == SOURCES_NAME)
        .map(|(_, v)| v.sources)
        .filter(|s| !s.is_empty())
    {
        return Ok(stored);
    }
    let seeded = seeded_from(&crate::release_source::configured()?);
    let stored = db::pool::Db::process().write(|c| {
        db::config_store::set_local(
            c,
            SOURCES_NOUN,
            SOURCES_NAME,
            &SourcesValue {
                sources: seeded.clone(),
            },
        )
    });
    if let Err(e) = stored {
        tracing::warn!("could not seed plugin sources from release sources: {e:#}");
    }
    Ok(seeded)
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
        source.validate()?;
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
    fn hosts_must_be_bare_https_or_loopback_http() {
        for ok in [
            "forge.test",
            "https://forge.test/",
            "https://forge.test:8443",
            "http://127.0.0.1:9",
            "http://localhost:9",
            "http://[::1]:9",
        ] {
            let source = PluginOrigin::org(Forge::Gitea, ok, "acme");
            assert!(source.validate().is_ok(), "{ok}");
        }
        for bad in [
            "http://forge.test",
            "https://user:pw@forge.test",
            "https://forge.test/sub",
            "https://forge.test/?q=1",
            "https://forge.test/#f",
            "https://[::ffff:a9fe:a9fe]",
            "https://[fe80::1]",
            "https://metadata.google.internal",
            "ftp://forge.test",
            "",
        ] {
            let source = PluginOrigin::org(Forge::Gitea, bad, "acme");
            assert_eq!(
                source.validate().unwrap_err().field.as_deref(),
                Some("host"),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_token_ref_must_name_a_secret() {
        let source = PluginOrigin {
            token_ref: Some("../bad name".to_owned()),
            ..PluginOrigin::org(Forge::Github, "ghe.test", "acme")
        };
        assert_eq!(
            source.validate().unwrap_err().field.as_deref(),
            Some("tokenRef")
        );
    }

    #[test]
    fn forge_adapters_map_host_to_api_and_web() {
        let gitea = PluginOrigin::org(Forge::Gitea, "forge.test", "acme");
        assert_eq!(gitea.api_base().unwrap(), "https://forge.test/api/v1");
        assert_eq!(gitea.repo_url("acme/nut"), "https://forge.test/acme/nut");
        let enterprise = PluginOrigin::org(Forge::Github, "ghe.test", "acme");
        assert_eq!(enterprise.api_base().unwrap(), "https://ghe.test/api/v3");
        let local = PluginOrigin::org(Forge::Gitea, "http://127.0.0.1:9/", "acme");
        assert_eq!(local.api_base().unwrap(), "http://127.0.0.1:9/api/v1");
    }

    #[test]
    fn the_same_place_ignores_how_the_host_is_written() {
        let bare = PluginOrigin::org(Forge::Gitea, "Forge.Test", "acme");
        let full = PluginOrigin::org(Forge::Gitea, "https://forge.test/", "acme");
        assert!(bare.same_place(&full));
        assert!(!bare.same_place(&PluginOrigin::org(Forge::Github, "forge.test", "acme")));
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
        let unsafe_host = PluginOrigin::org(Forge::Gitea, "http://forge.test", "acme");
        assert!(!unsafe_host.covers("http://forge.test/acme/nut"));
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
    }

    #[test]
    fn signing_keys_come_from_the_covering_source_or_the_default() {
        let own = PluginOrigin::org(Forge::Gitea, "forge.test", "acme").signed_by("RWown");
        let sources = [own];
        assert_eq!(
            PluginOrigin::signing_keys(&sources, Some("https://forge.test/acme/nut")),
            vec!["RWown".to_owned()]
        );
        let fallback: Vec<String> = PluginOrigin::default_public_key().into_iter().collect();
        assert!(!fallback.is_empty());
        assert_eq!(
            PluginOrigin::signing_keys(&sources, Some("https://other.test/acme/nut")),
            fallback
        );
        assert_eq!(PluginOrigin::signing_keys(&sources, None), fallback);
    }

    #[test]
    fn default_sources_are_valid_and_keyed() {
        let defaults = PluginOrigin::defaults();
        assert!(!defaults.is_empty());
        for source in &defaults {
            source.validate().unwrap();
            assert!(source.public_key.is_some());
        }
    }

    #[test]
    fn release_sources_seed_org_sources_ahead_of_the_defaults() {
        let custom = ReleaseSource::Gitea("https://forge.test/api/v1/repos/x/orca".to_owned());
        let seeded = seeded_from(&[custom]);
        let defaults = PluginOrigin::defaults();
        assert_eq!(seeded.len(), defaults.len() + 1);
        assert_eq!(seeded[0].host, "forge.test");
        assert_eq!(seeded[0].org, defaults[0].org);
        assert_eq!(seeded[0].public_key, defaults[0].public_key);
        assert_eq!(&seeded[1..], defaults.as_slice());
        assert_eq!(seeded_from(&ReleaseSource::defaults()), defaults);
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

    #[tokio::test]
    async fn a_first_read_seeds_from_the_configured_release_sources() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            crate::release_source::set(vec![ReleaseSource::Gitea(
                "https://forge.test/api/v1/repos/x/orca".to_owned(),
            )])
            .unwrap();
            let seeded = configured().unwrap();
            assert_eq!(seeded[0].host, "forge.test");
            crate::release_source::set(ReleaseSource::defaults()).unwrap();
            assert_eq!(configured().unwrap(), seeded);
        })
        .await;
    }

    #[tokio::test]
    async fn a_token_ref_resolves_for_its_own_hosts_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            db::pool::Db::process()
                .write(|c| {
                    secrets::upsert(c, "forge.ghe.token", "inline", "forge.ghe.token", None)?;
                    secrets::write_inline_value(c, "forge.ghe.token", "ghe-token")
                })
                .unwrap();
            let source = PluginOrigin {
                token_ref: Some("forge.ghe.token".to_owned()),
                ..PluginOrigin::org(Forge::Github, "ghe.test", "acme")
            };
            let token = source.token("shared").await.unwrap();
            assert_eq!(
                token.for_url("https://ghe.test/api/v3/repos/acme/x"),
                "ghe-token"
            );
            assert_eq!(token.for_url("https://cdn.test/asset"), "");
            let unref = PluginOrigin::org(Forge::Github, "ghe.test", "acme");
            assert_eq!(
                unref
                    .token("shared")
                    .await
                    .unwrap()
                    .for_url("https://ghe.test/x"),
                ""
            );
            let hub = PluginOrigin::org(Forge::Github, "github.com", "acme");
            assert_eq!(
                hub.token("shared")
                    .await
                    .unwrap()
                    .for_url("https://api.github.com/repos/acme/x"),
                "shared"
            );
        })
        .await;
    }
}

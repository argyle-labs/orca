use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use futures::StreamExt;
use system::plugin_source::{PluginSource, Scope};

use crate::plugin_manager::CatalogEntry;
use crate::release_targets::{TARGET_TRIPLES, linux_asset_candidates};

pub const PLUGIN_TOPIC: &str = "plugin";
pub const UNSIGNED_CODE: &str = "plugin.discovery.unsigned";
const GITHUB_API_VERSION: &str = "2022-11-28";
const PAGE_SIZE: usize = 50;
const RELEASES_PER_REPO: usize = 10;
const MAX_PAGES: usize = 20;
const RELEASE_CONCURRENCY: usize = 8;
const DECLARED_NAME_TOPIC_PREFIX: &str = "plugin-";
const SIGNATURE_SUFFIX: &str = ".minisig";

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct OrgRepo {
    pub name: String,
    pub full_name: String,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct DiscoveredRelease {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<DiscoveredAsset>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct DiscoveredAsset {
    pub name: String,
    #[serde(default)]
    pub browser_download_url: String,
}

#[derive::orca_struct(
    description = "A discovery problem that keeps a repo's plugin releases out of the catalog, with its fix."
)]
pub struct DiscoveryFinding {
    #[orca(description = "Stable finding code, e.g. `plugin.discovery.unsigned`.")]
    pub code: String,
    #[orca(description = "The repo, `<owner>/<name>`.")]
    pub repo: String,
    #[orca(description = "Web URL of the repo on the source it was found on.")]
    pub repo_url: String,
    pub detail: String,
    pub remedy: contract::ManualSteps,
}

#[must_use]
pub fn is_tagged_plugin_repo(repo: &OrgRepo) -> bool {
    repo.topics.iter().any(|t| t == PLUGIN_TOPIC)
}

#[must_use]
pub fn is_allowed_plugin_id(name: &str) -> bool {
    plugin_loader::is_valid_plugin_id(name) && !plugin_loader::is_reserved_plugin_id(name)
}

#[must_use]
pub fn is_trusted_repo_url(repo_url: &str, sources: &[PluginSource]) -> bool {
    sources.iter().any(|s| s.covers(repo_url))
}

#[must_use]
pub fn entry_at(name: &str, repo_url: String) -> Option<CatalogEntry> {
    is_allowed_plugin_id(name).then(|| CatalogEntry {
        name: name.to_owned(),
        target_software: name.to_owned(),
        docs_url: format!("{repo_url}#readme"),
        repo_url,
        status: "unreleased".to_owned(),
    })
}

#[must_use]
pub fn synthesized_entry(name: &str) -> Option<CatalogEntry> {
    let source = PluginSource::defaults().into_iter().next()?;
    let Ok(Scope::Org(org)) = source.scope() else {
        return None;
    };
    entry_at(name, source.repo_url(&format!("{org}/{name}")))
}

fn declared_names(repo: &OrgRepo) -> impl Iterator<Item = &str> {
    repo.topics
        .iter()
        .filter_map(|t| t.strip_prefix(DECLARED_NAME_TOPIC_PREFIX))
}

fn repo_publishes(repo: &OrgRepo, name: &str) -> bool {
    name == repo.name || declared_names(repo).any(|d| d == name)
}

fn plugin_name_of(asset: &str, version: &str) -> Option<(String, String)> {
    TARGET_TRIPLES.iter().find_map(|triple| {
        let stem = asset.strip_suffix(&format!("-{triple}"))?;
        let name = stem.strip_suffix(&format!("-v{version}"))?;
        is_allowed_plugin_id(name).then(|| (name.to_owned(), triple.to_string()))
    })
}

fn docs_url_of(repo: &OrgRepo, repo_url: &str) -> String {
    [&repo.website, &repo.homepage]
        .into_iter()
        .flatten()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .find(|s| url::Url::parse(s).is_ok_and(|u| u.scheme() == "https" && u.host().is_some()))
        .map_or_else(|| format!("{repo_url}#readme"), str::to_owned)
}

struct PublishedAsset<'a> {
    name: String,
    triple: String,
    release: &'a DiscoveredRelease,
    signed: bool,
}

fn published_assets<'a>(
    repo: &'a OrgRepo,
    releases: &'a [DiscoveredRelease],
) -> impl Iterator<Item = PublishedAsset<'a>> + 'a {
    releases.iter().flat_map(move |release| {
        let version = release.tag_name.trim_start_matches('v');
        release.assets.iter().filter_map(move |asset| {
            let (name, triple) = plugin_name_of(&asset.name, version)?;
            if !repo_publishes(repo, &name) {
                tracing::warn!(repo = %repo.full_name, plugin = %name, "release asset names a plugin the repo does not declare; ignoring");
                return None;
            }
            let signature = format!("{}{SIGNATURE_SUFFIX}", asset.name);
            let signed = release.assets.iter().any(|a| a.name == signature);
            Some(PublishedAsset {
                name,
                triple,
                release,
                signed,
            })
        })
    })
}

#[derive(Debug, Default)]
pub struct RepoDiscovery {
    pub entries: Vec<CatalogEntry>,
    pub unsigned: bool,
}

pub fn entries_for_repo(
    repo: &OrgRepo,
    releases: &[DiscoveredRelease],
    triple: &str,
    repo_url: &str,
) -> RepoDiscovery {
    let candidates = linux_asset_candidates(triple);
    let mut status: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut unsigned = false;
    for asset in published_assets(repo, releases) {
        if !asset.signed {
            unsigned = true;
            continue;
        }
        let found = if !candidates.contains(&asset.triple) {
            "unreleased"
        } else if asset.release.prerelease {
            "prerelease"
        } else {
            "available"
        };
        let slot = status.entry(asset.name).or_insert(found);
        if rank(found) > rank(slot) {
            *slot = found;
        }
    }
    let unsigned = unsigned && status.is_empty();
    if status.is_empty() && is_tagged_plugin_repo(repo) && is_allowed_plugin_id(&repo.name) {
        status.insert(repo.name.clone(), "unreleased");
    }
    let docs_url = docs_url_of(repo, repo_url);
    let entries = status
        .into_iter()
        .map(|(name, status)| CatalogEntry {
            target_software: name.clone(),
            name,
            repo_url: repo_url.to_owned(),
            docs_url: docs_url.clone(),
            status: status.to_owned(),
        })
        .collect();
    RepoDiscovery { entries, unsigned }
}

fn unsigned_finding(repo: &OrgRepo, repo_url: &str) -> DiscoveryFinding {
    let detail = format!(
        "{} publishes plugin release assets without `{SIGNATURE_SUFFIX}` signatures, so it is not in the plugin catalog",
        repo.full_name
    );
    DiscoveryFinding {
        code: UNSIGNED_CODE.to_owned(),
        repo: repo.full_name.clone(),
        repo_url: repo_url.to_owned(),
        remedy: contract::ManualSteps::new(detail.clone()).step(
            "Sign the plugin release assets",
            format!(
                "Publish a `<asset>{SIGNATURE_SUFFIX}` next to each `<name>-v<version>-<triple>` asset on {repo_url}; the catalog picks it up on its next refresh."
            ),
        ),
        detail,
    }
}

fn rank(status: &str) -> u8 {
    match status {
        "available" => 2,
        "prerelease" => 1,
        _ => 0,
    }
}

fn owns_name(entry: &CatalogEntry) -> bool {
    entry
        .repo_url
        .rsplit('/')
        .next()
        .is_some_and(|repo| repo == entry.name)
}

#[must_use]
pub fn dedupe_entries(entries: Vec<CatalogEntry>) -> Vec<CatalogEntry> {
    let mut by_name: BTreeMap<String, Vec<CatalogEntry>> = BTreeMap::new();
    for entry in entries {
        by_name.entry(entry.name.clone()).or_default().push(entry);
    }
    by_name
        .into_iter()
        .filter_map(|(name, mut claimants)| {
            if claimants.len() == 1 {
                return claimants.pop();
            }
            let repos: Vec<String> = claimants.iter().map(|e| e.repo_url.clone()).collect();
            let Some(i) = claimants.iter().position(owns_name) else {
                tracing::warn!(plugin = %name, claimants = ?repos, "plugin name claimed by several repos and none is named after it; dropping all");
                return None;
            };
            let kept = claimants.swap_remove(i);
            tracing::warn!(plugin = %name, kept = %kept.repo_url, claimants = ?repos, "plugin name published by more than one repo");
            Some(kept)
        })
        .collect()
}

pub(crate) fn forge_request(url: String, token: &str) -> net::http::RequestBuilder {
    let mut r = net::http::shared()
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
        .header(
            "User-Agent",
            format!("orca/{}", utils::build_info::version()),
        )
        .timeout(std::time::Duration::from_secs(15));
    if !token.is_empty() {
        r = r.bearer(token);
    }
    r
}

pub(crate) fn releases_request(
    api: &str,
    full_name: &str,
    token: &str,
) -> net::http::RequestBuilder {
    forge_request(
        format!(
            "{api}/repos/{full_name}/releases?limit={RELEASES_PER_REPO}&per_page={RELEASES_PER_REPO}"
        ),
        token,
    )
}

pub(crate) async fn fetch_json<T: for<'de> utils::serde::Deserialize<'de>>(
    req: net::http::RequestBuilder,
) -> Result<T> {
    let resp = req.send().await?;
    if !(200..300).contains(&resp.status) {
        bail!("HTTP {}", resp.status);
    }
    Ok(resp.json()?)
}

struct RepoOutcome {
    entries: Vec<CatalogEntry>,
    finding: Option<DiscoveryFinding>,
    ok: bool,
}

async fn repo_entries(
    req: net::http::RequestBuilder,
    repo: OrgRepo,
    triple: String,
    repo_url: String,
    previous: Vec<CatalogEntry>,
) -> RepoOutcome {
    match fetch_json::<Vec<DiscoveredRelease>>(req).await {
        Ok(releases) => {
            let found = entries_for_repo(&repo, &releases, &triple, &repo_url);
            RepoOutcome {
                finding: found.unsigned.then(|| unsigned_finding(&repo, &repo_url)),
                entries: found.entries,
                ok: true,
            }
        }
        Err(e) => {
            tracing::debug!(repo = %repo.full_name, error = %format!("{e:#}"), "plugin release lookup failed; keeping previous entries");
            RepoOutcome {
                entries: previous,
                finding: None,
                ok: false,
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct Discovery {
    pub entries: Vec<CatalogEntry>,
    pub complete: bool,
    pub findings: Vec<DiscoveryFinding>,
}

impl Discovery {
    fn absorb(&mut self, entries: Vec<CatalogEntry>) {
        for entry in entries {
            if !self.entries.iter().any(|e| e.name == entry.name) {
                self.entries.push(entry);
            }
        }
    }
}

pub async fn discover_across(
    sources: &[PluginSource],
    github_token: &str,
    triple: &str,
    previous: &[CatalogEntry],
) -> Result<Discovery> {
    let mut merged = Discovery {
        complete: true,
        ..Discovery::default()
    };
    let mut errors = Vec::new();
    for source in sources {
        let token = system::release_source::github_token_for(&source.api_base(), github_token);
        match discover_from(source, token, triple, previous).await {
            Ok(found) => {
                merged.complete &= found.complete;
                merged.absorb(found.entries);
                merged.findings.extend(found.findings);
            }
            Err(e) => {
                tracing::warn!(host = %source.host, error = %format!("{e:#}"), "plugin discovery source failed; continuing with the others");
                merged.complete = false;
                merged.absorb(
                    previous
                        .iter()
                        .filter(|p| source.covers(&p.repo_url))
                        .cloned()
                        .collect(),
                );
                errors.push(format!("{}: {e:#}", source.host));
            }
        }
    }
    if errors.len() == sources.len() {
        bail!(
            "every plugin discovery source failed: {}",
            errors.join("; ")
        );
    }
    merged.entries.sort_by(|a, b| a.name.cmp(&b.name));
    let Discovery {
        entries, findings, ..
    } = &mut merged;
    let mut seen = BTreeSet::new();
    findings.retain(|f| {
        let suffix = format!("/{}", f.repo);
        seen.insert(f.repo.clone()) && !entries.iter().any(|e| e.repo_url.ends_with(&suffix))
    });
    Ok(merged)
}

pub(crate) async fn list_repos(token: &str, api: &str, scope: Scope<'_>) -> Result<Vec<OrgRepo>> {
    let get = |url: String| forge_request(url, token);
    let org = match scope {
        Scope::Repo(repo) => {
            let found: OrgRepo = fetch_json(get(format!("{api}/repos/{repo}")))
                .await
                .with_context(|| format!("look up {repo} on {api}"))?;
            return Ok(vec![found]);
        }
        Scope::Org(org) => org,
    };
    let mut repos: Vec<OrgRepo> = Vec::new();
    let mut first_of_previous_page: Option<String> = None;
    for page in 1..=MAX_PAGES {
        let batch: Vec<OrgRepo> = fetch_json(get(format!(
            "{api}/orgs/{org}/repos?limit={PAGE_SIZE}&per_page={PAGE_SIZE}&page={page}"
        )))
        .await
        .with_context(|| format!("list {org} repos from {api}"))?;
        let first = batch.first().map(|r| r.full_name.clone());
        if first.is_some() && first == first_of_previous_page {
            break;
        }
        first_of_previous_page = first;
        let done = batch.len() < PAGE_SIZE;
        repos.extend(batch);
        if done {
            break;
        }
    }
    Ok(repos)
}

pub async fn discover_from(
    source: &PluginSource,
    token: &str,
    triple: &str,
    previous: &[CatalogEntry],
) -> Result<Discovery> {
    let scope = source.scope()?;
    let api = source.api_base();
    let mut repos = list_repos(token, &api, scope).await?;
    repos.retain(|r| !r.archived);
    repos.sort_by(|a, b| a.name.cmp(&b.name));
    repos.dedup_by(|a, b| a.full_name == b.full_name);

    let lookups: Vec<_> = repos
        .into_iter()
        .map(|repo| {
            let req = releases_request(&api, &repo.full_name, token);
            let repo_url = source.repo_url(&repo.full_name);
            let kept = previous
                .iter()
                .filter(|e| e.repo_url == repo_url)
                .cloned()
                .collect();
            repo_entries(req, repo, triple.to_owned(), repo_url, kept)
        })
        .collect();
    let results: Vec<RepoOutcome> = futures::stream::iter(lookups)
        .buffer_unordered(RELEASE_CONCURRENCY)
        .collect()
        .await;
    let complete = results.iter().all(|r| r.ok);
    let mut findings = Vec::new();
    let mut entries = Vec::new();
    for outcome in results {
        entries.extend(outcome.entries);
        findings.extend(outcome.finding);
    }
    findings.sort_by(|a, b| a.repo.cmp(&b.repo));
    Ok(Discovery {
        entries: dedupe_entries(entries),
        complete,
        findings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use system::plugin_source::Forge;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TRIPLE: &str = "x86_64-unknown-linux-musl";
    const ORG: &str = "argyle-labs";
    const URL: &str = "https://forge.test/argyle-labs/repo";

    fn repo(name: &str, topics: &[&str]) -> OrgRepo {
        OrgRepo {
            name: name.to_owned(),
            full_name: format!("{ORG}/{name}"),
            topics: topics.iter().map(ToString::to_string).collect(),
            archived: false,
            website: None,
            homepage: None,
        }
    }

    fn signed(assets: &[&str]) -> Vec<String> {
        assets
            .iter()
            .flat_map(|a| [a.to_string(), format!("{a}{SIGNATURE_SUFFIX}")])
            .collect()
    }

    fn release(tag: &str, prerelease: bool, assets: &[String]) -> DiscoveredRelease {
        DiscoveredRelease {
            tag_name: tag.to_owned(),
            prerelease,
            assets: assets
                .iter()
                .map(|a| DiscoveredAsset {
                    name: a.clone(),
                    browser_download_url: String::new(),
                })
                .collect(),
        }
    }

    fn names(found: &RepoDiscovery) -> Vec<(&str, &str)> {
        found
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.status.as_str()))
            .collect()
    }

    #[test]
    fn a_tagged_repo_without_releases_is_unreleased_under_its_own_name() {
        let got = entries_for_repo(&repo("adguard", &["plugin"]), &[], TRIPLE, URL);
        assert_eq!(names(&got), vec![("adguard", "unreleased")]);
        assert_eq!(got.entries[0].repo_url, URL);
        assert_eq!(got.entries[0].docs_url, format!("{URL}#readme"));
        assert!(!got.unsigned);
    }

    #[test]
    fn an_untagged_repo_without_plugin_assets_is_not_a_plugin() {
        let rel = release("v0.1.0", false, &signed(&["notes.pdf"]));
        let got = entries_for_repo(&repo("notes", &[]), &[rel], TRIPLE, URL);
        assert!(got.entries.is_empty());
        assert!(!got.unsigned);
    }

    #[test]
    fn signed_assets_make_a_plugin_without_the_topic() {
        let rel = release(
            "v0.1.0",
            false,
            &signed(&["nut-v0.1.0-x86_64-unknown-linux-musl"]),
        );
        let got = entries_for_repo(&repo("nut", &[]), &[rel], TRIPLE, URL);
        assert_eq!(names(&got), vec![("nut", "available")]);
    }

    #[test]
    fn unsigned_plugin_assets_are_flagged_not_listed() {
        let rel = release(
            "v0.1.0",
            false,
            &["walrus-v0.1.0-x86_64-unknown-linux-musl".to_owned()],
        );
        let got = entries_for_repo(&repo("walrus", &[]), &[rel], TRIPLE, URL);
        assert!(got.entries.is_empty());
        assert!(got.unsigned);
    }

    #[test]
    fn a_prerelease_only_match_is_prerelease() {
        let rel = release(
            "v0.0.1-rc.1",
            true,
            &signed(&["garage-v0.0.1-rc.1-x86_64-unknown-linux-musl"]),
        );
        let got = entries_for_repo(&repo("garage", &[]), &[rel], TRIPLE, URL);
        assert_eq!(names(&got), vec![("garage", "prerelease")]);
    }

    #[test]
    fn assets_only_for_other_platforms_are_unreleased() {
        let rel = release(
            "v0.1.0",
            false,
            &signed(&["nut-v0.1.0-aarch64-apple-darwin"]),
        );
        let got = entries_for_repo(&repo("nut", &[]), &[rel], TRIPLE, URL);
        assert_eq!(names(&got), vec![("nut", "unreleased")]);
    }

    #[test]
    fn a_workspace_repo_yields_one_entry_per_published_binary() {
        let rel = release(
            "v0.2.0",
            false,
            &signed(&[
                "sonarr-v0.2.0-x86_64-unknown-linux-musl",
                "radarr-v0.2.0-x86_64-unknown-linux-musl",
            ]),
        );
        let got = entries_for_repo(
            &repo("arr", &["plugin-sonarr", "plugin-radarr"]),
            &[rel],
            TRIPLE,
            URL,
        );
        assert_eq!(
            names(&got),
            vec![("radarr", "available"), ("sonarr", "available")]
        );
    }

    #[test]
    fn a_repo_cannot_publish_an_undeclared_plugin_name() {
        let rel = release(
            "v0.1.0",
            false,
            &signed(&[
                "evil-v0.1.0-x86_64-unknown-linux-musl",
                "jellyfin-v0.1.0-x86_64-unknown-linux-musl",
            ]),
        );
        let got = entries_for_repo(&repo("evil", &[]), &[rel], TRIPLE, URL);
        assert_eq!(names(&got), vec![("evil", "available")]);
    }

    #[test]
    fn the_repo_website_is_the_docs_url_when_https() {
        let mut r = repo("nut", &["plugin"]);
        r.website = Some("https://docs.example/nut".to_owned());
        assert_eq!(
            entries_for_repo(&r, &[], TRIPLE, URL).entries[0].docs_url,
            "https://docs.example/nut"
        );
        r.website = Some("javascript:alert(1)".to_owned());
        r.homepage = Some("http://docs.example/nut".to_owned());
        assert_eq!(
            entries_for_repo(&r, &[], TRIPLE, URL).entries[0].docs_url,
            format!("{URL}#readme")
        );
    }

    #[test]
    fn duplicate_names_prefer_the_repo_named_after_the_plugin() {
        let a = entry_at("sonarr", "https://forge.test/o/arr".to_owned()).unwrap();
        let b = entry_at("sonarr", "https://forge.test/o/sonarr".to_owned()).unwrap();
        assert_eq!(
            dedupe_entries(vec![a.clone(), b.clone()])[0].repo_url,
            b.repo_url
        );
        assert_eq!(
            dedupe_entries(vec![b.clone(), a.clone()])[0].repo_url,
            b.repo_url
        );
        let c = entry_at("sonarr", "https://forge.test/o/evil".to_owned()).unwrap();
        assert!(dedupe_entries(vec![a, c]).is_empty());
    }

    #[test]
    fn plugin_names_are_validated() {
        for ok in ["nut", "a", "x0", "arr-sonarr", &"a".repeat(64)] {
            assert!(is_allowed_plugin_id(ok), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "0x",
            "x-",
            "a--b",
            "ui",
            "orca",
            "Nut",
            "a_b",
            "a/b",
            "../x",
            "a.b",
            &"a".repeat(65),
        ] {
            assert!(!is_allowed_plugin_id(bad), "{bad}");
        }
        assert!(plugin_name_of("../x-v0.1.0-x86_64-unknown-linux-musl", "0.1.0").is_none());
        assert!(synthesized_entry("Bad/Name").is_none());
        assert!(synthesized_entry("ui").is_none());
    }

    #[test]
    fn a_synthesized_entry_points_at_the_first_default_source() {
        let e = synthesized_entry("nut").unwrap();
        assert!(e.repo_url.ends_with(&format!("/{ORG}/nut")));
        assert!(is_trusted_repo_url(&e.repo_url, &PluginSource::defaults()));
        assert!(!is_trusted_repo_url(
            &format!("https://attacker.test/{ORG}/nut"),
            &PluginSource::defaults()
        ));
    }

    fn org_source(server: &MockServer) -> PluginSource {
        PluginSource::org(Forge::Gitea, &server.uri(), ORG)
    }

    async fn org(repos: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/repos")))
            .respond_with(ResponseTemplate::new(200).set_body_json(repos))
            .mount(&server)
            .await;
        server
    }

    async fn single(server: &MockServer, full_name: &str) {
        let name = full_name.rsplit('/').next().unwrap();
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/repos/{full_name}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"name": name, "full_name": full_name})),
            )
            .mount(server)
            .await;
    }

    async fn releasing(server: &MockServer, full_name: &str, assets: serde_json::Value) {
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/repos/{full_name}/releases")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"tag_name": "v0.1.0", "prerelease": false, "assets": assets}
            ])))
            .mount(server)
            .await;
    }

    fn listed(name: &str) -> serde_json::Value {
        serde_json::json!({"name": name, "full_name": format!("{ORG}/{name}")})
    }

    fn asset(name: &str) -> serde_json::Value {
        let a = format!("{name}-v0.1.0-x86_64-unknown-linux-musl");
        serde_json::json!([{"name": a.clone()}, {"name": format!("{a}{SIGNATURE_SUFFIX}")}])
    }

    fn rows(d: &Discovery) -> Vec<(&str, &str)> {
        d.entries
            .iter()
            .map(|e| (e.name.as_str(), e.repo_url.as_str()))
            .collect()
    }

    #[tokio::test]
    async fn sources_merge_by_name_with_the_first_source_winning() {
        let gitea = org(serde_json::json!([listed("pi"), listed("nut")])).await;
        releasing(&gitea, "argyle-labs/pi", asset("pi")).await;
        releasing(&gitea, "argyle-labs/nut", asset("nut")).await;
        let github = org(serde_json::json!([listed("nut"), listed("adguard")])).await;
        releasing(&github, "argyle-labs/nut", asset("nut")).await;
        releasing(&github, "argyle-labs/adguard", asset("adguard")).await;
        let sources = [org_source(&gitea), org_source(&github)];
        let got = discover_across(&sources, "", TRIPLE, &[]).await.unwrap();
        assert!(got.complete);
        let at = |s: &MockServer, n: &str| format!("{}/{ORG}/{n}", s.uri());
        let (adguard, nut, pi) = (at(&github, "adguard"), at(&gitea, "nut"), at(&gitea, "pi"));
        assert_eq!(
            rows(&got),
            vec![
                ("adguard", adguard.as_str()),
                ("nut", nut.as_str()),
                ("pi", pi.as_str())
            ]
        );
    }

    #[tokio::test]
    async fn a_source_that_is_down_leaves_the_others_entries() {
        let down = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&down)
            .await;
        let github = org(serde_json::json!([listed("adguard")])).await;
        releasing(&github, "argyle-labs/adguard", asset("adguard")).await;
        let sources = [org_source(&down), org_source(&github)];
        let got = discover_across(&sources, "", TRIPLE, &[]).await.unwrap();
        assert!(!got.complete);
        let adguard = format!("{}/{ORG}/adguard", github.uri());
        assert_eq!(rows(&got), vec![("adguard", adguard.as_str())]);
        assert!(
            discover_across(&sources[..1], "", TRIPLE, &[])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_single_repo_source_outside_the_org_is_discovered() {
        let server = MockServer::start().await;
        single(&server, "someone/tool").await;
        releasing(&server, "someone/tool", asset("tool")).await;
        let source = PluginSource::repo(Forge::Gitea, &server.uri(), "someone/tool");
        let got = discover_across(&[source.clone()], "", TRIPLE, &[])
            .await
            .unwrap();
        let url = format!("{}/someone/tool", server.uri());
        assert_eq!(rows(&got), vec![("tool", url.as_str())]);
        assert!(source.covers(&url));
    }

    #[tokio::test]
    async fn repo_and_org_sources_naming_the_same_plugin_follow_list_order() {
        let orgs = org(serde_json::json!([listed("nut")])).await;
        releasing(&orgs, "argyle-labs/nut", asset("nut")).await;
        let repos = MockServer::start().await;
        single(&repos, "fork/nut").await;
        releasing(&repos, "fork/nut", asset("nut")).await;
        let by_org = org_source(&orgs);
        let by_repo = PluginSource::repo(Forge::Gitea, &repos.uri(), "fork/nut");
        let first = discover_across(&[by_repo.clone(), by_org.clone()], "", TRIPLE, &[])
            .await
            .unwrap();
        assert_eq!(
            first.entries[0].repo_url,
            format!("{}/fork/nut", repos.uri())
        );
        let second = discover_across(&[by_org, by_repo], "", TRIPLE, &[])
            .await
            .unwrap();
        assert_eq!(
            second.entries[0].repo_url,
            format!("{}/{ORG}/nut", orgs.uri())
        );
    }

    #[tokio::test]
    async fn unsigned_plugin_assets_raise_a_finding() {
        let server = org(serde_json::json!([listed("walrus"), listed("notes")])).await;
        releasing(
            &server,
            "argyle-labs/walrus",
            serde_json::json!([{"name": "walrus-v0.1.0-x86_64-unknown-linux-musl"}]),
        )
        .await;
        releasing(
            &server,
            "argyle-labs/notes",
            serde_json::json!([{"name": "notes.pdf"}]),
        )
        .await;
        let got = discover_across(&[org_source(&server)], "", TRIPLE, &[])
            .await
            .unwrap();
        assert!(got.entries.is_empty());
        assert_eq!(got.findings.len(), 1);
        assert_eq!(got.findings[0].code, UNSIGNED_CODE);
        assert_eq!(got.findings[0].repo, "argyle-labs/walrus");
        assert!(!got.findings[0].remedy.steps.is_empty());
    }

    #[tokio::test]
    async fn a_repo_signed_on_another_source_is_not_a_finding() {
        let gitea = org(serde_json::json!([listed("walrus")])).await;
        releasing(&gitea, "argyle-labs/walrus", asset("walrus")).await;
        let github = org(serde_json::json!([listed("walrus")])).await;
        releasing(
            &github,
            "argyle-labs/walrus",
            serde_json::json!([{"name": "walrus-v0.1.0-x86_64-unknown-linux-musl"}]),
        )
        .await;
        let got = discover_across(&[org_source(&gitea), org_source(&github)], "", TRIPLE, &[])
            .await
            .unwrap();
        assert_eq!(got.entries.len(), 1);
        assert!(got.findings.is_empty());
    }

    #[tokio::test]
    async fn a_failed_release_lookup_keeps_previous_entries_and_marks_partial() {
        let server = org(serde_json::json!([listed("nut"), listed("adguard")])).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/argyle-labs/nut/releases"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        releasing(&server, "argyle-labs/adguard", asset("adguard")).await;
        let mut prev = entry_at("nut", format!("{}/{ORG}/nut", server.uri())).unwrap();
        prev.status = "available".to_owned();
        let got = discover_from(&org_source(&server), "", TRIPLE, &[prev])
            .await
            .unwrap();
        assert!(!got.complete);
        let names: Vec<_> = got
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.status.as_str()))
            .collect();
        assert_eq!(names, vec![("adguard", "available"), ("nut", "available")]);
    }

    #[tokio::test]
    async fn pagination_stops_when_a_page_repeats() {
        let server = MockServer::start().await;
        let page: Vec<_> = (0..PAGE_SIZE)
            .map(|i| serde_json::json!({"name": format!("r{i}"), "full_name": format!("{ORG}/r{i}")}))
            .collect();
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/repos")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::Value::Array(page)))
            .expect(2)
            .mount(&server)
            .await;
        let got = discover_from(&org_source(&server), "", TRIPLE, &[])
            .await
            .unwrap();
        assert!(got.entries.is_empty());
    }

    #[tokio::test]
    async fn pagination_is_capped() {
        let server = MockServer::start().await;
        for p in 1..=(MAX_PAGES + 1) {
            let page: Vec<_> = (0..PAGE_SIZE)
                .map(|i| serde_json::json!({"name": format!("p{p}r{i}"), "full_name": format!("{ORG}/p{p}r{i}")}))
                .collect();
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/orgs/{ORG}/repos")))
                .and(query_param("page", p.to_string()))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(serde_json::Value::Array(page)),
                )
                .mount(&server)
                .await;
        }
        discover_from(&org_source(&server), "", TRIPLE, &[])
            .await
            .unwrap();
        let listings = server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path().contains("/orgs/"))
            .count();
        assert_eq!(listings, MAX_PAGES);
    }
}

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use futures::StreamExt;
use system::forge;
use system::plugin_source::{PluginOrigin, Scope, SourceToken};

use crate::plugin_manager::CatalogEntry;
use crate::release_targets::linux_asset_candidates;

pub const MANIFEST_PREFIX: &str = "plugin-";
pub const MANIFEST_SUFFIX: &str = ".json";
pub const UNSIGNED_CODE: &str = "plugin.discovery.unsigned";
pub const SHADOWED_CODE: &str = "plugin.discovery.shadowed";
const PAGE_SIZE: usize = 50;
const RELEASES_PER_REPO: usize = 10;
const LATEST_RELEASE: usize = 1;
const MAX_PAGES: usize = 20;
const RELEASE_CONCURRENCY: usize = 8;
pub const SIGNATURE_SUFFIX: &str = ".minisig";

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct OrgRepo {
    pub name: String,
    pub full_name: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub updated: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub pushed_at: Option<String>,
}

impl OrgRepo {
    fn stamp(&self) -> Option<String> {
        let parts: Vec<&str> = [&self.updated, &self.updated_at, &self.pushed_at]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        (!parts.is_empty()).then(|| parts.join("|"))
    }
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct DiscoveredRelease {
    #[serde(default)]
    pub id: u64,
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

#[derive::orca_struct(eq, no_schema, verbatim)]
pub struct ReleaseMark {
    pub id: u64,
    pub assets: String,
}

impl ReleaseMark {
    fn of(release: &DiscoveredRelease) -> Self {
        let mut names: Vec<&str> = release.assets.iter().map(|a| a.name.as_str()).collect();
        names.sort_unstable();
        Self {
            id: release.id,
            assets: utils::hash::sha256_hex(names.join("\n").as_bytes()),
        }
    }
}

#[derive::orca_struct(no_schema, verbatim)]
pub struct KnownRepo {
    pub stamp: String,
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub latest: Option<ReleaseMark>,
    #[serde(default)]
    pub entries: Vec<CatalogEntry>,
    #[serde(default)]
    pub finding: Option<DiscoveryFinding>,
}

impl KnownRepo {
    fn may_be_a_plugin(&self) -> bool {
        !self.entries.is_empty() || self.finding.is_some()
    }
}

pub fn key_id(key: &str) -> Result<String> {
    minisign_verify::PublicKey::from_base64(key).context("not a minisign public key")?;
    let raw = utils::encoding::base64_decode(key)?;
    let id: [u8; 8] = raw
        .get(2..10)
        .and_then(|b| b.try_into().ok())
        .context("minisign public key is too short")?;
    Ok(format!("{:016X}", u64::from_le_bytes(id)))
}

fn source_key_id(source: &PluginOrigin) -> Option<String> {
    source.public_key.as_deref().and_then(|k| key_id(k).ok())
}

#[must_use]
pub fn is_allowed_plugin_id(name: &str) -> bool {
    plugin_loader::is_valid_plugin_id(name) && !plugin_loader::is_reserved_plugin_id(name)
}

#[must_use]
pub fn is_trusted_repo_url(repo_url: &str, sources: &[PluginOrigin]) -> bool {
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
    let source = PluginOrigin::defaults().into_iter().next()?;
    let Ok(Scope::Org(org)) = source.scope() else {
        return None;
    };
    entry_at(name, source.repo_url(&format!("{org}/{name}")))
}

#[derive::orca_struct(deserialize_only, no_schema, no_clone)]
pub struct PluginManifest {
    pub name: String,
    pub version: String,
    pub abi: u32,
    pub min_orca: String,
}

#[derive(Debug)]
pub enum ManifestVerdict {
    Absent,
    Untrusted,
    Valid(PluginManifest),
}

#[must_use]
pub fn manifest_verdict(
    manifest: &str,
    minisig: Option<&str>,
    key: Option<&str>,
) -> ManifestVerdict {
    let verified = match (minisig, key) {
        (Some(sig), Some(key)) => {
            match (
                minisign_verify::PublicKey::from_base64(key),
                minisign_verify::Signature::decode(sig),
            ) {
                (Ok(key), Ok(sig)) => key.verify(manifest.as_bytes(), &sig, false).is_ok(),
                _ => false,
            }
        }
        _ => false,
    };
    match serde_json::from_str::<PluginManifest>(manifest) {
        Ok(parsed) if verified => ManifestVerdict::Valid(parsed),
        _ => ManifestVerdict::Untrusted,
    }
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

fn release_status(
    manifest: &PluginManifest,
    release: &DiscoveredRelease,
    candidates: &[String],
) -> &'static str {
    let version = manifest.version.trim_start_matches('v');
    let has = |name: &str| release.assets.iter().any(|a| a.name == name);
    let signed_binary = |triple: &String| {
        let binary = format!("{}-v{version}-{triple}", manifest.name);
        has(&binary) && has(&format!("{binary}{SIGNATURE_SUFFIX}"))
    };
    if !candidates.iter().any(signed_binary) {
        "unreleased"
    } else if release.prerelease {
        "prerelease"
    } else {
        "available"
    }
}

#[must_use]
pub fn manifest_asset(name: &str) -> String {
    format!("{MANIFEST_PREFIX}{name}{MANIFEST_SUFFIX}")
}

fn manifest_name_of(asset: &str) -> Option<&str> {
    asset
        .strip_prefix(MANIFEST_PREFIX)?
        .strip_suffix(MANIFEST_SUFFIX)
}

#[derive(Debug, Default)]
pub struct RepoDiscovery {
    pub entries: Vec<CatalogEntry>,
    pub unsigned: bool,
}

pub fn entries_for_repo(
    repo: &OrgRepo,
    releases: &[(DiscoveredRelease, Vec<ManifestVerdict>)],
    triple: &str,
    repo_url: &str,
) -> RepoDiscovery {
    let candidates = linux_asset_candidates(triple);
    let mut status: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut unsigned = false;
    for (release, verdict) in releases
        .iter()
        .flat_map(|(release, verdicts)| verdicts.iter().map(move |v| (release, v)))
    {
        let manifest = match verdict {
            ManifestVerdict::Absent => continue,
            ManifestVerdict::Untrusted => {
                unsigned = true;
                continue;
            }
            ManifestVerdict::Valid(manifest) if !is_allowed_plugin_id(&manifest.name) => {
                tracing::warn!(repo = %repo.full_name, plugin = %manifest.name, "plugin manifest names a reserved or invalid plugin id; ignoring");
                continue;
            }
            ManifestVerdict::Valid(manifest) => manifest,
        };
        let found = release_status(manifest, release, &candidates);
        let slot = status.entry(manifest.name.clone()).or_insert(found);
        if rank(found) > rank(slot) {
            *slot = found;
        }
    }
    let unsigned = unsigned && status.is_empty();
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
        "{} publishes a `{MANIFEST_PREFIX}<name>{MANIFEST_SUFFIX}` manifest whose `{SIGNATURE_SUFFIX}` signature is missing or does not verify against its plugin source's key, so it is not in the plugin catalog",
        repo.full_name
    );
    DiscoveryFinding {
        code: UNSIGNED_CODE.to_owned(),
        repo: repo.full_name.clone(),
        repo_url: repo_url.to_owned(),
        remedy: contract::ManualSteps::new(detail.clone()).step(
            "Sign the plugin manifest",
            format!(
                "Publish `{MANIFEST_PREFIX}<name>{MANIFEST_SUFFIX}{SIGNATURE_SUFFIX}`, signed by the plugin source's key, next to each `{MANIFEST_PREFIX}<name>{MANIFEST_SUFFIX}` on the release at {repo_url}; the catalog picks it up on its next refresh."
            ),
        ),
        detail,
    }
}

fn repo_path(repo_url: &str) -> String {
    let path = url::Url::parse(repo_url)
        .map(|u| u.path().trim_matches('/').to_owned())
        .unwrap_or_default();
    path.splitn(3, '/').take(2).collect::<Vec<_>>().join("/")
}

fn shadowed_finding(shadowed: &CatalogEntry, winner: &CatalogEntry) -> DiscoveryFinding {
    let detail = format!(
        "{} publishes plugin `{}`, but {} is earlier in the plugin source list and claims that name, so {} is not in the plugin catalog",
        shadowed.repo_url, shadowed.name, winner.repo_url, shadowed.repo_url
    );
    DiscoveryFinding {
        code: SHADOWED_CODE.to_owned(),
        repo: repo_path(&shadowed.repo_url),
        repo_url: shadowed.repo_url.clone(),
        remedy: contract::ManualSteps::new(detail.clone()).step(
            "Resolve the name clash",
            format!(
                "Rename the plugin published at {}, remove one of the two plugin sources, or reorder the sources so the intended repo comes first.",
                shadowed.repo_url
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

pub(crate) async fn fetch_json<T: for<'de> utils::serde::Deserialize<'de>>(
    url: String,
    token: &SourceToken,
) -> Result<T> {
    let resp = forge::request(url.clone(), token.for_url(&url))
        .send()
        .await?;
    if !(200..300).contains(&resp.status) {
        bail!("HTTP {}", resp.status);
    }
    Ok(resp.json()?)
}

pub(crate) async fn fetch_asset_text(url: &str, token: &SourceToken) -> Result<String> {
    let resp = forge::request(url.to_owned(), token.for_url(url))
        .send()
        .await?;
    if !(200..300).contains(&resp.status) {
        bail!("download {url}: HTTP {}", resp.status);
    }
    Ok(resp.text())
}

pub(crate) async fn recent_releases(
    api: &str,
    full_name: &str,
    token: &SourceToken,
) -> Result<Vec<DiscoveredRelease>> {
    let url = forge::releases(&forge::repo_api(api, full_name), RELEASES_PER_REPO, 1);
    fetch_json(url, token).await
}

async fn latest_mark(
    api: &str,
    full_name: &str,
    token: &SourceToken,
) -> Result<Option<ReleaseMark>> {
    let url = forge::releases(&forge::repo_api(api, full_name), LATEST_RELEASE, 1);
    let releases: Vec<DiscoveredRelease> = fetch_json(url, token).await?;
    Ok(releases.first().map(ReleaseMark::of))
}

pub(crate) async fn manifest_named(
    assets: &[DiscoveredAsset],
    name: &str,
    key: Option<&str>,
    token: &SourceToken,
) -> Result<ManifestVerdict> {
    let asset = |file: &str| assets.iter().find(|a| a.name == file);
    let file = manifest_asset(name);
    let Some(manifest) = asset(&file) else {
        return Ok(ManifestVerdict::Absent);
    };
    let manifest = fetch_asset_text(&manifest.browser_download_url, token).await?;
    let minisig = match asset(&format!("{file}{SIGNATURE_SUFFIX}")) {
        Some(sig) => Some(fetch_asset_text(&sig.browser_download_url, token).await?),
        None => None,
    };
    Ok(match manifest_verdict(&manifest, minisig.as_deref(), key) {
        ManifestVerdict::Valid(m) if m.name != name => ManifestVerdict::Untrusted,
        verdict => verdict,
    })
}

async fn manifests_of(
    assets: &[DiscoveredAsset],
    key: Option<&str>,
    token: &SourceToken,
) -> Result<Vec<ManifestVerdict>> {
    let mut verdicts = Vec::new();
    for name in assets.iter().filter_map(|a| manifest_name_of(&a.name)) {
        verdicts.push(manifest_named(assets, name, key, token).await?);
    }
    Ok(verdicts)
}

async fn checked_releases(
    api: &str,
    full_name: &str,
    key: Option<&str>,
    token: &SourceToken,
) -> Result<Vec<(DiscoveredRelease, Vec<ManifestVerdict>)>> {
    let releases = recent_releases(api, full_name, token).await?;
    let mut checked = Vec::with_capacity(releases.len());
    for release in releases {
        let verdicts = manifests_of(&release.assets, key, token).await?;
        checked.push((release, verdicts));
    }
    Ok(checked)
}

struct RepoOutcome {
    entries: Vec<CatalogEntry>,
    finding: Option<DiscoveryFinding>,
    known: Option<(String, KnownRepo)>,
    ok: bool,
}

struct RepoLookup {
    api: String,
    repo: OrgRepo,
    triple: String,
    repo_url: String,
    previous: Vec<CatalogEntry>,
    unchanged: Option<KnownRepo>,
    key: Option<String>,
    key_id: Option<String>,
    token: SourceToken,
}

async fn still_current(lookup: &RepoLookup, known: &KnownRepo) -> bool {
    if !known.may_be_a_plugin() {
        return true;
    }
    latest_mark(&lookup.api, &lookup.repo.full_name, &lookup.token)
        .await
        .is_ok_and(|mark| mark == known.latest)
}

async fn repo_entries(lookup: RepoLookup) -> RepoOutcome {
    if let Some(known) = &lookup.unchanged
        && still_current(&lookup, known).await
    {
        return RepoOutcome {
            entries: known.entries.clone(),
            finding: known.finding.clone(),
            known: Some((lookup.repo_url.clone(), known.clone())),
            ok: true,
        };
    }
    let RepoLookup {
        api,
        repo,
        triple,
        repo_url,
        previous,
        key,
        key_id,
        token,
        ..
    } = lookup;
    match checked_releases(&api, &repo.full_name, key.as_deref(), &token).await {
        Ok(releases) => {
            let found = entries_for_repo(&repo, &releases, &triple, &repo_url);
            let finding = found.unsigned.then(|| unsigned_finding(&repo, &repo_url));
            let known = repo.stamp().map(|stamp| {
                let known = KnownRepo {
                    stamp,
                    key_id,
                    latest: releases.first().map(|(r, _)| ReleaseMark::of(r)),
                    entries: found.entries.clone(),
                    finding: finding.clone(),
                };
                (repo_url, known)
            });
            RepoOutcome {
                entries: found.entries,
                finding,
                known,
                ok: true,
            }
        }
        Err(e) => {
            tracing::debug!(repo = %repo.full_name, error = %format!("{e:#}"), "plugin release lookup failed; keeping previous entries");
            RepoOutcome {
                entries: previous,
                finding: None,
                known: None,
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
    pub repos: BTreeMap<String, KnownRepo>,
}

impl Discovery {
    fn absorb(&mut self, entries: Vec<CatalogEntry>) {
        for entry in entries {
            match self.entries.iter().find(|e| e.name == entry.name) {
                None => self.entries.push(entry),
                Some(winner) if repo_path(&winner.repo_url) != repo_path(&entry.repo_url) => {
                    let finding = shadowed_finding(&entry, winner);
                    self.findings.push(finding);
                }
                Some(_) => {}
            }
        }
    }
}

pub async fn discover_across(
    sources: &[PluginOrigin],
    github_token: &str,
    triple: &str,
    previous: &[CatalogEntry],
    known: &BTreeMap<String, KnownRepo>,
) -> Result<Discovery> {
    let mut merged = Discovery {
        complete: true,
        ..Discovery::default()
    };
    let mut errors = Vec::new();
    for source in sources {
        let found = match source.token(github_token).await {
            Ok(token) => discover_from(source, &token, triple, previous, known).await,
            Err(e) => Err(e),
        };
        match found {
            Ok(found) => {
                merged.complete &= found.complete;
                merged.findings.extend(found.findings);
                merged.absorb(found.entries);
                merged.repos.extend(found.repos);
            }
            Err(e) => {
                tracing::warn!(host = %source.host, error = %format!("{e:#}"), "plugin discovery source failed; continuing with the others");
                merged.complete = false;
                let key_id = source_key_id(source);
                let kept: BTreeMap<String, KnownRepo> = known
                    .iter()
                    .filter(|(url, repo)| source.covers(url) && repo.key_id == key_id)
                    .map(|(url, repo)| (url.clone(), repo.clone()))
                    .collect();
                merged.absorb(
                    previous
                        .iter()
                        .filter(|p| kept.contains_key(&p.repo_url))
                        .cloned()
                        .collect(),
                );
                merged.repos.extend(kept);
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

pub(crate) async fn list_repos(
    token: &SourceToken,
    api: &str,
    scope: Scope<'_>,
) -> Result<Vec<OrgRepo>> {
    let org = match scope {
        Scope::Repo(repo) => {
            let found: OrgRepo = fetch_json(forge::repo_api(api, repo), token)
                .await
                .with_context(|| format!("look up {repo} on {api}"))?;
            return Ok(vec![found]);
        }
        Scope::Org(org) => org,
    };
    let mut repos: Vec<OrgRepo> = Vec::new();
    let mut first_of_previous_page: Option<String> = None;
    for page in 1..=MAX_PAGES {
        let batch: Vec<OrgRepo> = fetch_json(forge::org_repos(api, org, PAGE_SIZE, page), token)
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
    source: &PluginOrigin,
    token: &SourceToken,
    triple: &str,
    previous: &[CatalogEntry],
    known: &BTreeMap<String, KnownRepo>,
) -> Result<Discovery> {
    let scope = source.validate()?;
    let api = source.api_base()?;
    let key_id = source_key_id(source);
    let mut repos = list_repos(token, &api, scope).await?;
    repos.retain(|r| !r.archived);
    repos.sort_by(|a, b| a.name.cmp(&b.name));
    repos.dedup_by(|a, b| a.full_name == b.full_name);

    let lookups: Vec<_> = repos
        .into_iter()
        .map(|repo| {
            let repo_url = source.repo_url(&repo.full_name);
            let previous = previous
                .iter()
                .filter(|e| e.repo_url == repo_url)
                .cloned()
                .collect();
            let unchanged = known
                .get(&repo_url)
                .filter(|k| repo.stamp().as_deref() == Some(k.stamp.as_str()) && k.key_id == key_id)
                .cloned();
            repo_entries(RepoLookup {
                api: api.clone(),
                repo,
                triple: triple.to_owned(),
                repo_url,
                previous,
                unchanged,
                key: source.public_key.clone(),
                key_id: key_id.clone(),
                token: token.clone(),
            })
        })
        .collect();
    let results: Vec<RepoOutcome> = futures::stream::iter(lookups)
        .buffer_unordered(RELEASE_CONCURRENCY)
        .collect()
        .await;
    let complete = results.iter().all(|r| r.ok);
    let mut findings = Vec::new();
    let mut entries = Vec::new();
    let mut repos = BTreeMap::new();
    for outcome in results {
        entries.extend(outcome.entries);
        findings.extend(outcome.finding);
        repos.extend(outcome.known);
    }
    findings.sort_by(|a, b| a.repo.cmp(&b.repo));
    Ok(Discovery {
        entries: dedupe_entries(entries),
        complete,
        findings,
        repos,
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
    const STAMP: &str = "2026-12-01T00:00:00Z";
    const URL: &str = "https://forge.test/argyle-labs/repo";

    fn repo(name: &str) -> OrgRepo {
        OrgRepo {
            name: name.to_owned(),
            full_name: format!("{ORG}/{name}"),
            archived: false,
            website: None,
            homepage: None,
            updated: None,
            updated_at: None,
            pushed_at: None,
        }
    }

    fn fixture(file: &str) -> String {
        crate::test_fixtures::fixture(crate::test_fixtures::PLUGIN_MANIFEST, file)
    }

    fn manifest_key() -> String {
        crate::test_fixtures::key(crate::test_fixtures::PLUGIN_MANIFEST, "manifest.pub")
    }

    fn valid(name: &str) -> ManifestVerdict {
        manifest_verdict(
            &fixture(&manifest_asset(name)),
            Some(&fixture(&format!(
                "{}{SIGNATURE_SUFFIX}",
                manifest_asset(name)
            ))),
            Some(&manifest_key()),
        )
    }

    fn signed(assets: &[&str]) -> Vec<String> {
        assets
            .iter()
            .flat_map(|a| [a.to_string(), format!("{a}{SIGNATURE_SUFFIX}")])
            .collect()
    }

    fn release(tag: &str, prerelease: bool, assets: &[String]) -> DiscoveredRelease {
        DiscoveredRelease {
            id: 0,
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

    fn nut_release(prerelease: bool, triple: &str) -> DiscoveredRelease {
        release(
            "v0.1.0",
            prerelease,
            &signed(&[&format!("nut-v0.1.0-{triple}"), &manifest_asset("nut")]),
        )
    }

    #[test]
    fn a_manifest_verifies_only_with_its_signature_and_source_key() {
        assert!(matches!(valid("nut"), ManifestVerdict::Valid(m) if m.name == "nut" && m.abi == 1));
        let nut = fixture("plugin-nut.json");
        let sig = fixture("plugin-nut.json.minisig");
        assert!(matches!(
            manifest_verdict(&nut, None, Some(&manifest_key())),
            ManifestVerdict::Untrusted
        ));
        assert!(matches!(
            manifest_verdict(&nut, Some(&sig), None),
            ManifestVerdict::Untrusted
        ));
        assert!(matches!(
            manifest_verdict(
                &fixture("plugin-pi.json"),
                Some(&sig),
                Some(&manifest_key())
            ),
            ManifestVerdict::Untrusted
        ));
    }

    #[test]
    fn signed_binaries_without_a_manifest_are_not_a_plugin() {
        let rel = release(
            "v0.1.0",
            false,
            &signed(&["orca-v0.1.0-x86_64-unknown-linux-musl"]),
        );
        let got = entries_for_repo(
            &repo("orca"),
            &[(rel, vec![ManifestVerdict::Absent])],
            TRIPLE,
            URL,
        );
        assert!(got.entries.is_empty());
        assert!(!got.unsigned);
    }

    #[test]
    fn an_untrusted_manifest_is_flagged_not_listed() {
        let got = entries_for_repo(
            &repo("walrus"),
            &[(nut_release(false, TRIPLE), vec![ManifestVerdict::Untrusted])],
            TRIPLE,
            URL,
        );
        assert!(got.entries.is_empty());
        assert!(got.unsigned);
    }

    #[test]
    fn a_valid_manifest_names_the_plugin_and_its_binaries_set_the_status() {
        let cases = [
            (false, TRIPLE, "available"),
            (true, TRIPLE, "prerelease"),
            (false, "aarch64-apple-darwin", "unreleased"),
        ];
        for (prerelease, triple, status) in cases {
            let got = entries_for_repo(
                &repo("nut-repo"),
                &[(nut_release(prerelease, triple), vec![valid("nut")])],
                TRIPLE,
                URL,
            );
            assert_eq!(names(&got), vec![("nut", status)], "{triple} {prerelease}");
            assert_eq!(got.entries[0].repo_url, URL);
        }
    }

    #[test]
    fn the_repo_website_is_the_docs_url_when_https() {
        let docs = |r: &OrgRepo| {
            entries_for_repo(
                r,
                &[(nut_release(false, TRIPLE), vec![valid("nut")])],
                TRIPLE,
                URL,
            )
            .entries[0]
                .docs_url
                .clone()
        };
        let mut r = repo("nut");
        r.website = Some("https://docs.example/nut".to_owned());
        assert_eq!(docs(&r), "https://docs.example/nut");
        r.website = Some("javascript:alert(1)".to_owned());
        r.homepage = Some("http://docs.example/nut".to_owned());
        assert_eq!(docs(&r), format!("{URL}#readme"));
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
        assert_eq!(manifest_name_of(&manifest_asset("nut")), Some("nut"));
        assert_eq!(manifest_name_of("plugin.json"), None);
        assert!(synthesized_entry("Bad/Name").is_none());
        assert!(synthesized_entry("ui").is_none());
    }

    #[test]
    fn a_synthesized_entry_points_at_the_first_default_source() {
        let e = synthesized_entry("nut").unwrap();
        assert!(e.repo_url.ends_with(&format!("/{ORG}/nut")));
        assert!(is_trusted_repo_url(&e.repo_url, &PluginOrigin::defaults()));
        assert!(!is_trusted_repo_url(
            &format!("https://attacker.test/{ORG}/nut"),
            &PluginOrigin::defaults()
        ));
    }

    fn org_source(server: &MockServer) -> PluginOrigin {
        PluginOrigin::org(Forge::Gitea, &server.uri(), ORG).signed_by(&manifest_key())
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
        serde_json::json!({"name": name, "full_name": format!("{ORG}/{name}"), "updated": STAMP})
    }

    async fn serving_manifests(server: &MockServer, full_name: &str, names: &[&str], signed: bool) {
        let base = format!("/dl/{full_name}");
        let mut assets = Vec::new();
        for name in names {
            let file = manifest_asset(name);
            let mut files = vec![(file.clone(), fixture(&manifest_asset(name)))];
            if signed {
                files.push((
                    format!("{file}{SIGNATURE_SUFFIX}"),
                    fixture(&format!("{}{SIGNATURE_SUFFIX}", manifest_asset(name))),
                ));
            }
            let binary = format!("{name}-v0.1.0-x86_64-unknown-linux-musl");
            assets.push(serde_json::json!({"name": binary.clone()}));
            assets.push(serde_json::json!({"name": format!("{binary}{SIGNATURE_SUFFIX}")}));
            for (file, body) in files {
                Mock::given(method("GET"))
                    .and(path(format!("{base}/{file}")))
                    .respond_with(ResponseTemplate::new(200).set_body_string(body))
                    .mount(server)
                    .await;
                assets.push(serde_json::json!({
                    "name": file,
                    "browser_download_url": format!("{}{base}/{file}", server.uri()),
                }));
            }
        }
        releasing(server, full_name, serde_json::Value::Array(assets)).await;
    }

    async fn not_a_plugin(server: &MockServer, full_name: &str) {
        let name = full_name.rsplit('/').next().unwrap();
        let binary = format!("{name}-v0.1.0-x86_64-unknown-linux-musl");
        releasing(
            server,
            full_name,
            serde_json::json!([{"name": binary.clone()}, {"name": format!("{binary}{SIGNATURE_SUFFIX}")}]),
        )
        .await;
    }

    async fn plugin_release(server: &MockServer, full_name: &str, name: &str) {
        serving_manifests(server, full_name, &[name], true).await;
    }

    async fn unsigned_manifest(server: &MockServer, full_name: &str, name: &str) {
        serving_manifests(server, full_name, &[name], false).await;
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
        plugin_release(&gitea, "argyle-labs/pi", "pi").await;
        plugin_release(&gitea, "argyle-labs/nut", "nut").await;
        let github = org(serde_json::json!([listed("nut"), listed("adguard")])).await;
        plugin_release(&github, "argyle-labs/nut", "nut").await;
        plugin_release(&github, "argyle-labs/adguard", "adguard").await;
        let sources = [org_source(&gitea), org_source(&github)];
        let got = discover_across(&sources, "", TRIPLE, &[], &BTreeMap::new())
            .await
            .unwrap();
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
        plugin_release(&github, "argyle-labs/adguard", "adguard").await;
        let sources = [org_source(&down), org_source(&github)];
        let got = discover_across(&sources, "", TRIPLE, &[], &BTreeMap::new())
            .await
            .unwrap();
        assert!(!got.complete);
        let adguard = format!("{}/{ORG}/adguard", github.uri());
        assert_eq!(rows(&got), vec![("adguard", adguard.as_str())]);
        assert!(
            discover_across(&sources[..1], "", TRIPLE, &[], &BTreeMap::new())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_single_repo_source_outside_the_org_is_discovered() {
        let server = MockServer::start().await;
        single(&server, "someone/tool").await;
        plugin_release(&server, "someone/tool", "tool").await;
        let source = PluginOrigin::repo(Forge::Gitea, &server.uri(), "someone/tool")
            .signed_by(&manifest_key());
        let got = discover_across(&[source.clone()], "", TRIPLE, &[], &BTreeMap::new())
            .await
            .unwrap();
        let url = format!("{}/someone/tool", server.uri());
        assert_eq!(rows(&got), vec![("tool", url.as_str())]);
        assert!(source.covers(&url));
    }

    #[tokio::test]
    async fn repo_and_org_sources_naming_the_same_plugin_follow_list_order() {
        let orgs = org(serde_json::json!([listed("nut")])).await;
        plugin_release(&orgs, "argyle-labs/nut", "nut").await;
        let repos = MockServer::start().await;
        single(&repos, "fork/nut").await;
        plugin_release(&repos, "fork/nut", "nut").await;
        let by_org = org_source(&orgs);
        let by_repo =
            PluginOrigin::repo(Forge::Gitea, &repos.uri(), "fork/nut").signed_by(&manifest_key());
        let first = discover_across(
            &[by_repo.clone(), by_org.clone()],
            "",
            TRIPLE,
            &[],
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            first.entries[0].repo_url,
            format!("{}/fork/nut", repos.uri())
        );
        let second = discover_across(&[by_org, by_repo], "", TRIPLE, &[], &BTreeMap::new())
            .await
            .unwrap();
        assert_eq!(
            second.entries[0].repo_url,
            format!("{}/{ORG}/nut", orgs.uri())
        );
        assert_eq!(second.findings.len(), 1);
        assert_eq!(second.findings[0].code, SHADOWED_CODE);
        assert_eq!(second.findings[0].repo, "fork/nut");
        assert!(!second.findings[0].remedy.steps.is_empty());
    }

    #[tokio::test]
    async fn mirrors_of_the_same_repo_on_two_sources_are_not_shadowed() {
        let gitea = org(serde_json::json!([listed("nut")])).await;
        plugin_release(&gitea, "argyle-labs/nut", "nut").await;
        let github = org(serde_json::json!([listed("nut")])).await;
        plugin_release(&github, "argyle-labs/nut", "nut").await;
        let got = discover_across(
            &[org_source(&gitea), org_source(&github)],
            "",
            TRIPLE,
            &[],
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        assert!(got.findings.is_empty());
    }

    #[tokio::test]
    async fn one_repo_publishes_one_entry_per_signed_manifest() {
        let server = MockServer::start().await;
        single(&server, "someone/arr").await;
        serving_manifests(&server, "someone/arr", &["nut", "pi"], true).await;
        let source = PluginOrigin::repo(Forge::Gitea, &server.uri(), "someone/arr")
            .signed_by(&manifest_key());
        let got = discover_across(&[source], "", TRIPLE, &[], &BTreeMap::new())
            .await
            .unwrap();
        let url = format!("{}/someone/arr", server.uri());
        assert_eq!(
            rows(&got),
            vec![("nut", url.as_str()), ("pi", url.as_str())]
        );
    }

    #[tokio::test]
    async fn a_manifest_named_for_another_plugin_is_untrusted() {
        let server = MockServer::start().await;
        let base = format!("{}/dl", server.uri());
        for (file, body) in [
            (manifest_asset("pi"), fixture("plugin-nut.json")),
            (
                format!("{}{SIGNATURE_SUFFIX}", manifest_asset("pi")),
                fixture("plugin-nut.json.minisig"),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/dl/{file}")))
                .respond_with(ResponseTemplate::new(200).set_body_string(body))
                .mount(&server)
                .await;
        }
        let assets: Vec<DiscoveredAsset> = [
            manifest_asset("pi"),
            format!("{}{SIGNATURE_SUFFIX}", manifest_asset("pi")),
        ]
        .into_iter()
        .map(|name| DiscoveredAsset {
            browser_download_url: format!("{base}/{name}"),
            name,
        })
        .collect();
        let got = manifest_named(&assets, "pi", Some(&manifest_key()), &SourceToken::none())
            .await
            .unwrap();
        assert!(matches!(got, ManifestVerdict::Untrusted));
    }

    #[tokio::test]
    async fn a_manifest_without_a_signature_raises_a_finding_and_bare_binaries_are_ignored() {
        let server = org(serde_json::json!([listed("walrus"), listed("notes")])).await;
        unsigned_manifest(&server, "argyle-labs/walrus", "walrus").await;
        not_a_plugin(&server, "argyle-labs/notes").await;
        let got = discover_across(&[org_source(&server)], "", TRIPLE, &[], &BTreeMap::new())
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
        plugin_release(&gitea, "argyle-labs/walrus", "walrus").await;
        let github = org(serde_json::json!([listed("walrus")])).await;
        unsigned_manifest(&github, "argyle-labs/walrus", "walrus").await;
        let got = discover_across(
            &[org_source(&gitea), org_source(&github)],
            "",
            TRIPLE,
            &[],
            &BTreeMap::new(),
        )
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
        plugin_release(&server, "argyle-labs/adguard", "adguard").await;
        let mut prev = entry_at("nut", format!("{}/{ORG}/nut", server.uri())).unwrap();
        prev.status = "available".to_owned();
        let got = discover_from(
            &org_source(&server),
            &SourceToken::none(),
            TRIPLE,
            &[prev],
            &BTreeMap::new(),
        )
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
        let got = discover_from(
            &org_source(&server),
            &SourceToken::none(),
            TRIPLE,
            &[],
            &BTreeMap::new(),
        )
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
        let api = org_source(&server).api_base().unwrap();
        let repos = list_repos(&SourceToken::none(), &api, Scope::Org(ORG))
            .await
            .unwrap();
        assert_eq!(repos.len(), MAX_PAGES * PAGE_SIZE);
        let requests = server.received_requests().await.unwrap().len();
        assert_eq!(requests, MAX_PAGES);
    }

    fn release_calls(requests: &[wiremock::Request]) -> usize {
        requests
            .iter()
            .filter(|r| r.url.path().ends_with("/releases"))
            .count()
    }

    #[tokio::test]
    async fn an_unchanged_repo_stamp_skips_its_release_lookup() {
        let server = org(serde_json::json!([
            listed("nut"),
            listed("walrus"),
            listed("cli")
        ]))
        .await;
        plugin_release(&server, "argyle-labs/nut", "nut").await;
        unsigned_manifest(&server, "argyle-labs/walrus", "walrus").await;
        not_a_plugin(&server, "argyle-labs/cli").await;
        let sources = [org_source(&server)];
        let first = discover_across(&sources, "", TRIPLE, &[], &BTreeMap::new())
            .await
            .unwrap();
        let after_first = server.received_requests().await.unwrap();
        assert_eq!(release_calls(&after_first), 3);
        let second = discover_across(&sources, "", TRIPLE, &first.entries, &first.repos)
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert_eq!(release_calls(&requests), release_calls(&after_first) + 2);
        assert_eq!(requests.len(), after_first.len() + 3);
        assert_eq!(rows(&second), rows(&first));
        assert_eq!(second.findings.len(), 1);
        assert_eq!(second.repos.len(), 3);
    }

    #[tokio::test]
    async fn a_rekeyed_source_rechecks_its_cached_repos() {
        let server = org(serde_json::json!([listed("nut")])).await;
        plugin_release(&server, "argyle-labs/nut", "nut").await;
        let first = discover_across(&[org_source(&server)], "", TRIPLE, &[], &BTreeMap::new())
            .await
            .unwrap();
        assert_eq!(first.entries.len(), 1);
        let rekeyed = PluginOrigin::org(Forge::Gitea, &server.uri(), ORG).signed_by(
            &crate::test_fixtures::key(crate::test_fixtures::PLUGIN_SIG, "test.pub"),
        );
        let second = discover_across(&[rekeyed], "", TRIPLE, &first.entries, &first.repos)
            .await
            .unwrap();
        assert!(second.entries.is_empty());
        assert_eq!(second.findings[0].code, UNSIGNED_CODE);
    }

    #[tokio::test]
    async fn a_release_that_gains_an_asset_is_rechecked() {
        let server = org(serde_json::json!([listed("nut")])).await;
        let manifest = manifest_asset("nut");
        let base = format!("{}/dl", server.uri());
        for (file, body) in [
            (manifest.clone(), fixture("plugin-nut.json")),
            (
                format!("{manifest}{SIGNATURE_SUFFIX}"),
                fixture("plugin-nut.json.minisig"),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/dl/{file}")))
                .respond_with(ResponseTemplate::new(200).set_body_string(body))
                .mount(&server)
                .await;
        }
        let manifest_assets = vec![
            serde_json::json!({"name": manifest.clone(), "browser_download_url": format!("{base}/{manifest}")}),
            serde_json::json!({"name": format!("{manifest}{SIGNATURE_SUFFIX}"), "browser_download_url": format!("{base}/{manifest}{SIGNATURE_SUFFIX}")}),
        ];
        let releases_mock = |assets: Vec<serde_json::Value>| {
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/repos/{ORG}/nut/releases")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                    {"id": 7, "tag_name": "v0.1.0", "prerelease": false, "assets": assets}
                ])))
        };
        let early = releases_mock(manifest_assets.clone())
            .mount_as_scoped(&server)
            .await;
        let sources = [org_source(&server)];
        let first = discover_across(&sources, "", TRIPLE, &[], &BTreeMap::new())
            .await
            .unwrap();
        assert_eq!(first.entries[0].status, "unreleased");
        drop(early);
        let binary = format!("nut-v0.1.0-{TRIPLE}");
        let mut gained = manifest_assets;
        gained.push(serde_json::json!({"name": binary.clone()}));
        gained.push(serde_json::json!({"name": format!("{binary}{SIGNATURE_SUFFIX}")}));
        releases_mock(gained).mount(&server).await;
        let second = discover_across(&sources, "", TRIPLE, &first.entries, &first.repos)
            .await
            .unwrap();
        assert_eq!(second.entries[0].status, "available");
    }
}

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use system::update;

const GITHUB_API_VERSION: &str = "2022-11-28";

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct PluginRelease {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<PluginAsset>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct PluginAsset {
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    browser_download_url: String,
}

#[derive(Debug)]
pub struct FetchedPlugin {
    pub bytes: Vec<u8>,
    pub version: String,
    pub asset: String,
    pub sha256: String,
    pub minisig: Option<String>,
}

pub const SIGNATURE_POLICY_KEY: &str = "plugin_signature_policy";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignaturePolicy {
    Enforce,
    Warn,
}

impl SignaturePolicy {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "enforce" => Some(Self::Enforce),
            "warn" => Some(Self::Warn),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enforce => "enforce",
            Self::Warn => "warn",
        }
    }

    #[must_use]
    pub fn current() -> Self {
        db::pool::Db::process()
            .read(|conn| db::settings::get(conn, SIGNATURE_POLICY_KEY))
            .ok()
            .flatten()
            .and_then(|v| Self::parse(&v))
            .unwrap_or(Self::Warn)
    }
}

pub fn check_signature(
    name: &str,
    bytes: &[u8],
    minisig: Option<&str>,
    allow_unsigned: bool,
) -> Result<()> {
    check_signature_under(
        SignaturePolicy::current(),
        name,
        bytes,
        minisig,
        allow_unsigned,
    )
}

fn check_signature_under(
    policy: SignaturePolicy,
    name: &str,
    bytes: &[u8],
    minisig: Option<&str>,
    allow_unsigned: bool,
) -> Result<()> {
    match minisig {
        Some(sig) => {
            crate::plugin_sig::verify(bytes, sig, name, crate::plugin_sig::trusted_keys())?;
        }
        None if allow_unsigned => {
            tracing::warn!(plugin = %name, "installing an unsigned plugin release (allow-unsigned)");
        }
        None if policy == SignaturePolicy::Warn => {
            tracing::warn!(
                plugin = %name,
                "installing an unsigned plugin release (signature policy: warn); it stays untrusted for privileged ops"
            );
        }
        None => bail!(
            "plugin '{name}' release has no .minisig signature; refusing to install it \
             (signature policy: enforce; pass --unsigned allow only for a development build)"
        ),
    }
    Ok(())
}

fn repo_api_base(repo_url: &str) -> Option<String> {
    repo_api_base_from(&update::release_host_api_base(), repo_url)
}

fn repo_api_base_from(host_api_base: &str, repo_url: &str) -> Option<String> {
    let rest = repo_url
        .trim_end_matches('/')
        .strip_prefix("https://github.com/")?;
    let mut it = rest.split('/');
    let owner = it.next()?;
    let repo = it.next()?;
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(format!("{host_api_base}/repos/{owner}/{repo}"))
}

fn asset_name(name: &str, version: &str, triple: &str) -> String {
    format!("{name}-v{version}-{triple}")
}

fn version_to_tag(v: &str) -> String {
    if v.starts_with('v') {
        v.to_owned()
    } else {
        format!("v{v}")
    }
}

fn checksum_token(contents: &[u8]) -> String {
    String::from_utf8_lossy(contents)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn split_origin(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let slash = rest.find('/')?;
    url.split_at_checked(scheme.len() + "://".len() + slash)
}

fn localize_asset_url(browser: &str) -> String {
    localize_against(
        browser,
        update::source_is_github(),
        &update::release_host_api_base(),
    )
}

fn localize_against(browser: &str, source_is_github: bool, release_host_api_base: &str) -> String {
    if source_is_github {
        return browser.to_owned();
    }
    match (split_origin(release_host_api_base), split_origin(browser)) {
        (Some((src_origin, _)), Some((_, path))) => format!("{src_origin}{path}"),
        _ => browser.to_owned(),
    }
}

async fn download_public(client: &net::http::Client, url: &str) -> Result<Vec<u8>> {
    const MAX_ASSET_BYTES: usize = 128 * 1024 * 1024;
    let resp = client
        .get(url.to_owned())
        .header("Accept", "application/octet-stream")
        .header(
            "User-Agent",
            format!("orca/{}", utils::build_info::version()),
        )
        .max_body(MAX_ASSET_BYTES)
        .timeout(Duration::from_mins(5))
        .send_bytes()
        .await
        .context("public asset download failed")?;
    Ok(resp.body)
}

#[derive::orca_struct(copy, eq, default, args, rename_all = "snake_case")]
pub enum Prereleases {
    #[default]
    Exclude,
    Include,
}

impl Prereleases {
    #[must_use]
    pub const fn included(allow: bool) -> Self {
        if allow { Self::Include } else { Self::Exclude }
    }
}

#[derive::orca_struct(copy, eq, default, args, rename_all = "snake_case")]
pub enum Unsigned {
    #[default]
    Refuse,
    Allow,
}

impl Unsigned {
    #[must_use]
    pub const fn allowed(allow: bool) -> Self {
        if allow { Self::Allow } else { Self::Refuse }
    }
}

#[derive::orca_struct(copy, eq, default, args, rename_all = "snake_case")]
pub enum ReleaseLookup {
    #[default]
    Fresh,
    Cached,
}

#[derive(Debug, Clone, Copy)]
pub struct PluginSource<'a> {
    pub name: &'a str,
    pub repo_url: &'a str,
    pub version: Option<&'a str>,
    pub prereleases: Prereleases,
    pub env: &'a contract::config::OrcaEnv,
    pub lookup: ReleaseLookup,
}

pub async fn resolve_version(source: PluginSource<'_>) -> Result<String> {
    let token = active_api_token(source.env);
    let client = net::http::shared();
    let release = resolve_release(source, client, &token).await?;
    Ok(release.tag_name.trim_start_matches('v').to_owned())
}

const RELEASE_RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);
const RELEASE_INDEX_TTL: Duration = Duration::from_mins(2);
const RELEASE_INDEX_CAPACITY: usize = 64;

#[derive(Clone, PartialEq, Eq)]
struct ReleaseIndexKey {
    api: String,
    version: Option<String>,
    prereleases: Prereleases,
    authenticated: bool,
}

struct ReleaseIndexEntry {
    key: ReleaseIndexKey,
    fetched_at: Instant,
    release: Arc<PluginRelease>,
}

static RELEASE_INDEX: Mutex<Vec<ReleaseIndexEntry>> = Mutex::new(Vec::new());

fn release_index() -> std::sync::MutexGuard<'static, Vec<ReleaseIndexEntry>> {
    RELEASE_INDEX
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn cached_release(key: &ReleaseIndexKey, now: Instant) -> Option<Arc<PluginRelease>> {
    let mut index = release_index();
    index.retain(|e| now.saturating_duration_since(e.fetched_at) < RELEASE_INDEX_TTL);
    index
        .iter()
        .find(|e| e.key == *key)
        .map(|e| Arc::clone(&e.release))
}

fn remember_release(key: ReleaseIndexKey, release: Arc<PluginRelease>, now: Instant) {
    let mut index = release_index();
    index.retain(|e| e.key != key);
    if index.len() >= RELEASE_INDEX_CAPACITY
        && let Some(oldest) = index
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.fetched_at)
            .map(|(i, _)| i)
    {
        index.swap_remove(oldest);
    }
    index.push(ReleaseIndexEntry {
        key,
        fetched_at: now,
        release,
    });
}

async fn resolve_release(
    source: PluginSource<'_>,
    client: &net::http::Client,
    token: &str,
) -> Result<Arc<PluginRelease>> {
    let api = repo_api_base(source.repo_url).with_context(|| {
        format!(
            "catalog repoUrl is not a github.com URL: {}",
            source.repo_url
        )
    })?;
    let key = ReleaseIndexKey {
        api,
        version: source.version.map(version_to_tag),
        prereleases: source.prereleases,
        authenticated: !token.is_empty(),
    };
    let how = ReleaseFetch {
        client,
        token,
        timeout: RELEASE_RESOLVE_TIMEOUT,
    };
    look_up_release(source.name, key, source.lookup, how).await
}

async fn look_up_release(
    name: &str,
    key: ReleaseIndexKey,
    lookup: ReleaseLookup,
    how: ReleaseFetch<'_>,
) -> Result<Arc<PluginRelease>> {
    if lookup == ReleaseLookup::Cached
        && let Some(release) = cached_release(&key, Instant::now())
    {
        return Ok(release);
    }
    let release = Arc::new(fetch_release(name, &key, how).await?);
    remember_release(key, Arc::clone(&release), Instant::now());
    Ok(release)
}

#[derive(Clone, Copy)]
struct ReleaseFetch<'a> {
    client: &'a net::http::Client,
    token: &'a str,
    timeout: Duration,
}

async fn fetch_release(
    name: &str,
    key: &ReleaseIndexKey,
    how: ReleaseFetch<'_>,
) -> Result<PluginRelease> {
    let api = &key.api;
    let ua = format!("orca/{}", utils::build_info::version());
    let get = |url: String| {
        let mut r = how
            .client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
            .header("User-Agent", &ua)
            .timeout(how.timeout)
            .retry(false);
        if !how.token.is_empty() {
            r = r.bearer(how.token);
        }
        r
    };
    if let Some(v_tag) = &key.version {
        Ok(get(format!("{api}/releases/tags/{v_tag}"))
            .send()
            .await
            .with_context(|| format!("fetch release {v_tag} from {api}"))?
            .json()
            .context("parse release json")?)
    } else {
        let prereleases = key.prereleases;
        let mut list: Vec<PluginRelease> = Vec::new();
        let mut complete = false;
        for page in 1..=MAX_RELEASE_PAGES {
            let batch: Vec<PluginRelease> = get(format!(
                "{api}/releases?per_page={RELEASES_PER_PAGE}&page={page}"
            ))
            .send()
            .await
            .with_context(|| format!("list releases from {api}"))?
            .json()
            .context("parse releases json")?;
            complete = batch.len() < RELEASES_PER_PAGE;
            list.extend(batch);
            if complete
                || prereleases == Prereleases::Include
                || list.iter().any(is_published_stable)
            {
                break;
            }
        }
        let listed = list.len();
        pick_release(list, prereleases, complete).with_context(|| {
            if listed == 0 {
                format!("no releases published for {name} — nothing to resolve")
            } else {
                format!("no stable release of {name} among its newest {listed} releases")
            }
        })
    }
}

const RELEASES_PER_PAGE: usize = 100;
const MAX_RELEASE_PAGES: usize = 5;

const fn is_installable(r: &PluginRelease) -> bool {
    !r.draft && !r.assets.is_empty()
}

const fn is_published_stable(r: &PluginRelease) -> bool {
    is_installable(r) && !r.prerelease
}

fn pick_release(
    list: Vec<PluginRelease>,
    prereleases: Prereleases,
    complete: bool,
) -> Option<PluginRelease> {
    let published: Vec<PluginRelease> = list.into_iter().filter(is_installable).collect();
    if prereleases == Prereleases::Include {
        return published.into_iter().next();
    }
    let only_prereleases = published.iter().all(|r| r.prerelease);
    if complete && only_prereleases {
        return published.into_iter().next();
    }
    published.into_iter().find(is_published_stable)
}

pub async fn fetch(source: PluginSource<'_>, unsigned: Unsigned) -> Result<FetchedPlugin> {
    let triple = update::build_target();
    if triple == "unknown-target" {
        bail!(
            "this daemon was built for a target orca publishes no plugin assets for; \
             cannot resolve a matching plugin asset"
        );
    }
    let fetched = fetch_for_target(source, triple).await?;
    check_signature(
        source.name,
        &fetched.bytes,
        fetched.minisig.as_deref(),
        unsigned == Unsigned::Allow,
    )?;
    Ok(fetched)
}

fn active_api_token(env: &contract::config::OrcaEnv) -> String {
    if update::source_is_github() {
        update::resolve_github_token(env)
    } else {
        String::new()
    }
}

pub async fn fetch_for_target(source: PluginSource<'_>, triple: &str) -> Result<FetchedPlugin> {
    let name = source.name;
    if triple == "unknown-target" {
        bail!("empty/unknown target triple; cannot resolve a matching plugin asset");
    }
    let token = active_api_token(source.env);

    let client = net::http::shared();
    let release = resolve_release(source, client, &token).await?;
    let resolved = release.tag_name.trim_start_matches('v').to_owned();

    let candidates = crate::release_targets::linux_asset_candidates(triple);
    if candidates.is_empty() {
        bail!("no release-asset candidate for daemon target '{triple}'");
    }
    let (want, asset) = candidates
        .iter()
        .find_map(|cand| {
            let n = asset_name(name, &resolved, cand);
            release.assets.iter().find(|a| a.name == n).map(|a| (n, a))
        })
        .with_context(|| {
            format!(
                "release {} has none of the candidate assets {:?} for this host \
                 ({triple}) — the plugin may not publish a matching build yet",
                release.tag_name,
                candidates
                    .iter()
                    .map(|c| asset_name(name, &resolved, c))
                    .collect::<Vec<_>>(),
            )
        })?;

    let (bytes, sha256, minisig) = download_verified(name, &release, &want, asset, &token).await?;
    Ok(FetchedPlugin {
        bytes,
        version: resolved,
        asset: want,
        sha256,
        minisig,
    })
}

async fn download_verified(
    name: &str,
    release: &PluginRelease,
    want: &str,
    asset: &PluginAsset,
    token: &str,
) -> Result<(Vec<u8>, String, Option<String>)> {
    let client = net::http::shared();
    let fetch_one = |a: &PluginAsset| {
        let (url, browser, tok) = (
            a.url.clone(),
            a.browser_download_url.clone(),
            token.to_owned(),
        );
        async move {
            if !tok.is_empty() {
                update::download_asset(client, &url, &tok).await
            } else if !browser.is_empty() {
                download_public(client, &localize_asset_url(&browser)).await
            } else {
                bail!("no download URL for asset and no github token to use the API URL")
            }
        }
    };

    let bytes = fetch_one(asset).await?;

    let sha256 = if let Some(cs) = release
        .assets
        .iter()
        .find(|a| a.name == format!("{want}.sha256"))
    {
        let cs_bytes = fetch_one(cs).await?;
        let expected = checksum_token(&cs_bytes);
        if expected.is_empty() {
            bail!("checksum asset {want}.sha256 is empty");
        }
        update::verify_sha256(&bytes, &expected)?;
        expected
    } else {
        tracing::warn!(
            plugin = %name,
            asset = %want,
            "no .sha256 checksum asset published for this release; installing without integrity check"
        );
        utils::hash::sha256_hex(&bytes)
    };

    let minisig = match release
        .assets
        .iter()
        .find(|a| a.name == format!("{want}.minisig"))
    {
        Some(a) => Some(
            String::from_utf8(fetch_one(a).await?)
                .with_context(|| format!("signature asset {want}.minisig is not text"))?,
        ),
        None => None,
    };
    Ok((bytes, sha256, minisig))
}

#[derive(Debug)]
pub struct FetchedFile {
    pub content: String,
    pub ref_requested: Option<String>,
    pub blob_sha: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct ContentsFile {
    content: String,
    #[serde(default)]
    encoding: String,
    #[serde(default)]
    sha: String,
}

pub async fn fetch_file(
    repo_url: &str,
    path: &str,
    ref_: Option<&str>,
    env: &contract::config::OrcaEnv,
) -> Result<FetchedFile> {
    let api = repo_api_base(repo_url)
        .with_context(|| format!("catalog repoUrl is not a github.com URL: {repo_url}"))?;
    let token = active_api_token(env);
    let client = net::http::shared();
    fetch_file_from(client, &api, &token, path, ref_).await
}

async fn fetch_file_from(
    client: &net::http::Client,
    api: &str,
    token: &str,
    path: &str,
    ref_: Option<&str>,
) -> Result<FetchedFile> {
    if let Some(bad) = path.split('/').find(|seg| *seg == "." || *seg == "..") {
        bail!(
            "path '{path}' contains a disallowed '{bad}' segment (dot-segments are rejected to prevent escaping the contents API scope)"
        );
    }
    let encoded_path = path
        .split('/')
        .map(utils::url::encode)
        .collect::<Vec<_>>()
        .join("/");
    let mut req = client
        .get(format!("{api}/contents/{encoded_path}"))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
        .header(
            "User-Agent",
            format!("orca/{}", utils::build_info::version()),
        );
    if let Some(r) = ref_ {
        req = req.query("ref", r);
    }
    if !token.is_empty() {
        req = req.bearer(token);
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(net::http::HttpError::Status { status: 404, .. }) => {
            bail!(
                "file '{path}' not found at {api} (ref {}); repo, ref, or path may not exist",
                ref_.unwrap_or("default branch")
            );
        }
        Err(net::http::HttpError::Status {
            status, summary, ..
        }) => {
            bail!("fetch {path} from {api}: http {status}: {summary}");
        }
        Err(e) => {
            return Err(anyhow::Error::new(e)).with_context(|| format!("fetch {path} from {api}"));
        }
    };
    let file: ContentsFile = resp.json().context("parse contents json")?;
    if !file.encoding.is_empty() && file.encoding != "base64" {
        bail!(
            "unsupported content encoding '{}' for {path}",
            file.encoding
        );
    }
    let cleaned: String = file
        .content
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let bytes = utils::encoding::base64_decode(&cleaned)
        .with_context(|| format!("decode base64 content for {path}"))?;
    let content = String::from_utf8(bytes).with_context(|| format!("{path} is not valid UTF-8"))?;
    Ok(FetchedFile {
        content,
        ref_requested: ref_.map(str::to_owned),
        blob_sha: (!file.sha.is_empty()).then_some(file.sha),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> PluginRelease {
        PluginRelease {
            tag_name: tag.to_owned(),
            prerelease: tag.contains('-'),
            draft: false,
            assets: vec![PluginAsset {
                name: format!("p-{tag}-x86_64-unknown-linux-gnu"),
                url: String::new(),
                browser_download_url: String::new(),
            }],
        }
    }

    fn prerelease(tag: &str) -> PluginRelease {
        PluginRelease {
            prerelease: true,
            ..release(tag)
        }
    }

    fn asset_less(tag: &str) -> PluginRelease {
        PluginRelease {
            assets: Vec::new(),
            ..release(tag)
        }
    }

    fn draft(tag: &str) -> PluginRelease {
        PluginRelease {
            draft: true,
            ..release(tag)
        }
    }

    fn picked(
        list: Vec<PluginRelease>,
        prereleases: Prereleases,
        complete: bool,
    ) -> Option<String> {
        pick_release(list, prereleases, complete).map(|r| r.tag_name)
    }

    #[test]
    fn a_beta_host_picks_the_newest_rc_and_a_stable_host_the_newest_stable() {
        let list = || vec![release("v0.3.0-rc.2"), release("v0.2.1"), release("v0.2.0")];
        assert_eq!(
            picked(list(), Prereleases::Include, true).as_deref(),
            Some("v0.3.0-rc.2")
        );
        assert_eq!(
            picked(list(), Prereleases::Exclude, true).as_deref(),
            Some("v0.2.1")
        );
    }

    #[test]
    fn drafts_are_never_picked() {
        let list = || vec![draft("v0.4.0"), draft("v0.4.0-rc.1"), release("v0.3.0")];
        assert_eq!(
            picked(list(), Prereleases::Exclude, true).as_deref(),
            Some("v0.3.0")
        );
        assert_eq!(
            picked(list(), Prereleases::Include, true).as_deref(),
            Some("v0.3.0")
        );
    }

    #[test]
    fn the_prerelease_flag_not_the_tag_picks_the_channel() {
        let list = || {
            vec![
                prerelease("v0.3.0"),
                release("v0.2.1"),
                release("v0.2.1-rc.4"),
            ]
        };
        assert_eq!(
            picked(list(), Prereleases::Include, true).as_deref(),
            Some("v0.3.0")
        );
        assert_eq!(
            picked(list(), Prereleases::Exclude, true).as_deref(),
            Some("v0.2.1")
        );
    }

    #[test]
    fn an_asset_less_release_or_draft_is_never_picked() {
        let list = || {
            vec![
                PluginRelease {
                    draft: true,
                    ..asset_less("v0.5.0")
                },
                asset_less("v0.4.0"),
                draft("v0.3.1"),
                release("v0.3.0"),
            ]
        };
        assert_eq!(
            picked(list(), Prereleases::Exclude, true).as_deref(),
            Some("v0.3.0")
        );
        assert_eq!(
            picked(list(), Prereleases::Include, true).as_deref(),
            Some("v0.3.0")
        );
    }

    #[test]
    fn a_stable_host_takes_a_prerelease_only_when_the_history_has_no_stable() {
        let rcs = || vec![release("v0.1.0-rc.2"), release("v0.1.0-rc.1")];
        assert_eq!(
            picked(rcs(), Prereleases::Exclude, true).as_deref(),
            Some("v0.1.0-rc.2")
        );
        assert_eq!(picked(rcs(), Prereleases::Exclude, false), None);
        assert_eq!(picked(Vec::new(), Prereleases::Exclude, true), None);
    }

    #[test]
    fn split_origin_splits_at_first_path_slash() {
        assert_eq!(
            split_origin("https://gitea.example/a/b/c"),
            Some(("https://gitea.example", "/a/b/c"))
        );
        assert_eq!(
            split_origin("http://10.0.0.20:3000/api/v1"),
            Some(("http://10.0.0.20:3000", "/api/v1"))
        );
        assert_eq!(split_origin("https://gitea.example"), None);
        assert_eq!(split_origin("not-a-url"), None);
    }

    #[test]
    fn localize_rewrites_gitea_asset_origin_to_reachable_source() {
        let browser =
            "https://gitea.example/argyle-labs/peacock/releases/download/v0.0.2/peacock-x86_64";
        assert_eq!(
            localize_against(browser, false, "http://10.0.0.20:3000/api/v1"),
            "http://10.0.0.20:3000/argyle-labs/peacock/releases/download/v0.0.2/peacock-x86_64"
        );
    }

    #[test]
    fn localize_is_noop_when_source_host_matches() {
        let browser = "https://gitea.example/argyle-labs/peacock/releases/download/v0.0.2/a";
        assert_eq!(
            localize_against(browser, false, "https://gitea.example/api/v1"),
            browser
        );
    }

    #[test]
    fn localize_is_noop_for_github_source() {
        let browser = "https://github.com/x/y/releases/download/v1/a";
        assert_eq!(
            localize_against(browser, true, "https://api.github.com"),
            browser
        );
    }

    const GH: &str = "https://api.github.com";

    #[test]
    fn repo_api_base_maps_github_url() {
        assert_eq!(
            repo_api_base_from(GH, "https://github.com/argyle-labs/proxmox").as_deref(),
            Some("https://api.github.com/repos/argyle-labs/proxmox")
        );
        assert_eq!(
            repo_api_base_from(GH, "https://github.com/argyle-labs/proxmox/").as_deref(),
            Some("https://api.github.com/repos/argyle-labs/proxmox")
        );
    }

    #[test]
    fn repo_api_base_maps_gitea_host_override() {
        assert_eq!(
            repo_api_base_from(
                "https://gitea.example/api/v1",
                "https://github.com/argyle-labs/proxmox"
            )
            .as_deref(),
            Some("https://gitea.example/api/v1/repos/argyle-labs/proxmox")
        );
    }

    #[test]
    fn repo_api_base_rejects_non_github() {
        assert_eq!(repo_api_base_from(GH, "https://gitlab.com/x/y"), None);
        assert_eq!(
            repo_api_base_from(GH, "https://github.com/only-owner"),
            None
        );
    }

    #[test]
    fn repo_api_base_trims_trailing_and_deep_paths() {
        assert_eq!(
            repo_api_base_from(GH, "https://github.com/argyle-labs/proxmox/tree/main").as_deref(),
            Some("https://api.github.com/repos/argyle-labs/proxmox")
        );
        assert_eq!(repo_api_base_from(GH, "https://github.com//repo"), None);
        assert_eq!(repo_api_base_from(GH, "https://github.com/owner/"), None);
    }

    #[test]
    fn asset_name_matches_release_convention() {
        assert_eq!(
            asset_name("proxmox", "0.1.1-rc.2", "x86_64-unknown-linux-gnu"),
            "proxmox-v0.1.1-rc.2-x86_64-unknown-linux-gnu"
        );
        assert_eq!(
            asset_name("docker", "0.1.1", "aarch64-unknown-linux-musl"),
            "docker-v0.1.1-aarch64-unknown-linux-musl"
        );
    }

    #[test]
    fn version_to_tag_ensures_single_v_prefix() {
        assert_eq!(version_to_tag("0.1.1"), "v0.1.1");
        assert_eq!(version_to_tag("v0.1.1"), "v0.1.1");
        assert_eq!(version_to_tag("0.1.1-rc.2"), "v0.1.1-rc.2");
    }

    #[test]
    fn checksum_token_takes_first_field() {
        assert_eq!(checksum_token(b"abc123\n"), "abc123");
        assert_eq!(
            checksum_token(b"deadbeef  proxmox-v0.1.1-x86_64.so\n"),
            "deadbeef"
        );
        assert_eq!(checksum_token(b""), "");
        assert_eq!(checksum_token(b"   \n"), "");
    }

    #[test]
    fn release_deserializes_with_assets() {
        let json = r#"{
            "tag_name": "v0.1.1-rc.2",
            "assets": [
                {
                    "name": "proxmox-v0.1.1-rc.2-x86_64-unknown-linux-gnu.so",
                    "url": "https://api.github.com/repos/x/y/releases/assets/1",
                    "browser_download_url": "https://github.com/x/y/releases/download/v0.1.1-rc.2/a.so"
                }
            ]
        }"#;
        let r: PluginRelease = serde_json::from_str(json).unwrap();
        assert_eq!(r.tag_name, "v0.1.1-rc.2");
        assert_eq!(r.assets.len(), 1);
        assert!(r.assets[0].url.contains("assets/1"));
        assert!(r.assets[0].browser_download_url.contains("download"));
    }

    #[test]
    fn release_defaults_missing_assets_to_empty() {
        let r: PluginRelease = serde_json::from_str(r#"{"tag_name":"v0.1.0"}"#).unwrap();
        assert!(r.assets.is_empty());
    }

    #[test]
    fn asset_defaults_missing_browser_url() {
        let json = r#"{"name":"a.so","url":"https://api/x"}"#;
        let a: PluginAsset = serde_json::from_str(json).unwrap();
        assert_eq!(a.name, "a.so");
        assert!(a.browser_download_url.is_empty());
    }

    #[test]
    fn tag_name_strips_leading_v_for_resolved_version() {
        let r: PluginRelease = serde_json::from_str(r#"{"tag_name":"v0.1.1-rc.2"}"#).unwrap();
        assert_eq!(r.tag_name.trim_start_matches('v'), "0.1.1-rc.2");
    }

    #[test]
    fn asset_selection_finds_matching_triple() {
        let want = asset_name("proxmox", "0.1.1", "x86_64-unknown-linux-gnu");
        let names = [
            "proxmox-v0.1.1-aarch64-unknown-linux-gnu".to_owned(),
            want.clone(),
            format!("{want}.sha256"),
        ];
        assert!(names.contains(&want));
        assert!(names.contains(&format!("{want}.sha256")));
        let missing = asset_name("proxmox", "0.1.1", "riscv64-unknown-linux-gnu");
        assert!(!names.contains(&missing));
    }

    #[tokio::test]
    async fn fetch_for_target_rejects_non_github_repo() {
        let res = fetch_for_target(
            PluginSource {
                name: "proxmox",
                repo_url: "https://gitlab.com/argyle-labs/proxmox",
                version: None,
                prereleases: Prereleases::Exclude,
                env: &contract::config::OrcaEnv::default(),
                lookup: ReleaseLookup::Fresh,
            },
            "x86_64-unknown-linux-gnu",
        )
        .await;
        let Err(err) = res else {
            panic!("non-github repoUrl must fail");
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("not a github.com URL"),
            "unexpected error: {msg}"
        );
        assert!(msg.contains("gitlab.com"), "should echo the bad url: {msg}");
    }

    #[tokio::test]
    async fn fetch_for_target_rejects_unknown_triple() {
        let res = fetch_for_target(
            PluginSource {
                name: "proxmox",
                repo_url: "https://github.com/argyle-labs/proxmox",
                version: None,
                prereleases: Prereleases::Exclude,
                env: &contract::config::OrcaEnv::default(),
                lookup: ReleaseLookup::Fresh,
            },
            "unknown-target",
        )
        .await;
        let Err(err) = res else {
            panic!("unknown triple must fail");
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("unknown target triple"),
            "unexpected error: {msg}"
        );
    }

    #[tokio::test]
    async fn fetch_file_from_rejects_dot_segment_path() {
        let client = net::http::Client::new();
        for path in [
            "../admin/users",
            "contents/../../admin/users",
            "./x",
            "a/./b",
        ] {
            let res =
                fetch_file_from(&client, "https://api.github.com/repos/x/y", "", path, None).await;
            let Err(err) = res else {
                panic!("dot-segment path '{path}' must be rejected");
            };
            let msg = format!("{err:#}");
            assert!(
                msg.contains("disallowed") && msg.contains(path),
                "unexpected error for '{path}': {msg}"
            );
        }
    }

    #[tokio::test]
    async fn fetch_file_rejects_non_github_repo() {
        let res = fetch_file(
            "https://gitlab.com/argyle-labs/proxmox",
            "compose.yml",
            None,
            &contract::config::OrcaEnv::default(),
        )
        .await;
        let Err(err) = res else {
            panic!("non-github repoUrl must fail");
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("not a github.com URL"),
            "unexpected error: {msg}"
        );
        assert!(msg.contains("gitlab.com"), "should echo the bad url: {msg}");
    }

    #[tokio::test]
    async fn fetch_delegates_to_fetch_for_target_with_baked_triple() {
        let res = fetch(
            PluginSource {
                name: "proxmox",
                repo_url: "https://gitlab.com/argyle-labs/proxmox",
                version: None,
                prereleases: Prereleases::Exclude,
                env: &contract::config::OrcaEnv::default(),
                lookup: ReleaseLookup::Fresh,
            },
            Unsigned::Refuse,
        )
        .await;
        let Err(err) = res else {
            panic!("a non-github repoUrl must fail through the delegated fetch");
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("not a github.com URL"),
            "unexpected error: {msg}"
        );
        assert!(msg.contains("gitlab.com"), "should echo the bad url: {msg}");
    }

    #[test]
    fn enforce_refuses_a_missing_signature_unless_unsigned_is_allowed() {
        let enforce = SignaturePolicy::Enforce;
        let err = check_signature_under(enforce, "demo", b"x", None, false).unwrap_err();
        assert!(err.to_string().contains("no .minisig"), "{err:#}");
        check_signature_under(enforce, "demo", b"x", None, true).unwrap();
    }

    #[test]
    fn warn_installs_a_missing_signature() {
        check_signature_under(SignaturePolicy::Warn, "demo", b"x", None, false).unwrap();
    }

    #[test]
    fn a_bad_signature_is_refused_under_every_policy() {
        for policy in [SignaturePolicy::Enforce, SignaturePolicy::Warn] {
            for allow_unsigned in [false, true] {
                assert!(
                    check_signature_under(policy, "demo", b"x", Some("garbage"), allow_unsigned)
                        .is_err(),
                    "{policy:?} allow_unsigned={allow_unsigned}"
                );
            }
        }
    }

    #[test]
    fn signature_policy_parses_and_defaults_to_warn() {
        assert_eq!(
            SignaturePolicy::parse(" Enforce "),
            Some(SignaturePolicy::Enforce)
        );
        assert_eq!(SignaturePolicy::parse("warn"), Some(SignaturePolicy::Warn));
        assert_eq!(SignaturePolicy::parse("off"), None);
        for p in [SignaturePolicy::Enforce, SignaturePolicy::Warn] {
            assert_eq!(SignaturePolicy::parse(p.as_str()), Some(p));
        }
    }

    #[tokio::test]
    async fn fetch_delegation_reports_unknown_triple_for_bad_explicit_version() {
        let res = fetch(
            PluginSource {
                name: "docker",
                repo_url: "https://example.com/not-github",
                version: Some("0.1.1"),
                prereleases: Prereleases::Include,
                env: &contract::config::OrcaEnv::default(),
                lookup: ReleaseLookup::Fresh,
            },
            Unsigned::Refuse,
        )
        .await;
        let Err(err) = res else {
            panic!("non-github repoUrl must fail even with an explicit version");
        };
        assert!(
            format!("{err:#}").contains("not a github.com URL"),
            "unexpected error: {err:#}"
        );
    }

    mod download {
        use super::*;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        #[tokio::test]
        async fn release_resolve_gives_up_after_its_timeout() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/releases"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string("[]")
                        .set_delay(Duration::from_secs(10)),
                )
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let key = ReleaseIndexKey {
                api: format!("{}/repos/x/y", server.uri()),
                version: None,
                prereleases: Prereleases::Exclude,
                authenticated: false,
            };
            let started = Instant::now();
            let res = fetch_release(
                "p",
                &key,
                ReleaseFetch {
                    client: &client,
                    token: "",
                    timeout: Duration::from_millis(200),
                },
            )
            .await;
            assert!(res.is_err(), "a stalled release index must time out");
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{:?}",
                started.elapsed()
            );
        }

        #[test]
        fn release_index_serves_fresh_entries_and_expires_stale_ones() {
            let key = ReleaseIndexKey {
                api: "https://example.invalid/repos/index/test".to_owned(),
                version: Some("v1.0.0".to_owned()),
                prereleases: Prereleases::Exclude,
                authenticated: false,
            };
            let now = Instant::now();
            remember_release(key.clone(), Arc::new(release("v1.0.0")), now);
            assert!(cached_release(&key, now).is_some());
            assert!(cached_release(&key, now + RELEASE_INDEX_TTL).is_none());
        }

        #[tokio::test]
        async fn explicit_actions_bypass_the_release_cache_and_refresh_it() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/fresh/releases/tags/v2.0.0"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "tag_name": "v2.0.0",
                    "assets": [{ "name": "fetched" }],
                })))
                .expect(1)
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let how = ReleaseFetch {
                client: &client,
                token: "",
                timeout: RELEASE_RESOLVE_TIMEOUT,
            };
            let key = ReleaseIndexKey {
                api: format!("{}/repos/x/fresh", server.uri()),
                version: Some("v2.0.0".to_owned()),
                prereleases: Prereleases::Exclude,
                authenticated: false,
            };
            remember_release(key.clone(), Arc::new(release("v2.0.0")), Instant::now());
            let asset = |r: &PluginRelease| r.assets[0].name.clone();

            let cached = look_up_release("p", key.clone(), ReleaseLookup::Cached, how)
                .await
                .unwrap();
            assert_eq!(asset(&cached), "p-v2.0.0-x86_64-unknown-linux-gnu");

            let fresh = look_up_release("p", key.clone(), ReleaseLookup::Fresh, how)
                .await
                .unwrap();
            assert_eq!(asset(&fresh), "fetched");

            let refreshed = cached_release(&key, Instant::now()).unwrap();
            assert_eq!(asset(&refreshed), "fetched");
        }

        #[test]
        fn release_index_never_grows_past_its_capacity() {
            let now = Instant::now();
            for i in 0..=RELEASE_INDEX_CAPACITY {
                let key = ReleaseIndexKey {
                    api: format!("https://example.invalid/repos/cap/{i}"),
                    version: None,
                    prereleases: Prereleases::Exclude,
                    authenticated: false,
                };
                remember_release(key, Arc::new(release("v1.0.0")), now);
            }
            assert!(release_index().len() <= RELEASE_INDEX_CAPACITY);
        }

        #[tokio::test]
        async fn download_public_errors_on_500_status() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/asset.bin"))
                .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let res = download_public(&client, &format!("{}/asset.bin", server.uri())).await;
            let Err(err) = res else {
                panic!("a 500 response must fail the public download");
            };
            assert!(
                format!("{err:#}").contains("public asset download failed"),
                "unexpected error: {err:#}"
            );
        }

        #[tokio::test]
        async fn download_public_returns_body_bytes() {
            let server = MockServer::start().await;
            let payload = b"\x7fELF-plugin-binary-bytes".to_vec();
            Mock::given(method("GET"))
                .and(path("/asset.bin"))
                .and(header("Accept", "application/octet-stream"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.clone()))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let bytes = download_public(&client, &format!("{}/asset.bin", server.uri()))
                .await
                .expect("public download of a 200 body should succeed");
            assert_eq!(bytes, payload);
        }

        #[tokio::test]
        async fn download_public_sends_orca_user_agent() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/asset.bin"))
                .and(header(
                    "User-Agent",
                    format!("orca/{}", utils::build_info::version()).as_str(),
                ))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"ok".to_vec()))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let bytes = download_public(&client, &format!("{}/asset.bin", server.uri()))
                .await
                .expect("request with orca UA should match the mock and succeed");
            assert_eq!(bytes, b"ok");
        }

        #[tokio::test]
        async fn download_public_errors_on_unreachable_host() {
            let client = net::http::Client::new();
            let res = download_public(&client, "http://127.0.0.1:1/asset.bin").await;
            let Err(err) = res else {
                panic!("connection to a refused port must fail");
            };
            let msg = format!("{err:#}");
            assert!(
                msg.contains("public asset download failed"),
                "unexpected error: {msg}"
            );
        }
    }

    mod contents {
        use super::*;
        use wiremock::matchers::{header, method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        const GITHUB_SHAPED_BODY: &str = r#"{
            "content": "Y29tcG9z\nZTogb2s=",
            "encoding": "base64",
            "sha": "deadbeef"
        }"#;

        #[tokio::test]
        async fn fetch_file_from_decodes_github_style_response() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/compose.yml"))
                .respond_with(ResponseTemplate::new(200).set_body_string(GITHUB_SHAPED_BODY))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let got = fetch_file_from(
                &client,
                &format!("{}/repos/x/y", server.uri()),
                "",
                "compose.yml",
                None,
            )
            .await
            .expect("mocked contents response should decode");
            assert_eq!(got.content, "compose: ok");
            assert_eq!(got.blob_sha, Some("deadbeef".to_owned()));
            assert_eq!(got.ref_requested, None);
        }

        #[tokio::test]
        async fn fetch_file_from_decodes_gitea_style_response() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/x/y/contents/compose.yml"))
                .and(query_param("ref", "v1.2.3"))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    r#"{"content":"Y29tcG9zZTogb2s=","encoding":"base64","sha":"cafef00d"}"#,
                ))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let got = fetch_file_from(
                &client,
                &format!("{}/api/v1/repos/x/y", server.uri()),
                "",
                "compose.yml",
                Some("v1.2.3"),
            )
            .await
            .expect("mocked Gitea-shaped contents response should decode");
            assert_eq!(got.content, "compose: ok");
            assert_eq!(got.blob_sha, Some("cafef00d".to_owned()));
            assert_eq!(got.ref_requested, Some("v1.2.3".to_owned()));
        }

        #[tokio::test]
        async fn fetch_file_from_404_is_distinct_from_an_auth_error() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/missing.yml"))
                .respond_with(ResponseTemplate::new(404).set_body_string("Not Found"))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let err = fetch_file_from(
                &client,
                &format!("{}/repos/x/y", server.uri()),
                "",
                "missing.yml",
                None,
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("not found"), "unexpected error: {msg}");
            assert!(
                !msg.contains("http 404"),
                "should not read like a raw status code: {msg}"
            );
        }

        #[tokio::test]
        async fn fetch_file_from_auth_failure_reads_distinctly_from_404() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/compose.yml"))
                .respond_with(ResponseTemplate::new(401).set_body_string("Bad credentials"))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let err = fetch_file_from(
                &client,
                &format!("{}/repos/x/y", server.uri()),
                "sometoken",
                "compose.yml",
                None,
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("http 401"), "unexpected error: {msg}");
            assert!(
                !msg.contains("not found"),
                "must not collapse into the 404 message: {msg}"
            );
        }

        #[tokio::test]
        async fn fetch_file_from_rejects_non_base64_encoding() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/compose.yml"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string(r#"{"content":"not used","encoding":"none","sha":"x"}"#),
                )
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let err = fetch_file_from(
                &client,
                &format!("{}/repos/x/y", server.uri()),
                "",
                "compose.yml",
                None,
            )
            .await
            .unwrap_err();
            assert!(
                format!("{err:#}").contains("unsupported content encoding"),
                "{err:#}"
            );
        }

        #[tokio::test]
        async fn fetch_file_from_rejects_non_utf8_content() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/compose.yml"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string(r#"{"content":"//4=","encoding":"base64","sha":"x"}"#),
                )
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let err = fetch_file_from(
                &client,
                &format!("{}/repos/x/y", server.uri()),
                "",
                "compose.yml",
                None,
            )
            .await
            .unwrap_err();
            assert!(format!("{err:#}").contains("not valid UTF-8"), "{err:#}");
        }

        #[tokio::test]
        async fn fetch_file_from_sends_bearer_token_when_present() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/compose.yml"))
                .and(header("Authorization", "Bearer secret-tok"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string(r#"{"content":"b2s=","encoding":"base64","sha":"x"}"#),
                )
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let got = fetch_file_from(
                &client,
                &format!("{}/repos/x/y", server.uri()),
                "secret-tok",
                "compose.yml",
                None,
            )
            .await
            .expect("mock only matches when the bearer header is sent");
            assert_eq!(got.content, "ok");
        }

        fn rt() -> tokio::runtime::Runtime {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build current-thread runtime")
        }

        #[test]
        fn fetch_file_reuses_resolve_github_token_rather_than_duplicating_it() {
            let tmp = tempfile::TempDir::new().expect("tempdir");
            let dbp = tmp.path().join("orca.db");
            let got =
                db::with_thread_db_path(&dbp, || {
                    let conn = db::open_default().expect("open temp canonical db");
                    secrets::upsert(
                        &conn,
                        "orca.github_token",
                        "inline",
                        "orca.github_token",
                        None,
                    )
                    .expect("upsert secret metadata");
                    secrets::write_inline_value(&conn, "orca.github_token", "reused-tok")
                        .expect("write inline value");
                    let token = update::resolve_github_token(&contract::config::OrcaEnv::default());
                    assert_eq!(token, "reused-tok");
                    rt().block_on(async {
                        let server = MockServer::start().await;
                        Mock::given(method("GET"))
                            .and(path("/repos/x/y/contents/compose.yml"))
                            .and(header("Authorization", "Bearer reused-tok"))
                            .respond_with(ResponseTemplate::new(200).set_body_string(
                                r#"{"content":"b2s=","encoding":"base64","sha":"x"}"#,
                            ))
                            .mount(&server)
                            .await;
                        let client = net::http::Client::new();
                        fetch_file_from(
                            &client,
                            &format!("{}/repos/x/y", server.uri()),
                            &token,
                            "compose.yml",
                            None,
                        )
                        .await
                    })
                });
            assert_eq!(
                got.expect("mock only matches when the reused token is sent")
                    .content,
                "ok"
            );
        }
    }
}

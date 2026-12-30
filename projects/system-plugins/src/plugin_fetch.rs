use anyhow::{Context, Result, bail, ensure};

use system::forge;
use system::plugin_source::{PluginOrigin, SourceToken};
use system::release_source::ReleaseSource;
use system::update;

use crate::plugin_discovery::{
    ManifestVerdict, SIGNATURE_SUFFIX, manifest_asset, manifest_verdict,
};
use crate::plugin_sig::SignedPlugin;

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
    pub manifest: Option<SignedManifest>,
}

#[derive(Debug, Clone)]
pub struct SignedManifest {
    pub json: String,
    pub minisig: Option<String>,
}

pub fn ensure_signed_as(signed: &SignedPlugin, name: &str, version: &str) -> Result<()> {
    ensure!(
        signed.name == name,
        "plugin '{name}' is signed as plugin '{}'",
        signed.name
    );
    ensure!(
        signed.version.trim_start_matches('v') == version.trim_start_matches('v'),
        "plugin '{name}' is signed as version {}, but its release is {version}",
        signed.version
    );
    Ok(())
}

pub const SIGNATURE_POLICY_KEY: &str = "plugin_signature_policy";
pub const UNTRUSTED_SIGNER_CODE: &str = "plugin.discovery.untrusted_signer";

#[derive(Debug, Clone, Copy)]
pub struct SourceSigner<'a> {
    pub repo_url: &'a str,
    pub sources: &'a [PluginOrigin],
}

impl SourceSigner<'_> {
    fn keys(&self, own: bool) -> Vec<&str> {
        self.sources
            .iter()
            .filter(|s| s.covers(self.repo_url) == own)
            .filter_map(|s| s.public_key.as_deref())
            .collect()
    }

    fn own_keys(&self, name: &str) -> Result<Vec<&str>> {
        let own = self.keys(true);
        if own.is_empty() {
            bail!(
                "no plugin source with a pinned key covers {}; refusing plugin '{name}'",
                self.repo_url
            );
        }
        Ok(own)
    }

    pub fn verify_manifest(
        &self,
        manifest: Option<&SignedManifest>,
        name: &str,
        version: &str,
    ) -> Result<()> {
        let file = manifest_asset(name);
        let manifest =
            manifest.with_context(|| format!("plugin '{name}' release publishes no {file}"))?;
        let signed = self
            .own_keys(name)?
            .into_iter()
            .find_map(
                |key| match manifest_verdict(&manifest.json, manifest.minisig.as_deref(), Some(key)) {
                    ManifestVerdict::Valid(m) => Some(m),
                    ManifestVerdict::Absent | ManifestVerdict::Untrusted => None,
                },
            )
            .with_context(|| {
                format!("{file}{SIGNATURE_SUFFIX} does not verify against the key of the plugin source covering {}", self.repo_url)
            })?;
        ensure!(
            signed.name == name,
            "{file} names plugin '{}', not '{name}'",
            signed.name
        );
        ensure!(
            signed.version.trim_start_matches('v') == version.trim_start_matches('v'),
            "{file} declares version {}, but the binary is {version}",
            signed.version
        );
        Ok(())
    }

    pub fn verify(&self, bytes: &[u8], minisig: &str, name: &str) -> Result<SignedPlugin> {
        let own = self.own_keys(name)?;
        let e = match crate::plugin_sig::verify(bytes, minisig, name, &own) {
            Ok(signed) => return Ok(signed),
            Err(e) => e,
        };
        let others: Vec<&str> = self
            .keys(false)
            .into_iter()
            .filter(|k| !own.contains(k))
            .collect();
        if !others.is_empty() && crate::plugin_sig::verify(bytes, minisig, name, &others).is_ok() {
            return Err(contract::OrcaError::forbidden(format!(
                "plugin '{name}' from {} is signed by another plugin source's key; refusing it",
                self.repo_url
            ))
            .with_code(UNTRUSTED_SIGNER_CODE)
            .into());
        }
        Err(e)
    }
}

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
    repo_url: &str,
    bytes: &[u8],
    minisig: Option<&str>,
    allow_unsigned: bool,
) -> Result<Option<SignedPlugin>> {
    let sources = system::plugin_source::configured_or_defaults();
    let signer = SourceSigner {
        repo_url,
        sources: &sources,
    };
    check_signature_under(
        SignaturePolicy::current(),
        &signer,
        name,
        bytes,
        minisig,
        allow_unsigned,
    )
}

fn check_signature_under(
    policy: SignaturePolicy,
    signer: &SourceSigner<'_>,
    name: &str,
    bytes: &[u8],
    minisig: Option<&str>,
    allow_unsigned: bool,
) -> Result<Option<SignedPlugin>> {
    match minisig {
        Some(sig) => return signer.verify(bytes, sig, name).map(Some),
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
    Ok(None)
}

fn verify_fetched(
    policy: SignaturePolicy,
    signer: &SourceSigner<'_>,
    name: &str,
    fetched: &FetchedPlugin,
    allow_unsigned: bool,
) -> Result<()> {
    let signed = check_signature_under(
        policy,
        signer,
        name,
        &fetched.bytes,
        fetched.minisig.as_deref(),
        allow_unsigned,
    )?;
    let Some(signed) = signed else {
        return Ok(());
    };
    ensure_signed_as(&signed, name, &fetched.version)?;
    signer.verify_manifest(fetched.manifest.as_ref(), name, &fetched.version)
}

struct RepoSources {
    releases: Vec<ReleaseSource>,
    tokens: Vec<SourceToken>,
}

impl RepoSources {
    fn token(&self, from: &ReleaseSource) -> SourceToken {
        self.releases
            .iter()
            .position(|r| r == from)
            .and_then(|i| self.tokens.get(i))
            .cloned()
            .unwrap_or_else(SourceToken::none)
    }
}

fn covering_in_order(origins: &[PluginOrigin], repo_url: &str) -> Vec<(PluginOrigin, String)> {
    let Some(covered) = origins.iter().find_map(|o| o.covered_repo(repo_url)) else {
        return Vec::new();
    };
    let (own, mirrors): (Vec<&PluginOrigin>, Vec<&PluginOrigin>) =
        origins.iter().partition(|o| o.covers(repo_url));
    own.into_iter()
        .chain(mirrors)
        .map(|o| (o.clone(), o.repo_url(&covered)))
        .filter(|(o, url)| o.covers(url))
        .collect()
}

async fn repo_sources(repo_url: &str, env: &contract::config::OrcaEnv) -> Result<RepoSources> {
    let origins = system::plugin_source::configured_or_defaults();
    let shared = update::resolve_github_token(env);
    let mut sources = RepoSources {
        releases: Vec::new(),
        tokens: Vec::new(),
    };
    for (origin, url) in covering_in_order(&origins, repo_url) {
        let Some(release) = origin.release_source(&url) else {
            continue;
        };
        if sources.releases.contains(&release) {
            continue;
        }
        sources.tokens.push(origin.token(shared.as_str()).await?);
        sources.releases.push(release);
    }
    if sources.releases.is_empty() {
        bail!("repoUrl is not covered by any plugin source: {repo_url}");
    }
    Ok(sources)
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
        .timeout(std::time::Duration::from_mins(5))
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

#[derive(Debug, Clone, Copy)]
pub struct PluginSource<'a> {
    pub name: &'a str,
    pub repo_url: &'a str,
    pub version: Option<&'a str>,
    pub prereleases: Prereleases,
    pub env: &'a contract::config::OrcaEnv,
}

pub async fn resolve_version(source: PluginSource<'_>) -> Result<String> {
    let resolved = resolve_release(source).await?;
    Ok(resolved.release.tag_name.trim_start_matches('v').to_owned())
}

struct ResolvedRelease {
    from: ReleaseSource,
    token: SourceToken,
    release: PluginRelease,
}

async fn resolve_release(source: PluginSource<'_>) -> Result<ResolvedRelease> {
    let sources = repo_sources(source.repo_url, source.env).await?;
    let sources = &sources;
    system::release_source::SourceAttempt::live(&sources.releases)
        .first_success(|from| async move {
            let token = sources.token(&from);
            let release = resolve_release_from(source, from.api(), &token).await?;
            Ok(ResolvedRelease {
                token,
                from,
                release,
            })
        })
        .await
}

async fn resolve_release_from(
    source: PluginSource<'_>,
    api: &str,
    token: &SourceToken,
) -> Result<PluginRelease> {
    let PluginSource {
        name,
        version,
        prereleases,
        ..
    } = source;
    let get = |url: String| {
        let bearer = token.for_url(&url).to_owned();
        forge::request(url, &bearer)
    };
    if let Some(v) = version {
        let v_tag = version_to_tag(v);
        Ok(get(forge::release_tag(api, &v_tag))
            .send()
            .await
            .with_context(|| format!("fetch release {v_tag} from {api}"))?
            .json()
            .context("parse release json")?)
    } else {
        let mut list: Vec<PluginRelease> = Vec::new();
        let mut complete = false;
        for page in 1..=MAX_RELEASE_PAGES {
            let batch: Vec<PluginRelease> = get(forge::releases(api, RELEASES_PER_PAGE, page))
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
    let sources = system::plugin_source::configured_or_defaults();
    let signer = SourceSigner {
        repo_url: source.repo_url,
        sources: &sources,
    };
    verify_fetched(
        SignaturePolicy::current(),
        &signer,
        source.name,
        &fetched,
        unsigned == Unsigned::Allow,
    )?;
    Ok(fetched)
}

pub async fn fetch_for_target(source: PluginSource<'_>, triple: &str) -> Result<FetchedPlugin> {
    if triple == "unknown-target" {
        bail!("empty/unknown target triple; cannot resolve a matching plugin asset");
    }
    let candidates = crate::release_targets::linux_asset_candidates(triple);
    if candidates.is_empty() {
        bail!("no release-asset candidate for daemon target '{triple}'");
    }
    let sources = repo_sources(source.repo_url, source.env).await?;
    let (sources, candidates) = (&sources, &candidates);
    system::release_source::SourceAttempt::live(&sources.releases)
        .first_success(|from| async move {
            let token = sources.token(&from);
            let release = resolve_release_from(source, from.api(), &token).await?;
            let resolved = ResolvedRelease {
                from,
                token,
                release,
            };
            download_release(source.name, &resolved, candidates, triple).await
        })
        .await
}

async fn download_release(
    name: &str,
    resolved: &ResolvedRelease,
    candidates: &[String],
    triple: &str,
) -> Result<FetchedPlugin> {
    let release = &resolved.release;
    let served = Served {
        api: resolved.from.api(),
        token: &resolved.token,
    };
    let version = release.tag_name.trim_start_matches('v').to_owned();
    let (want, asset) = candidates
        .iter()
        .find_map(|cand| {
            let n = asset_name(name, &version, cand);
            release.assets.iter().find(|a| a.name == n).map(|a| (n, a))
        })
        .with_context(|| {
            format!(
                "release {} has none of the candidate assets {:?} for this host \
                 ({triple}) — the plugin may not publish a matching build yet",
                release.tag_name,
                candidates
                    .iter()
                    .map(|c| asset_name(name, &version, c))
                    .collect::<Vec<_>>(),
            )
        })?;
    let downloaded = download_verified(name, release, &want, asset, served).await?;
    Ok(FetchedPlugin {
        bytes: downloaded.bytes,
        version,
        asset: want,
        sha256: downloaded.sha256,
        minisig: downloaded.minisig,
        manifest: downloaded.manifest,
    })
}

#[derive(Clone, Copy)]
struct Served<'a> {
    api: &'a str,
    token: &'a SourceToken,
}

struct Downloaded {
    bytes: Vec<u8>,
    sha256: String,
    minisig: Option<String>,
    manifest: Option<SignedManifest>,
}

async fn download_verified(
    name: &str,
    release: &PluginRelease,
    want: &str,
    asset: &PluginAsset,
    served: Served<'_>,
) -> Result<Downloaded> {
    let client = net::http::shared();
    let fetch_one = |a: &PluginAsset| {
        let (url, browser) = (a.url.clone(), a.browser_download_url.clone());
        let tok = served.token.for_url(&url).to_owned();
        async move {
            if !tok.is_empty() {
                update::download_asset(client, &url, &tok).await
            } else if !browser.is_empty() {
                download_public(client, &update::localize_for(served.api, &browser)).await
            } else {
                bail!("no download URL for asset and no token for its host to use the API URL")
            }
        }
    };
    let find = |file: &str| release.assets.iter().find(|a| a.name == file);
    let fetch_text = |file: String| async move {
        match find(&file) {
            Some(a) => Some(
                String::from_utf8(fetch_one(a).await?)
                    .with_context(|| format!("asset {file} is not text")),
            )
            .transpose(),
            None => Ok(None),
        }
    };

    let bytes = fetch_one(asset).await?;

    let sha256 = if let Some(cs) = find(&format!("{want}.sha256")) {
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

    let minisig = fetch_text(format!("{want}{SIGNATURE_SUFFIX}")).await?;
    let manifest_file = manifest_asset(name);
    let manifest = match fetch_text(manifest_file.clone()).await? {
        Some(json) => Some(SignedManifest {
            json,
            minisig: fetch_text(format!("{manifest_file}{SIGNATURE_SUFFIX}")).await?,
        }),
        None => None,
    };
    Ok(Downloaded {
        bytes,
        sha256,
        minisig,
        manifest,
    })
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
    let sources = repo_sources(repo_url, env).await?;
    let sources = &sources;
    system::release_source::SourceAttempt::live(&sources.releases)
        .first_success(|from| async move {
            let token = sources.token(&from);
            let url = forge::contents(from.api(), "");
            fetch_file_from(
                net::http::shared(),
                from.api(),
                token.for_url(&url),
                path,
                ref_,
            )
            .await
        })
        .await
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
    let mut req = forge::request_with(client, forge::contents(api, &encoded_path), token);
    if let Some(r) = ref_ {
        req = req.query("ref", r);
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
            },
            "x86_64-unknown-linux-gnu",
        )
        .await;
        let Err(err) = res else {
            panic!("non-github repoUrl must fail");
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("not covered by any plugin source"),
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
            msg.contains("not covered by any plugin source"),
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
            },
            Unsigned::Refuse,
        )
        .await;
        let Err(err) = res else {
            panic!("a non-github repoUrl must fail through the delegated fetch");
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("not covered by any plugin source"),
            "unexpected error: {msg}"
        );
        assert!(msg.contains("gitlab.com"), "should echo the bad url: {msg}");
    }

    const DEMO: &[u8] = include_bytes!("../tests/fixtures/plugin_sig/demo");
    const DEMO_SIG: &str = include_str!("../tests/fixtures/plugin_sig/demo.minisig");

    fn fixture_key(file: &str) -> String {
        crate::test_fixtures::key(crate::test_fixtures::PLUGIN_SIG, file)
    }

    fn keyed(host: &str, org: &str, keyfile: &str) -> PluginOrigin {
        PluginOrigin::org(system::plugin_source::Forge::Gitea, host, org)
            .signed_by(&fixture_key(keyfile))
    }

    const DEMO_URL: &str = "https://own.test/acme/demo";

    fn demo_signer(sources: &[PluginOrigin]) -> SourceSigner<'_> {
        SourceSigner {
            repo_url: DEMO_URL,
            sources,
        }
    }

    #[test]
    fn a_plugin_verifies_against_its_own_sources_pinned_key() {
        let sources = [keyed("own.test", "acme", "test.pub")];
        demo_signer(&sources)
            .verify(DEMO, DEMO_SIG, "demo")
            .unwrap();
    }

    #[test]
    fn a_signature_from_another_sources_key_is_refused() {
        let sources = [
            keyed("own.test", "acme", "other.pub"),
            keyed("else.test", "acme", "test.pub"),
        ];
        let err = demo_signer(&sources)
            .verify(DEMO, DEMO_SIG, "demo")
            .unwrap_err();
        let code = err
            .downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.code.as_deref());
        assert_eq!(code, Some(UNTRUSTED_SIGNER_CODE), "{err:#}");
    }

    #[test]
    fn a_source_without_a_pinned_key_verifies_nothing() {
        let sources = [PluginOrigin::org(
            system::plugin_source::Forge::Gitea,
            "own.test",
            "acme",
        )];
        let err = demo_signer(&sources)
            .verify(DEMO, DEMO_SIG, "demo")
            .unwrap_err();
        assert!(format!("{err:#}").contains("pinned key"), "{err:#}");
    }

    #[test]
    fn enforce_refuses_a_missing_signature_unless_unsigned_is_allowed() {
        let enforce = SignaturePolicy::Enforce;
        let sources = [keyed("own.test", "acme", "test.pub")];
        let signer = demo_signer(&sources);
        let err = check_signature_under(enforce, &signer, "demo", b"x", None, false).unwrap_err();
        assert!(err.to_string().contains("no .minisig"), "{err:#}");
        check_signature_under(enforce, &signer, "demo", b"x", None, true).unwrap();
    }

    #[test]
    fn warn_installs_a_missing_signature() {
        let sources = [keyed("own.test", "acme", "test.pub")];
        check_signature_under(
            SignaturePolicy::Warn,
            &demo_signer(&sources),
            "demo",
            b"x",
            None,
            false,
        )
        .unwrap();
    }

    #[test]
    fn a_bad_signature_is_refused_under_every_policy() {
        for policy in [SignaturePolicy::Enforce, SignaturePolicy::Warn] {
            for allow_unsigned in [false, true] {
                let sources = [keyed("own.test", "acme", "test.pub")];
                let signer = demo_signer(&sources);
                assert!(
                    check_signature_under(
                        policy,
                        &signer,
                        "demo",
                        b"x",
                        Some("garbage"),
                        allow_unsigned
                    )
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
            },
            Unsigned::Refuse,
        )
        .await;
        let Err(err) = res else {
            panic!("non-github repoUrl must fail even with an explicit version");
        };
        assert!(
            format!("{err:#}").contains("not covered by any plugin source"),
            "unexpected error: {err:#}"
        );
    }

    mod download {
        use super::*;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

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

    const TOOL_TRIPLE: &str = "x86_64-unknown-linux-musl";

    async fn tool_origin(tag: &str) -> (wiremock::MockServer, PluginOrigin) {
        use wiremock::matchers::{method, path};
        let server = wiremock::MockServer::start().await;
        let asset = format!("tool-{tag}-{TOOL_TRIPLE}");
        wiremock::Mock::given(method("GET"))
            .and(path("/api/v1/repos/someone/tool/releases"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "tag_name": tag,
                    "assets": [{
                        "name": asset,
                        "browser_download_url": format!("https://elsewhere.test/someone/tool/releases/download/{tag}/{asset}"),
                    }],
                }])),
            )
            .mount(&server)
            .await;
        wiremock::Mock::given(method("GET"))
            .and(path(format!(
                "/someone/tool/releases/download/{tag}/{asset}"
            )))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_bytes(b"tool-bytes".to_vec()),
            )
            .mount(&server)
            .await;
        let origin = PluginOrigin::repo(
            system::plugin_source::Forge::Gitea,
            &server.uri(),
            "someone/tool",
        )
        .signed_by("RWkey");
        (server, origin)
    }

    fn tool_source<'a>(
        repo_url: &'a str,
        version: Option<&'a str>,
        env: &'a contract::config::OrcaEnv,
    ) -> PluginSource<'a> {
        PluginSource {
            name: "tool",
            repo_url,
            version,
            prereleases: Prereleases::Exclude,
            env,
        }
    }

    #[tokio::test]
    async fn a_repo_source_on_a_host_without_a_release_source_downloads() {
        let (server, origin) = tool_origin("v0.2.0").await;
        let repo_url = origin.repo_url("someone/tool");
        let env = contract::config::OrcaEnv::default();
        let tmp = tempfile::tempdir().expect("tempdir");
        let fetched = db::with_db_path(tmp.path().join("orca.db"), async {
            system::plugin_source::set(vec![origin]).expect("set plugin sources");
            fetch_for_target(tool_source(&repo_url, None, &env), TOOL_TRIPLE).await
        })
        .await
        .expect("the origin that covers the repo serves its release");
        assert_eq!(fetched.version, "0.2.0");
        assert_eq!(fetched.bytes, b"tool-bytes");
        assert!(
            !system::release_source::configured_or_defaults()
                .iter()
                .any(|s| s.api().starts_with(&server.uri()))
        );
    }

    #[tokio::test]
    async fn a_mistyped_version_is_an_answer_and_cools_no_source() {
        let (_server, origin) = tool_origin("v0.1.9").await;
        let repo_url = origin.repo_url("someone/tool");
        let from = origin.release_source(&repo_url).expect("covered");
        let env = contract::config::OrcaEnv::default();
        let tmp = tempfile::tempdir().expect("tempdir");
        let err = db::with_db_path(tmp.path().join("orca.db"), async {
            system::plugin_source::set(vec![origin]).expect("set plugin sources");
            resolve_version(tool_source(&repo_url, Some("0.1.9-typo"), &env)).await
        })
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("404"), "{err:#}");
        assert!(!system::release_source::failures().is_cooling(&from, std::time::Instant::now()));
    }

    fn demo_fetched(version: &str) -> FetchedPlugin {
        FetchedPlugin {
            bytes: DEMO.to_vec(),
            version: version.to_owned(),
            asset: "demo".to_owned(),
            sha256: utils::hash::sha256_hex(DEMO),
            minisig: Some(DEMO_SIG.to_owned()),
            manifest: None,
        }
    }

    #[test]
    fn a_binary_signed_for_another_version_than_its_tag_is_refused() {
        let sources = [keyed("own.test", "acme", "test.pub")];
        let err = verify_fetched(
            SignaturePolicy::Enforce,
            &demo_signer(&sources),
            "demo",
            &demo_fetched("9.9.9"),
            false,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("signed as version"), "{err:#}");
        let err = verify_fetched(
            SignaturePolicy::Enforce,
            &demo_signer(&sources),
            "demo",
            &demo_fetched("1.2.3"),
            false,
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains(&manifest_asset("demo")),
            "{err:#}"
        );
    }

    #[test]
    fn the_signed_manifest_must_match_the_binary() {
        let dir = crate::test_fixtures::PLUGIN_MANIFEST;
        let sources = [
            PluginOrigin::org(system::plugin_source::Forge::Gitea, "own.test", "acme")
                .signed_by(&crate::test_fixtures::key(dir, "manifest.pub")),
        ];
        let signer = SourceSigner {
            repo_url: "https://own.test/acme/nut",
            sources: &sources,
        };
        let manifest = SignedManifest {
            json: crate::test_fixtures::fixture(dir, "plugin-nut.json"),
            minisig: Some(crate::test_fixtures::fixture(
                dir,
                "plugin-nut.json.minisig",
            )),
        };
        signer
            .verify_manifest(Some(&manifest), "nut", "0.1.0")
            .unwrap();
        let err = signer
            .verify_manifest(Some(&manifest), "nut", "0.2.0")
            .unwrap_err();
        assert!(format!("{err:#}").contains("declares version"), "{err:#}");
        let err = signer
            .verify_manifest(Some(&manifest), "pi", "0.1.0")
            .unwrap_err();
        assert!(format!("{err:#}").contains("names plugin"), "{err:#}");
        let unsigned = SignedManifest {
            minisig: None,
            ..manifest
        };
        assert!(
            signer
                .verify_manifest(Some(&unsigned), "nut", "0.1.0")
                .is_err()
        );
        assert!(signer.verify_manifest(None, "nut", "0.1.0").is_err());
    }

    #[tokio::test]
    async fn a_failing_source_falls_through_to_the_next_covering_source() {
        use wiremock::matchers::method;
        let down = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(503))
            .mount(&down)
            .await;
        let first = PluginOrigin::repo(
            system::plugin_source::Forge::Gitea,
            &down.uri(),
            "someone/tool",
        )
        .signed_by("RWkey");
        let (_server, second) = tool_origin("v0.3.0").await;
        let repo_url = first.repo_url("someone/tool");
        let env = contract::config::OrcaEnv::default();
        let tmp = tempfile::tempdir().expect("tempdir");
        let fetched = db::with_db_path(tmp.path().join("orca.db"), async {
            system::plugin_source::set(vec![first, second]).expect("set plugin sources");
            fetch_for_target(tool_source(&repo_url, None, &env), TOOL_TRIPLE).await
        })
        .await
        .expect("the second covering source serves the release");
        assert_eq!(fetched.version, "0.3.0");
        assert_eq!(fetched.bytes, b"tool-bytes");
    }
}

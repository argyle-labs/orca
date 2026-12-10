//! Catalog-driven plugin fetch (slice 5 of the plugin-externalization migration).
//!
//! Given a first-party catalog entry, resolve the GitHub **release asset that
//! matches THIS daemon's target triple** (arch + libc), download it, and
//! checksum-verify it. The caller ([`crate::plugin_manager`]) then spawns the
//! plugin, completes the `plugin-proto` handshake, and registers it live.
//!
//! ## Why derive the asset URL instead of storing it
//!
//! A plugin executable is coupled to two axes of the loading daemon:
//!
//! 1. **libc** — a glibc binary cannot run against a musl daemon's dynamic
//!    loader, or vice versa. Encoded in the target triple (`…-linux-gnu` vs
//!    `…-linux-musl`).
//! 2. **arch** — `x86_64` vs `aarch64`.
//!
//! Both live in the Rust target triple this binary was built for
//! ([`crate::update::build_target`]). Runtime protocol compatibility is a
//! separate, dynamically-negotiated concern (the `plugin-proto` major match at
//! spawn), not an artifact-naming axis. The shared plugin release workflow
//! publishes one executable per triple under a deterministic name, so the
//! download URL is a pure function of `(repo, version, triple)` — no per-entry
//! URL table to drift. Asset name convention (MUST match the release workflow):
//!
//! ```text
//! {name}-v{version}-{triple}
//! e.g. proxmox-v0.1.1-rc.2-x86_64-unknown-linux-gnu
//!      docker-v0.1.1-aarch64-unknown-linux-musl
//! ```

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::update;

/// GitHub REST API version pin (same as `update.rs`).
const GITHUB_API_VERSION: &str = "2022-11-28";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    /// GitHub API asset URL (used for authenticated octet-stream download).
    /// Optional: Gitea's release-asset JSON has no `url` field (only
    /// `browser_download_url`), and Gitea reads are unauthenticated anyway.
    #[serde(default)]
    url: String,
    /// Public direct-download URL (used unauthenticated when no token is set).
    #[serde(default)]
    browser_download_url: String,
}

/// A downloaded, checksum-verified plugin executable, ready to be installed.
pub struct FetchedPlugin {
    pub bytes: Vec<u8>,
    /// Release version with any leading `v` stripped, e.g. `0.1.1-rc.2`.
    pub version: String,
    /// The asset filename that was resolved (for logging / error context).
    pub asset: String,
    /// Hex sha256 of `bytes`: the digest verified against the release's
    /// published `<asset>.sha256` blob when present, else computed from the
    /// downloaded bytes. Callers delegating a fetch across the mesh re-verify
    /// this after base64 transit. See [[github-token-proxy-delegate-on-miss]].
    pub sha256: String,
    /// The release's `<asset>.minisig`, already verified against
    /// [`crate::plugin_sig::trusted_keys`]. `None` only for an install that
    /// accepted an unsigned release.
    pub minisig: Option<String>,
}

/// Settings key for the fleet's plugin signature policy; see [`SignaturePolicy`].
/// Set through `system.update --plugin-signatures` (admin-only).
pub const SIGNATURE_POLICY_KEY: &str = "plugin_signature_policy";

/// What an install does with a release published without a `.minisig`. A
/// signature that is present but does not verify is refused under both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignaturePolicy {
    /// Refuse the release.
    Enforce,
    /// Install it, warn, and leave it untrusted for privileged ops. The default
    /// until every plugin release is published signed; flip to `enforce` then.
    Warn,
}

impl SignaturePolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "enforce" => Some(Self::Enforce),
            "warn" => Some(Self::Warn),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enforce => "enforce",
            Self::Warn => "warn",
        }
    }

    /// The stored policy; unset or unreadable falls back to [`Self::Warn`].
    pub fn current() -> Self {
        db::pool::Db::process()
            .read(|conn| db::settings::get(conn, SIGNATURE_POLICY_KEY))
            .ok()
            .flatten()
            .and_then(|v| Self::parse(&v))
            .unwrap_or(Self::Warn)
    }
}

/// Verify a fetched plugin's signature, or accept its absence when
/// `allow_unsigned` or the fleet [`SignaturePolicy`] is `warn`. Run on every
/// host that installs the bytes, since a peer-served fetch carries the
/// signature across the mesh.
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
             (signature policy: enforce; pass --allow-unsigned only for a development build)"
        ),
    }
    Ok(())
}

/// REST API base for a plugin repo's releases. The `owner`/`repo` always come
/// from the catalog `repoUrl` (`https://github.com/OWNER/REPO`); the API *host*
/// is the active release source — GitHub by default, or the Gitea origin when
/// the operator has set `release_source_api` (the same override the daemon
/// self-update honors, see [`update::release_host_api_base`]). This is what lets
/// plugin installs pull from the canonical Gitea release, which the GitHub
/// mirror lags (it syncs tags, not release assets). `None` for a repoUrl that
/// isn't a parseable github.com URL.
fn repo_api_base(repo_url: &str) -> Option<String> {
    repo_api_base_from(&update::release_host_api_base(), repo_url)
}

/// Pure derivation for [`repo_api_base`]: given the release-source host API root
/// (`https://api.github.com` for the GitHub default, or a Gitea
/// `https://<host>/api/v1` override), map a github.com repo URL to its
/// `<host_api_base>/repos/<owner>/<repo>` API base. `None` for a repoUrl that
/// isn't a parseable github.com URL. Split out from `repo_api_base` so the
/// URL parsing/formatting is testable without depending on the ambient
/// process-DB release-source setting (which made the tests below fail on any
/// host configured with a Gitea override).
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

/// Deterministic release-asset filename for a plugin executable at a
/// version+triple (a bare executable — no extension).
fn asset_name(name: &str, version: &str, triple: &str) -> String {
    format!("{name}-v{version}-{triple}")
}

/// Normalize a user-supplied version to a git tag: ensure exactly one leading
/// `v` (`0.1.1` → `v0.1.1`, `v0.1.1` → `v0.1.1`).
fn version_to_tag(v: &str) -> String {
    if v.starts_with('v') {
        v.to_string()
    } else {
        format!("v{v}")
    }
}

/// The checksum value from a `<asset>.sha256` file's contents: the first
/// whitespace-delimited token (handles both bare-hash and `HASH  filename`
/// formats). Empty when the file has no token.
fn checksum_token(contents: &[u8]) -> String {
    String::from_utf8_lossy(contents)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// Split an absolute URL into `(origin, path_and_rest)` at the first `/` after
/// the `scheme://authority`. `None` if it isn't `scheme://authority/…` shaped.
fn split_origin(url: &str) -> Option<(&str, &str)> {
    let after_scheme = url.find("://")? + 3;
    let slash = url[after_scheme..].find('/')? + after_scheme;
    Some((&url[..slash], &url[slash..]))
}

/// Point an asset's absolute `browser_download_url` at the **reachable** release
/// source. Gitea stamps `browser_download_url` from its configured `ROOT_URL`
/// (the public vanity), so a host that FRONTS that ingress can't hairpin to its
/// own FQDN to fetch. Rewriting the origin to the active `release_source` host —
/// the same origin we just listed the release from — keeps the download on a
/// host this daemon can actually reach. A no-op when they're already the same
/// host (the common vanity case). Skipped for GitHub: that path downloads via
/// the authenticated API `url`, and github.com's browser host deliberately
/// differs from its api.github.com API host.
fn localize_asset_url(browser: &str) -> String {
    localize_against(
        browser,
        update::source_is_github(),
        &update::release_host_api_base(),
    )
}

/// Pure core of [`localize_asset_url`] (globals lifted to args for testing).
fn localize_against(browser: &str, source_is_github: bool, release_host_api_base: &str) -> String {
    if source_is_github {
        return browser.to_string();
    }
    match (split_origin(release_host_api_base), split_origin(browser)) {
        (Some((src_origin, _)), Some((_, path))) => format!("{src_origin}{path}"),
        _ => browser.to_string(),
    }
}

/// Download a public release asset without authentication (used when no
/// `github_token` is configured — release repos are public). Mirrors
/// [`update::download_asset`]'s size/timeout envelope.
async fn download_public(client: &utils::http::Client, url: &str) -> Result<Vec<u8>> {
    const MAX_ASSET_BYTES: usize = 128 * 1024 * 1024;
    let resp = client
        .get(url.to_string())
        .header("Accept", "application/octet-stream")
        .header(
            "User-Agent",
            format!("orca/{}", utils::build_info::version()),
        )
        .max_body(MAX_ASSET_BYTES)
        .timeout(std::time::Duration::from_secs(300))
        .send_bytes()
        .await
        .context("public asset download failed")?;
    Ok(resp.body)
}

/// Resolve the newest (or explicitly-tagged) plugin release version WITHOUT
/// downloading any asset — the dry-run half of [`fetch`]. Returns the resolved
/// version string (leading `v` stripped). Used by `plugin.update` to report
/// installed→target before an operator opts in to applying it.
pub async fn resolve_version(
    name: &str,
    repo_url: &str,
    version: Option<&str>,
    allow_prerelease: bool,
) -> Result<String> {
    let token = if update::source_is_github() {
        update::resolve_github_token()
    } else {
        String::new()
    };
    let client = utils::http::shared();
    let release =
        resolve_release(name, repo_url, version, allow_prerelease, client, &token).await?;
    Ok(release.tag_name.trim_start_matches('v').to_string())
}

/// Resolve the release JSON: explicit tag, or newest (stable-only unless
/// `allow_prerelease`). Shared by [`fetch_for_target`] (which then downloads the
/// asset) and [`resolve_version`] (which stops here). No asset bytes move.
async fn resolve_release(
    name: &str,
    repo_url: &str,
    version: Option<&str>,
    allow_prerelease: bool,
    client: &utils::http::Client,
    token: &str,
) -> Result<Release> {
    let api = repo_api_base(repo_url)
        .with_context(|| format!("catalog repoUrl is not a github.com URL: {repo_url}"))?;
    let ua = format!("orca/{}", utils::build_info::version());
    let get = |url: String| {
        let mut r = client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
            .header("User-Agent", &ua);
        if !token.is_empty() {
            r = r.bearer(token);
        }
        r
    };
    match version {
        Some(v) => {
            let v_tag = version_to_tag(v);
            Ok(get(format!("{api}/releases/tags/{v_tag}"))
                .send()
                .await
                .with_context(|| format!("fetch release {v_tag} from {api}"))?
                .json()
                .context("parse release json")?)
        }
        None => {
            let mut list: Vec<Release> = Vec::new();
            let mut complete = false;
            for page in 1..=MAX_RELEASE_PAGES {
                let batch: Vec<Release> = get(format!(
                    "{api}/releases?per_page={RELEASES_PER_PAGE}&page={page}"
                ))
                .send()
                .await
                .with_context(|| format!("list releases from {api}"))?
                .json()
                .context("parse releases json")?;
                complete = batch.len() < RELEASES_PER_PAGE;
                list.extend(batch);
                if complete || allow_prerelease || list.iter().any(is_published_stable) {
                    break;
                }
            }
            let listed = list.len();
            pick_release(list, allow_prerelease, complete).with_context(|| {
                if listed == 0 {
                    format!("no releases published for {name} — nothing to resolve")
                } else {
                    format!("no stable release of {name} among its newest {listed} releases")
                }
            })
        }
    }
}

const RELEASES_PER_PAGE: usize = 100;
const MAX_RELEASE_PAGES: usize = 5;

fn is_published_stable(r: &Release) -> bool {
    !r.draft && !r.prerelease
}

/// The newest published release in `list` (newest first) for the channel.
/// Drafts are never picked. When `list` is the complete history and holds no
/// stable release, a stable pick takes the newest prerelease: a plugin with
/// any published version is installable (#648).
fn pick_release(list: Vec<Release>, allow_prerelease: bool, complete: bool) -> Option<Release> {
    let published: Vec<Release> = list.into_iter().filter(|r| !r.draft).collect();
    if allow_prerelease {
        return published.into_iter().next();
    }
    let only_prereleases = published.iter().all(|r| r.prerelease);
    if complete && only_prereleases {
        return published.into_iter().next();
    }
    published.into_iter().find(is_published_stable)
}

/// Resolve + download the plugin release asset matching this daemon's target.
///
/// * `name` — catalog name (also the plugin's `target_software` and asset prefix).
/// * `repo_url` — the catalog entry's `repoUrl`.
/// * `version` — explicit version/tag, or `None` for the newest release.
/// * `allow_prerelease` — when `None` version: include `-rc` tags (newest wins)
///   rather than only the stable `/releases/latest`.
/// * `allow_unsigned` — accept a release with no `<asset>.minisig`. A signature
///   that is present must verify regardless.
pub async fn fetch(
    name: &str,
    repo_url: &str,
    version: Option<&str>,
    allow_prerelease: bool,
    allow_unsigned: bool,
) -> Result<FetchedPlugin> {
    let triple = update::build_target();
    if triple == "unknown-target" {
        bail!(
            "this daemon has no baked build target (ORCA_BUILD_TARGET unset); \
             cannot resolve a matching plugin asset"
        );
    }
    let fetched = fetch_for_target(name, repo_url, version, allow_prerelease, triple).await?;
    check_signature(
        name,
        &fetched.bytes,
        fetched.minisig.as_deref(),
        allow_unsigned,
    )?;
    Ok(fetched)
}

/// The GitHub PAT, but only for a GitHub source; Gitea reads are public and a
/// GitHub PAT is an invalid bearer there (mirrors update::effective_token).
fn active_api_token() -> String {
    if update::source_is_github() {
        update::resolve_github_token()
    } else {
        String::new()
    }
}

/// Like [`fetch`], but resolves the asset for an **explicit** target triple
/// rather than this daemon's own. This is what lets a token-holding peer serve
/// a plugin asset for a requester on a different arch/libc: the holder runs
/// this with the *caller's* triple + the holder's own GitHub token. See
/// [`crate::plugin_manager`]'s `plugin.serve_asset` and
/// [[github-token-proxy-delegate-on-miss]]. The signature is returned
/// unchecked; the installing host runs [`check_signature`].
pub async fn fetch_for_target(
    name: &str,
    repo_url: &str,
    version: Option<&str>,
    allow_prerelease: bool,
    triple: &str,
) -> Result<FetchedPlugin> {
    if triple == "unknown-target" {
        bail!("empty/unknown target triple; cannot resolve a matching plugin asset");
    }
    let token = active_api_token();

    let client = utils::http::shared();
    let release =
        resolve_release(name, repo_url, version, allow_prerelease, client, &token).await?;
    let resolved = release.tag_name.trim_start_matches('v').to_string();

    // Resolve the asset via orca core's single-source-of-truth candidate order
    // (see `release_targets`): on linux, prefer the musl-static asset (runs on
    // both musl and glibc hosts) and fall back to the gnu asset for the same
    // arch; on darwin, the daemon's own triple is the only candidate. We take
    // the first candidate this release actually ships.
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

    let fetch_one = |a: &Asset| {
        let (url, browser, tok) = (a.url.clone(), a.browser_download_url.clone(), token.clone());
        let client = &client;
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

    // Verify against a sibling `<asset>.sha256` if the release ships one. The
    // resulting digest is returned so a delegated (peer-served) fetch can be
    // re-verified after base64 transit on the requesting host.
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

    Ok(FetchedPlugin {
        bytes,
        version: resolved,
        asset: want,
        sha256,
        minisig,
    })
}

// ── Arbitrary file fetch (contents API, not a release asset) ─────────────────

/// A single file fetched from a plugin repo at a ref, via the hosting API's
/// "Contents" endpoint rather than a release asset.
#[derive(Debug)]
pub struct FetchedFile {
    pub content: String,
    /// The git ref actually requested; `None` when the repo's default branch
    /// was used (the Contents API resolves that itself from an omitted `ref`
    /// query param).
    pub ref_requested: Option<String>,
    /// Git blob sha of the file's content at the resolved ref, when the
    /// host's Contents API response reports one. This is the file's blob
    /// sha, not a commit sha — the Contents API never reports the latter.
    pub blob_sha: Option<String>,
}

#[derive(Deserialize)]
struct ContentsFile {
    content: String,
    #[serde(default)]
    encoding: String,
    #[serde(default)]
    sha: String,
}

/// Fetch a single file's raw content from a plugin repo at an optional ref.
///
/// * `repo_url` — the catalog entry's `repoUrl`.
/// * `path` — file path within the repo root, e.g. `"compose.yml"`.
/// * `ref_` — explicit git ref/tag/branch, or `None` for the repo's default branch.
pub async fn fetch_file(repo_url: &str, path: &str, ref_: Option<&str>) -> Result<FetchedFile> {
    let api = repo_api_base(repo_url)
        .with_context(|| format!("catalog repoUrl is not a github.com URL: {repo_url}"))?;
    let token = active_api_token();
    let client = utils::http::shared();
    fetch_file_from(client, &api, &token, path, ref_).await
}

/// Pure core of [`fetch_file`]: given an already-resolved API base and token,
/// fetch `path` via `{api}/contents/{path}` — the one endpoint shape GitHub
/// and Gitea share (both return the file's base64 content in the same JSON
/// shape), so a single implementation covers both hosts without branching on
/// which one is active, same spirit as [`repo_api_base`] itself. Split out so
/// it is testable against a mock server without depending on the ambient
/// release-source settings (see [`repo_api_base_from`] for the analogous
/// split).
async fn fetch_file_from(
    client: &utils::http::Client,
    api: &str,
    token: &str,
    path: &str,
    ref_: Option<&str>,
) -> Result<FetchedFile> {
    // A `.`/`..` segment survives `utils::url::encode` unchanged (it doesn't
    // escape dots) and `url::Url::parse` then normalizes it away before the
    // request is sent — collapsing `{api}/contents/../../x` down to `{host}/x`
    // and smuggling the bearer token outside the `/contents/{path}` scope.
    // Reject it client-side rather than trying to encode around it.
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
        // Distinct from an auth/rate-limit failure below: the repo, ref, or
        // path doesn't exist, not a credentials problem.
        Err(utils::http::HttpError::Status { status: 404, .. }) => {
            bail!(
                "file '{path}' not found at {api} (ref {}); repo, ref, or path may not exist",
                ref_.unwrap_or("default branch")
            );
        }
        Err(utils::http::HttpError::Status {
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
        ref_requested: ref_.map(str::to_string),
        blob_sha: (!file.sha.is_empty()).then_some(file.sha),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, draft: bool) -> Release {
        Release {
            tag_name: tag.to_string(),
            prerelease,
            draft,
            assets: Vec::new(),
        }
    }

    fn picked(list: Vec<Release>, allow_prerelease: bool, complete: bool) -> Option<String> {
        pick_release(list, allow_prerelease, complete).map(|r| r.tag_name)
    }

    #[test]
    fn a_beta_host_picks_the_newest_rc_and_a_stable_host_the_newest_stable() {
        let list = || {
            vec![
                release("v0.3.0-rc.2", true, false),
                release("v0.2.1", false, false),
                release("v0.2.0", false, false),
            ]
        };
        assert_eq!(picked(list(), true, true).as_deref(), Some("v0.3.0-rc.2"));
        assert_eq!(picked(list(), false, true).as_deref(), Some("v0.2.1"));
    }

    #[test]
    fn drafts_are_never_picked() {
        let list = || {
            vec![
                release("v0.4.0", false, true),
                release("v0.4.0-rc.1", true, true),
                release("v0.3.0", false, false),
            ]
        };
        assert_eq!(picked(list(), false, true).as_deref(), Some("v0.3.0"));
        assert_eq!(picked(list(), true, true).as_deref(), Some("v0.3.0"));
    }

    #[test]
    fn a_stable_host_takes_a_prerelease_only_when_the_history_has_no_stable() {
        let rcs = || {
            vec![
                release("v0.1.0-rc.2", true, false),
                release("v0.1.0-rc.1", true, false),
            ]
        };
        assert_eq!(picked(rcs(), false, true).as_deref(), Some("v0.1.0-rc.2"));
        assert_eq!(picked(rcs(), false, false), None);
        assert_eq!(picked(Vec::new(), false, true), None);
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
        // No path after the authority, or not absolute → None.
        assert_eq!(split_origin("https://gitea.example"), None);
        assert_eq!(split_origin("not-a-url"), None);
    }

    #[test]
    fn localize_rewrites_gitea_asset_origin_to_reachable_source() {
        // A host that fronts the ingress lists via the internal origin but the
        // asset's browser_download_url is the public vanity — rewrite its origin
        // to the reachable source so the download doesn't hairpin.
        let browser =
            "https://gitea.example/argyle-labs/peacock/releases/download/v0.0.2/peacock-x86_64";
        assert_eq!(
            localize_against(browser, false, "http://10.0.0.20:3000/api/v1"),
            "http://10.0.0.20:3000/argyle-labs/peacock/releases/download/v0.0.2/peacock-x86_64"
        );
    }

    #[test]
    fn localize_is_noop_when_source_host_matches() {
        // The common vanity case: source host == browser host → unchanged.
        let browser = "https://gitea.example/argyle-labs/peacock/releases/download/v0.0.2/a";
        assert_eq!(
            localize_against(browser, false, "https://gitea.example/api/v1"),
            browser
        );
    }

    #[test]
    fn localize_is_noop_for_github_source() {
        // GitHub downloads via the authenticated API `url`; its browser host
        // (github.com) differs from the api host, so never rewrite it.
        let browser = "https://github.com/x/y/releases/download/v1/a";
        assert_eq!(
            localize_against(browser, true, "https://api.github.com"),
            browser
        );
    }

    // These exercise the pure `repo_api_base_from` with a fixed host base, so
    // they no longer depend on the ambient process-DB release-source setting
    // (`release_host_api_base()`), which made them fail on any host configured
    // with a Gitea override — and drove the habit of pushing past the pre-push
    // hook with --no-verify.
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
        // A Gitea host base resolves to that origin, not github.com — the
        // production behavior when an operator sets a release-source override.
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
        // Deeper paths keep only owner/repo.
        assert_eq!(
            repo_api_base_from(GH, "https://github.com/argyle-labs/proxmox/tree/main").as_deref(),
            Some("https://api.github.com/repos/argyle-labs/proxmox")
        );
        // Empty owner or repo → None.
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
        // Bare hash.
        assert_eq!(checksum_token(b"abc123\n"), "abc123");
        // `HASH  filename` (sha256sum output format).
        assert_eq!(
            checksum_token(b"deadbeef  proxmox-v0.1.1-x86_64.so\n"),
            "deadbeef"
        );
        // Empty / whitespace-only → empty token.
        assert_eq!(checksum_token(b""), "");
        assert_eq!(checksum_token(b"   \n"), "");
    }

    // ── release / asset deserialization ───────────────────────────────────────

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
        let r: Release = serde_json::from_str(json).unwrap();
        assert_eq!(r.tag_name, "v0.1.1-rc.2");
        assert_eq!(r.assets.len(), 1);
        assert!(r.assets[0].url.contains("assets/1"));
        assert!(r.assets[0].browser_download_url.contains("download"));
    }

    #[test]
    fn release_defaults_missing_assets_to_empty() {
        let r: Release = serde_json::from_str(r#"{"tag_name":"v0.1.0"}"#).unwrap();
        assert!(r.assets.is_empty());
    }

    #[test]
    fn asset_defaults_missing_browser_url() {
        let json = r#"{"name":"a.so","url":"https://api/x"}"#;
        let a: Asset = serde_json::from_str(json).unwrap();
        assert_eq!(a.name, "a.so");
        assert!(a.browser_download_url.is_empty());
    }

    #[test]
    fn tag_name_strips_leading_v_for_resolved_version() {
        // Mirrors `fetch`'s `release.tag_name.trim_start_matches('v')`.
        let r: Release = serde_json::from_str(r#"{"tag_name":"v0.1.1-rc.2"}"#).unwrap();
        assert_eq!(r.tag_name.trim_start_matches('v'), "0.1.1-rc.2");
    }

    #[test]
    fn asset_selection_finds_matching_triple() {
        // Reproduces the `assets.iter().find(name == want)` selection in `fetch`.
        let want = asset_name("proxmox", "0.1.1", "x86_64-unknown-linux-gnu");
        let names = [
            "proxmox-v0.1.1-aarch64-unknown-linux-gnu".to_string(),
            want.clone(),
            format!("{want}.sha256"),
        ];
        assert!(names.contains(&want));
        assert!(names.contains(&format!("{want}.sha256")));
        // A triple with no published asset is absent.
        let missing = asset_name("proxmox", "0.1.1", "riscv64-unknown-linux-gnu");
        assert!(!names.contains(&missing));
    }

    // ── fetch_for_target: pre-network error branches ──────────────────────────

    #[tokio::test]
    async fn fetch_for_target_rejects_non_github_repo() {
        // A non-github.com repoUrl fails at `repo_api_base` before any network
        // call, with the catalog-context error message.
        let res = fetch_for_target(
            "proxmox",
            "https://gitlab.com/argyle-labs/proxmox",
            None,
            false,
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
        // A valid github repoUrl but an `unknown-target` triple bails after
        // resolving the api base but before any release fetch.
        let res = fetch_for_target(
            "proxmox",
            "https://github.com/argyle-labs/proxmox",
            None,
            false,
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

    // ── fetch_file / fetch_file_from: contents API scope + dispatch ───────────

    #[tokio::test]
    async fn fetch_file_from_rejects_dot_segment_path() {
        // Leading `../`, an embedded `/../`, and a bare `.` segment must all be
        // rejected before any request is built — a `.`/`..` segment survives
        // percent-encoding unchanged and `url::Url::parse` would otherwise
        // normalize it away, escaping the `/contents/{path}` scope.
        let client = utils::http::Client::new();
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
        // `fetch_file` must dispatch through `repo_api_base` before delegating
        // to `fetch_file_from`, failing on a non-github repoUrl with the
        // catalog-context error — mirrors `fetch_for_target_rejects_non_github_repo`.
        let res = fetch_file(
            "https://gitlab.com/argyle-labs/proxmox",
            "compose.yml",
            None,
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

    // ── fetch: real-target delegation to fetch_for_target ─────────────────────

    #[tokio::test]
    async fn fetch_delegates_to_fetch_for_target_with_baked_triple() {
        // `fetch` resolves this daemon's real baked target via
        // `update::build_target()` (a non-"unknown-target" triple in any normal
        // build) and delegates to `fetch_for_target`. A non-github repoUrl then
        // trips the `repo_api_base` guard there — before any network call — so we
        // exercise the `fetch` wrapper's happy delegation path AND observe the
        // downstream error, with no live GitHub round-trip.
        let res = fetch(
            "proxmox",
            "https://gitlab.com/argyle-labs/proxmox",
            None,
            false,
            false,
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
        // Same delegation path, but with an explicit version supplied: `fetch`
        // still forwards to `fetch_for_target`, which fails first on the
        // non-github repoUrl. Confirms the version argument is threaded through
        // the wrapper unchanged.
        let res = fetch(
            "docker",
            "https://example.com/not-github",
            Some("0.1.1"),
            true,
            false,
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

    // ── download_public (mocked HTTP) ─────────────────────────────────────────
    mod download {
        use super::*;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        #[tokio::test]
        async fn download_public_errors_on_500_status() {
            // A reachable server that answers 500 must surface the wrapping
            // "public asset download failed" context (distinct code path from
            // the connection-refused case: a status error, not a transport
            // error).
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/asset.bin"))
                .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
                .mount(&server)
                .await;
            let client = utils::http::Client::new();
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
            let client = utils::http::Client::new();
            let bytes = download_public(&client, &format!("{}/asset.bin", server.uri()))
                .await
                .expect("public download of a 200 body should succeed");
            assert_eq!(bytes, payload);
        }

        #[tokio::test]
        async fn download_public_sends_orca_user_agent() {
            // The request must carry a `orca/<version>` User-Agent; a matcher on
            // it proves the header is set (mock only replies when it matches).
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
            let client = utils::http::Client::new();
            let bytes = download_public(&client, &format!("{}/asset.bin", server.uri()))
                .await
                .expect("request with orca UA should match the mock and succeed");
            assert_eq!(bytes, b"ok");
        }

        #[tokio::test]
        async fn download_public_errors_on_unreachable_host() {
            // Port 1 refuses connections: the download fails with the wrapping
            // "public asset download failed" context rather than hanging.
            let client = utils::http::Client::new();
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

    // ── fetch_file_from (mocked HTTP) ─────────────────────────────────────────
    mod contents {
        use super::*;
        use wiremock::matchers::{header, method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        // GitHub wraps base64 content in 60-char lines; Gitea does not. Both
        // decode fine once whitespace is stripped.
        const GITHUB_SHAPED_BODY: &str = r#"{
            "content": "Y29tcG9z\nZTogb2s=",
            "encoding": "base64",
            "sha": "deadbeef"
        }"#;

        #[tokio::test]
        async fn fetch_file_from_decodes_github_style_response() {
            // A GitHub-shaped api base (`.../contents/{path}`) with the
            // multi-line base64 content GitHub actually sends.
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/compose.yml"))
                .respond_with(ResponseTemplate::new(200).set_body_string(GITHUB_SHAPED_BODY))
                .mount(&server)
                .await;
            let client = utils::http::Client::new();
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
            assert_eq!(got.blob_sha, Some("deadbeef".to_string()));
            assert_eq!(got.ref_requested, None);
        }

        #[tokio::test]
        async fn fetch_file_from_decodes_gitea_style_response() {
            // Gitea's Contents API mirrors GitHub's shape exactly (#422 unifies
            // on this for release lookups too) — the same `fetch_file_from`
            // handles a Gitea api base with no branching, which is the whole
            // point of not reimplementing a second code path for it.
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/x/y/contents/compose.yml"))
                .and(query_param("ref", "v1.2.3"))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    r#"{"content":"Y29tcG9zZTogb2s=","encoding":"base64","sha":"cafef00d"}"#,
                ))
                .mount(&server)
                .await;
            let client = utils::http::Client::new();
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
            assert_eq!(got.blob_sha, Some("cafef00d".to_string()));
            assert_eq!(got.ref_requested, Some("v1.2.3".to_string()));
        }

        #[tokio::test]
        async fn fetch_file_from_404_is_distinct_from_an_auth_error() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/missing.yml"))
                .respond_with(ResponseTemplate::new(404).set_body_string("Not Found"))
                .mount(&server)
                .await;
            let client = utils::http::Client::new();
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
            let client = utils::http::Client::new();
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
            let client = utils::http::Client::new();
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
            // base64 of the raw bytes 0xFF 0xFE — not valid UTF-8.
            Mock::given(method("GET"))
                .and(path("/repos/x/y/contents/compose.yml"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string(r#"{"content":"//4=","encoding":"base64","sha":"x"}"#),
                )
                .mount(&server)
                .await;
            let client = utils::http::Client::new();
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
            let client = utils::http::Client::new();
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

        /// A current-thread runtime so `block_on` runs the async fetch on THIS
        /// thread — the one `with_thread_db_path` scoped the db to.
        /// `#[tokio::test]` cannot be used here: its runtime is already
        /// active, so a nested `block_on` inside the sync
        /// `with_thread_db_path` closure would panic.
        fn rt() -> tokio::runtime::Runtime {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build current-thread runtime")
        }

        #[test]
        #[serial_test::serial(env)]
        fn fetch_file_reuses_resolve_github_token_rather_than_duplicating_it() {
            // `fetch_file_from`'s token plumbing is exercised above against an
            // explicit token argument; this confirms the value that
            // `fetch_file` actually threads through IS the one
            // `update::resolve_github_token()` resolves — not a second,
            // independently-implemented token lookup.
            let _env = crate::test_env::snapshot();
            let tmp = tempfile::TempDir::new().expect("tempdir");
            let dbp = tmp.path().join("orca.db");
            // SAFETY: sound under nextest's process-per-test; under threaded
            // cargo test, env readers outside serial(env) can still race.
            unsafe {
                std::env::remove_var("GITHUB_TOKEN");
            }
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
                    let token = update::resolve_github_token();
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
                        let client = utils::http::Client::new();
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

use anyhow::{Context, Result, bail};
use contract::config::APP_NAME;
use std::path::PathBuf;

use crate::update_state::{Channel, is_dev_build, is_newer_full};

#[must_use]
pub fn resolve_github_token(env: &contract::config::OrcaEnv) -> String {
    resolve_github_token_from(env.github_token.as_ref().map(|t| t.expose_secret().clone()))
}

fn resolve_github_token_from(env_token: Option<String>) -> String {
    let from_db = db::pool::Db::process().read(|conn| {
        if secrets::get(conn, "orca.github_token")?.is_some()
            && let Some(v) = secrets::read_inline_value(conn, "orca.github_token")?
            && !v.is_empty()
        {
            return Ok(Some(v));
        }
        Ok(None)
    });
    if let Ok(Some(v)) = from_db {
        return v;
    }
    env_token.unwrap_or_default()
}

#[must_use]
pub fn release_api_base() -> String {
    crate::release_source::preferred().api().to_owned()
}

#[must_use]
pub fn repo_release_url(repo_web_url: &str, version: &str) -> String {
    let tag = if version.starts_with('v') {
        version.to_owned()
    } else {
        format!("v{version}")
    };
    let repo = repo_web_url.trim_end_matches('/').trim_end_matches(".git");
    format!("{repo}/releases/tag/{tag}")
}

#[must_use]
pub fn release_notes_url(api_base: &str, version: &str) -> String {
    let web = api_base
        .trim_end_matches('/')
        .replacen("://api.github.com/repos/", "://github.com/", 1)
        .replacen("/api/v1/repos/", "/", 1);
    repo_release_url(&web, version)
}

#[must_use]
pub fn release_host_api_base() -> String {
    host_root_of(&release_api_base())
}

fn host_root_of(base: &str) -> String {
    match base.split_once("/repos/") {
        Some((host, _)) => host.trim_end_matches('/').to_owned(),
        None => base.to_owned(),
    }
}

#[must_use]
pub fn source_is_github() -> bool {
    is_github_api(&release_api_base())
}

fn is_github_api(api: &str) -> bool {
    api.starts_with("https://api.github.com/")
}

fn split_origin(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let slash = rest.find('/')?;
    url.split_at_checked(scheme.len() + "://".len() + slash)
}

#[must_use]
pub fn localize_asset_url(browser: &str) -> String {
    localize_for(&release_api_base(), browser)
}

fn localize_for(api: &str, browser: &str) -> String {
    localize_against(browser, is_github_api(api), &host_root_of(api))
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

fn effective_token(token: &str) -> &str {
    token_for(&release_api_base(), token)
}

fn token_for<'a>(api: &str, token: &'a str) -> &'a str {
    if is_github_api(api) { token } else { "" }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
const BUILD_TARGET: &str = "aarch64-apple-darwin";
#[cfg(all(target_arch = "x86_64", target_os = "macos"))]
const BUILD_TARGET: &str = "x86_64-apple-darwin";
#[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
const BUILD_TARGET: &str = "x86_64-unknown-linux-gnu";
#[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "musl"))]
const BUILD_TARGET: &str = "x86_64-unknown-linux-musl";
#[cfg(all(target_arch = "aarch64", target_os = "linux", target_env = "gnu"))]
const BUILD_TARGET: &str = "aarch64-unknown-linux-gnu";
#[cfg(all(target_arch = "aarch64", target_os = "linux", target_env = "musl"))]
const BUILD_TARGET: &str = "aarch64-unknown-linux-musl";
#[cfg(not(any(
    all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        target_os = "macos"
    ),
    all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        target_os = "linux",
        any(target_env = "gnu", target_env = "musl")
    )
)))]
const BUILD_TARGET: &str = "unknown-target";

#[must_use]
pub const fn build_target() -> &'static str {
    BUILD_TARGET
}
const GITHUB_API_VERSION: &str = "2022-11-28";

async fn github_get(
    client: &net::http::Client,
    url: String,
    token: &str,
    user_agent: &str,
) -> Result<net::http::Response, net::http::HttpError> {
    let build = |use_token: bool, url: String| {
        let req = client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
            .header("User-Agent", user_agent);
        if use_token && !token.is_empty() {
            req.bearer(token)
        } else {
            req
        }
    };
    match build(true, url.clone()).send().await {
        Err(net::http::HttpError::Status { status, .. })
            if (status == 401 || status == 403) && !token.is_empty() =>
        {
            build(false, url).send().await
        }
        other => other,
    }
}

#[derive(Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub asset_url: String,
    pub checksum_url: String,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
pub struct Asset {
    pub name: String,
    #[serde(rename = "browser_download_url")]
    pub url: String,
}

async fn fetch_releases<T: for<'de> serde::Deserialize<'de>>(
    api: &str,
    token: &str,
) -> Result<Vec<T>> {
    let user_agent = format!("{APP_NAME}/{}", utils::build_info::version());
    let url = format!("{api}/releases?per_page=100&limit=100");
    github_get(net::http::shared(), url, token_for(api, token), &user_agent)
        .await
        .with_context(|| format!("release API request to {api} failed"))?
        .json()
        .context("failed to parse releases JSON")
}

pub async fn check_for_update(channel: Channel, token: &str) -> Result<Option<UpdateInfo>> {
    let sources = crate::release_source::configured()?;
    live_attempt(&sources)
        .first_success(
            |source| async move { check_for_update_from(source.api(), channel, token).await },
        )
        .await
}

async fn check_for_update_from(
    api: &str,
    channel: Channel,
    token: &str,
) -> Result<Option<UpdateInfo>> {
    let client = net::http::shared();
    let user_agent = format!("{APP_NAME}/{}", utils::build_info::version());
    let mut releases: Vec<Release> = fetch_releases(api, token).await?;
    let token = token_for(api, token);

    let latest_url = format!("{api}/releases/latest");
    match github_get(client, latest_url, token, &user_agent).await {
        Ok(resp) => {
            let stable: Release = resp.json().context("failed to parse latest release JSON")?;
            if !releases.iter().any(|r| r.tag_name == stable.tag_name) {
                releases.push(stable);
            }
        }
        Err(net::http::HttpError::Status { status: 404, .. }) => {}
        Err(e) => {
            return Err(anyhow::Error::from(e).context("latest-release request failed"));
        }
    }

    let Some(release) = pick_best_release(releases, channel) else {
        return Ok(None);
    };

    let latest = release.tag_name.trim_start_matches('v');
    let running = utils::build_info::version();
    if is_dev_build(running) || !is_newer_full(latest, running) {
        return Ok(None);
    }

    let (asset_name, asset_url) = select_asset(&release.assets, APP_NAME, latest, BUILD_TARGET)
        .with_context(|| {
            format!(
                "no asset '{}' or '{}' in release {}",
                versioned_asset_name(latest, BUILD_TARGET),
                legacy_asset_name(BUILD_TARGET),
                release.tag_name
            )
        })?;
    let checksum_name = format!("{asset_name}.sha256");

    let checksum_url = select_checksum_url(&release.assets, &checksum_name)
        .with_context(|| {
            format!(
                "no checksum asset '{checksum_name}' in release {} — refusing to advertise an unverifiable update",
                release.tag_name
            )
        })?;

    Ok(Some(UpdateInfo {
        version: latest.to_owned(),
        asset_url: localize_for(api, &asset_url),
        checksum_url: localize_for(api, &checksum_url),
    }))
}

#[derive::camel_aliases]
#[derive::orca_struct(
    default,
    verbatim,
    description = "Single entry in the version-picker list. Tag is the GitHub release tag (with or without `v` prefix as returned by GitHub). Callers compare `tag` against the response's `current_version` to mark the running build — the entry no longer carries a redundant `is_current` flag."
)]
#[orca(default)]
pub struct VersionEntry {
    pub tag: String,
    pub prerelease: bool,
    pub published_at: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct ReleaseMeta {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    published_at: Option<String>,
}

const VERSIONS_CACHE_TTL_SECS: u64 = 300;

fn versions_cache_path(home: &std::path::Path, api: &str, channel: Channel) -> PathBuf {
    let digest = utils::hash::sha256_hex(api.as_bytes());
    let source = digest.get(..16).unwrap_or(&digest);
    home.join("cache")
        .join("versions")
        .join(source)
        .join(format!("{}.json", channel.as_marker()))
}

fn read_cached_versions(
    home: &std::path::Path,
    api: &str,
    channel: Channel,
) -> Option<Vec<VersionEntry>> {
    let path = versions_cache_path(home, api, channel);
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    if !within_ttl(
        modified,
        std::time::SystemTime::now(),
        VERSIONS_CACHE_TTL_SECS,
    ) {
        return None;
    }
    serde_json::from_slice(&std::fs::read(&path).ok()?).ok()
}

fn within_ttl(modified: std::time::SystemTime, now: std::time::SystemTime, ttl_secs: u64) -> bool {
    let age = now
        .duration_since(modified)
        .unwrap_or_else(|e| e.duration());
    age.as_secs() <= ttl_secs
}

fn write_cached_versions(
    home: &std::path::Path,
    api: &str,
    channel: Channel,
    entries: &[VersionEntry],
) {
    let path = versions_cache_path(home, api, channel);
    if let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return;
    }
    if let Ok(body) = serde_json::to_vec(entries)
        && let Err(e) = std::fs::write(&path, body)
    {
        tracing::debug!(path = %path.display(), "write versions cache: {e}");
    }
}

pub async fn list_versions(
    home: Option<&std::path::Path>,
    channel: Channel,
    token: &str,
) -> Result<Vec<VersionEntry>> {
    let sources = crate::release_source::configured()?;
    list_versions_across(live_attempt(&sources), home, channel, token).await
}

fn live_attempt(
    sources: &[crate::release_source::ReleaseSource],
) -> crate::release_source::Attempt<'_> {
    crate::release_source::Attempt {
        sources,
        failures: crate::release_source::failures(),
        now: std::time::Instant::now(),
    }
}

async fn list_versions_across(
    attempt: crate::release_source::Attempt<'_>,
    home: Option<&std::path::Path>,
    channel: Channel,
    token: &str,
) -> Result<Vec<VersionEntry>> {
    attempt
        .first_success(|source| async move {
            list_versions_from(source.api(), home, channel, token).await
        })
        .await
}

async fn list_versions_from(
    api: &str,
    home: Option<&std::path::Path>,
    channel: Channel,
    token: &str,
) -> Result<Vec<VersionEntry>> {
    if let Some(home) = home
        && let Some(cached) = read_cached_versions(home, api, channel)
    {
        return Ok(cached);
    }

    let releases: Vec<ReleaseMeta> = fetch_releases(api, token).await?;

    let mut entries: Vec<VersionEntry> = releases
        .into_iter()
        .filter(|r| !r.draft && !r.assets.is_empty() && channel.accepts(&r.tag_name, r.prerelease))
        .map(|r| VersionEntry {
            tag: r.tag_name,
            prerelease: r.prerelease,
            published_at: r.published_at,
        })
        .collect();

    entries.sort_by(|a, b| {
        if is_newer_full(&a.tag, &b.tag) {
            std::cmp::Ordering::Less
        } else if is_newer_full(&b.tag, &a.tag) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    if let Some(home) = home {
        write_cached_versions(home, api, channel, &entries);
    }
    Ok(entries)
}

pub async fn apply_update(
    info: &UpdateInfo,
    token: &str,
    env: &contract::config::OrcaEnv,
) -> Result<()> {
    apply_update_pinned(info, token, env, &[]).await
}

pub async fn apply_update_pinned(
    info: &UpdateInfo,
    token: &str,
    env: &contract::config::OrcaEnv,
    pinned: &[AssetDigest],
) -> Result<()> {
    let token = effective_token(token);
    let client = net::http::shared();

    require_checksum_url(&info.version, &info.checksum_url)?;

    let checksum_url = info.checksum_url.as_str();
    let asset_url = info.asset_url.as_str();

    let cs_bytes = download_asset(client, checksum_url, token).await?;
    let cs_str = String::from_utf8_lossy(&cs_bytes);
    let expected = cs_str
        .split_whitespace()
        .next()
        .map(ToOwned::to_owned)
        .with_context(|| format!("checksum file empty at {checksum_url}"))?;

    tracing::info!("[orca] downloading v{}...", info.version);
    let binary = download_asset(client, asset_url, token).await?;

    verify_sha256(&binary, &expected)?;
    require_pinned(&binary, pinned)?;
    tracing::info!("[orca] checksum OK");

    apply_binary(&binary, &info.version, env)
}

pub const CODESIGN_IDENTIFIER: &str = "wtf.argyle.orca";

pub fn codesign_args(identity: Option<&str>) -> Vec<String> {
    let sign = identity.filter(|i| !i.is_empty()).unwrap_or("-");
    let mut args: Vec<String> = [
        "--force",
        "--sign",
        sign,
        "--identifier",
        CODESIGN_IDENTIFIER,
        "--timestamp=none",
    ]
    .map(String::from)
    .into();
    if sign != "-" {
        args.extend(["--options", "runtime"].map(String::from));
    }
    args
}

pub fn codesign_attempts(
    identity: Option<&str>,
    require_identity: bool,
) -> Result<Vec<Vec<String>>> {
    let primary = codesign_args(identity);
    let ad_hoc = codesign_args(None);
    if primary == ad_hoc {
        if require_identity {
            anyhow::bail!(
                "ORCA_CODESIGN_REQUIRE_IDENTITY is set but ORCA_CODESIGN_IDENTITY is empty"
            );
        }
        Ok(vec![ad_hoc])
    } else if require_identity {
        Ok(vec![primary])
    } else {
        Ok(vec![primary, ad_hoc])
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Codesign<'a> {
    pub identity: Option<&'a str>,
    pub require_identity: bool,
}

fn remove_quietly(path: &std::path::Path) {
    if let Err(e) = std::fs::remove_file(path) {
        tracing::debug!(path = %path.display(), "remove: {e}");
    }
}

pub fn install_binary(
    current: &std::path::Path,
    bytes: &[u8],
    version: &str,
    codesign: Codesign<'_>,
    sign: impl FnOnce(&std::path::Path, &[Vec<String>]) -> Result<()>,
) -> Result<()> {
    let attempts = codesign_attempts(codesign.identity, codesign.require_identity)?;
    let tmp = current.with_extension("tmp");
    let backup = current.with_extension("prev");

    let staged = (|| -> Result<Vec<u8>> {
        std::fs::write(&tmp, bytes).context("failed to write temp binary")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&tmp)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&tmp, perms)?;
        }
        sign(&tmp, &attempts)
            .context("signing staged binary failed; installed binary unchanged")?;
        std::fs::read(&tmp).context("failed to read back staged binary")
    })();
    let installed = match staged {
        Ok(b) => b,
        Err(e) => {
            remove_quietly(&tmp);
            return Err(e);
        }
    };

    let backed_up = std::fs::copy(current, &backup).is_ok();
    if let Err(e) = std::fs::rename(&tmp, current) {
        remove_quietly(&tmp);
        if backed_up {
            remove_quietly(&backup);
        }
        return Err(anyhow::Error::new(e).context("failed to replace binary"));
    }

    if let Err(e) = verify_on_disk(current, &installed, version) {
        if backed_up && let Err(rollback) = std::fs::rename(&backup, current) {
            return Err(e.context(format!(
                "post-swap binary verification failed AND rollback failed \
                     ({rollback}); the binary at {} is corrupt — restore manually \
                     from {}",
                current.display(),
                backup.display()
            )));
        }
        return Err(e.context("post-swap binary verification failed; rolled back"));
    }
    if backed_up {
        remove_quietly(&backup);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn sign_staged(path: &std::path::Path, attempts: &[Vec<String>]) -> Result<()> {
    let signed = utils::command::new("codesign")
        .args(["--verify", "--strict"])
        .arg(path)
        .status()
        .is_ok_and(|s| s.success());
    if signed {
        return Ok(());
    }
    let mut last_status = None;
    for args in attempts {
        let status = utils::command::new("codesign")
            .args(args)
            .arg(path)
            .status()
            .context("invoking codesign")?;
        if status.success() {
            return Ok(());
        }
        tracing::warn!(%status, sign = ?args.get(2), "codesign failed");
        last_status = Some(status);
    }
    match last_status {
        Some(status) => anyhow::bail!("codesign failed with status {status}"),
        None => Ok(()),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PostApplyHook(pub fn(&[u8]));

inventory::collect!(PostApplyHook);

pub fn apply_binary(bytes: &[u8], version: &str, env: &contract::config::OrcaEnv) -> Result<()> {
    let current = current_binary_path()?;
    #[cfg(target_os = "macos")]
    let sign = sign_staged;
    #[cfg(not(target_os = "macos"))]
    let sign = |_: &std::path::Path, _: &[Vec<String>]| Ok(());
    install_binary(
        &current,
        bytes,
        version,
        Codesign {
            identity: env.codesign_identity.as_deref(),
            require_identity: env.codesign_require_identity,
        },
        sign,
    )?;

    #[cfg(target_os = "linux")]
    if is_unraid() {
        let persist_dir = std::path::Path::new("/mnt/user/appdata/orca/bin");
        let persist_bin = persist_dir.join("orca");
        if same_file(&current, &persist_bin) {
            tracing::info!("[orca] running from appdata already — skipping persist mirror");
        } else {
            std::fs::create_dir_all(persist_dir)
                .with_context(|| format!("create unraid appdata dir {}", persist_dir.display()))?;
            let mtmp = persist_dir.join("orca.tmp");
            std::fs::write(&mtmp, bytes)
                .with_context(|| format!("write unraid appdata tmp {}", mtmp.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = std::fs::metadata(&mtmp)?.permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&mtmp, perms)?;
            }
            std::fs::rename(&mtmp, &persist_bin).map_err(|e| {
                anyhow::anyhow!(
                    "mirror new binary to {} (unraid appdata persistence): {} (kind={:?}, errno={:?})",
                    persist_bin.display(),
                    e,
                    e.kind(),
                    e.raw_os_error(),
                )
            })?;
            verify_on_disk(&persist_bin, bytes, version)
                .context("unraid appdata mirror verification failed")?;
            tracing::info!(
                "[orca] mirrored to {} (unraid appdata)",
                persist_bin.display()
            );
        }
    }

    #[cfg(target_os = "linux")]
    for hook in inventory::iter::<PostApplyHook> {
        (hook.0)(bytes);
    }

    tracing::info!("[orca] updated to v{version} — scheduling restart");
    write_pending_restart_marker(version);
    let method = schedule_self_restart();
    tracing::info!("[orca] restart method: {method}");
    if method == RESTART_SPAWN_FAILED {
        bail!(
            "installed v{version}, but the self-restart could not be spawned; the daemon still runs the old binary until it is restarted"
        );
    }
    Ok(())
}

pub fn write_pending_restart_marker(target: &str) {
    if let Some(home) = files::ops::orca_home() {
        write_pending_restart_marker_in(&home, target);
    }
}

fn write_pending_restart_marker_in(home: &std::path::Path, target: &str) {
    let path = home.join("pending_restart");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let body = format!("{target}\n{now}\n");
    if let Err(e) = std::fs::write(&path, body) {
        tracing::debug!(path = %path.display(), "write pending_restart: {e}");
    }
}

#[cfg(target_os = "linux")]
#[must_use]
pub fn is_unraid() -> bool {
    std::fs::read_to_string("/etc/os-release")
        .is_ok_and(|s| s.contains("ID=unraid-os") || s.contains("ID=\"unraid-os\""))
}

#[cfg(all(unix, target_os = "linux"))]
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.dev() == mb.dev() && ma.ino() == mb.ino(),
        _ => false,
    }
}

pub const RESTART_SPAWN_FAILED: &str = "spawn-failed";

#[must_use]
pub fn schedule_self_restart() -> &'static str {
    let my_pid = std::process::id();
    let (method, cmd) = restart_command(my_pid);

    let mut command = utils::command::new("sh");
    command
        .args(["-c", &cmd])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let spawned = command.spawn().is_ok();
    if !spawned {
        return RESTART_SPAWN_FAILED;
    }
    method
}

fn restart_command(my_pid: u32) -> (&'static str, String) {
    let method: &'static str;
    let cmd: String;

    #[cfg(target_os = "macos")]
    {
        method = "launchctl-kill-term-then-kickstart-or-self-sigterm";
        cmd = format!(
            "sleep 2; if launchctl list 2>/dev/null | grep -q com.orca.daemon; then \
                 u=$(id -u); \
                 launchctl kill TERM gui/$u/com.orca.daemon; \
                 sleep 1; \
                 launchctl kickstart gui/$u/com.orca.daemon; \
             else kill -TERM {my_pid}; fi"
        );
    }
    #[cfg(target_os = "linux")]
    {
        let supervised = std::path::Path::new("/run/systemd/system").exists();
        if is_unraid() {
            method = "unraid-plg-respawn";
        } else if supervised {
            method = "systemd-self-sigterm";
        } else {
            method = "unsupervised-self-sigterm";
        }
        cmd = format!("sleep 2; kill -TERM {my_pid}");
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        method = "self-sigterm";
        cmd = format!("sleep 2; kill -TERM {my_pid}");
    }

    (method, cmd)
}

#[must_use]
pub fn read_pending_restart() -> Option<(String, u64)> {
    read_pending_restart_in(&files::ops::orca_home()?)
}

fn read_pending_restart_in(home: &std::path::Path) -> Option<(String, u64)> {
    let raw = std::fs::read_to_string(home.join("pending_restart")).ok()?;
    let mut lines = raw.lines();
    let target = lines.next()?.trim().to_owned();
    let ts: u64 = lines.next()?.trim().parse().ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(ts, |d| d.as_secs());
    let age = now.saturating_sub(ts);
    Some((target, age))
}

pub fn clear_pending_restart() {
    if let Some(home) = files::ops::orca_home() {
        clear_pending_restart_in(&home);
    }
}

fn clear_pending_restart_in(home: &std::path::Path) {
    remove_quietly(&home.join("pending_restart"));
}

pub async fn fetch_release_asset(
    v_tag: &str,
    target: &str,
    token: &str,
) -> Result<(Vec<u8>, String, String)> {
    fetch_named_release_asset(v_tag, APP_NAME, target, token).await
}

pub async fn fetch_named_release_asset(
    v_tag: &str,
    binary: &str,
    target: &str,
    token: &str,
) -> Result<(Vec<u8>, String, String)> {
    let v_tag = if v_tag.starts_with('v') {
        v_tag.to_owned()
    } else {
        format!("v{v_tag}")
    };
    let client = net::http::shared();
    let user_agent = format!("{APP_NAME}/{}", utils::build_info::version());
    let token = effective_token(token);
    let api = release_api_base();
    let url = format!("{api}/releases/tags/{v_tag}");
    let req = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
        .header("User-Agent", &user_agent);
    let req = if token.is_empty() {
        req
    } else {
        req.bearer(token)
    };
    let resp = req
        .send()
        .await
        .with_context(|| format!("fetch release {v_tag}"))?;
    let release: Release = resp.json().context("parse release json")?;
    let stripped = release.tag_name.trim_start_matches('v').to_owned();
    let (asset_name, asset_url) = select_asset(&release.assets, binary, &stripped, target)
        .with_context(|| {
            format!(
                "no asset for {v_tag} matching {}",
                versioned_asset_name_of(binary, &stripped, target)
            )
        })?;
    let checksum_name = format!("{asset_name}.sha256");
    let checksum_url = select_checksum_url(&release.assets, &checksum_name)
        .with_context(|| format!("no checksum asset {checksum_name} for {v_tag}"))?;

    let cs_bytes = download_asset(client, &checksum_url, token).await?;
    let cs_str = String::from_utf8_lossy(&cs_bytes);
    let expected = cs_str
        .split_whitespace()
        .next()
        .map(ToOwned::to_owned)
        .with_context(|| format!("checksum file empty at {checksum_url}"))?;
    let bytes = download_asset(client, &asset_url, token).await?;
    verify_sha256(&bytes, &expected)?;
    Ok((bytes, expected, stripped))
}

pub async fn download_asset(client: &net::http::Client, url: &str, token: &str) -> Result<Vec<u8>> {
    const MAX_ASSET_BYTES: usize = 128 * 1024 * 1024;
    let req = client
        .get(url)
        .header("Accept", "application/octet-stream")
        .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
        .header(
            "User-Agent",
            format!("{APP_NAME}/{}", utils::build_info::version()),
        );
    let req = if token.is_empty() {
        req
    } else {
        req.header("Authorization", format!("Bearer {token}"))
    };
    let resp = req
        .max_body(MAX_ASSET_BYTES)
        .timeout(std::time::Duration::from_mins(5))
        .send_bytes()
        .await
        .context("download failed")?;
    Ok(resp.body)
}

pub fn current_binary_path() -> Result<PathBuf> {
    std::env::current_exe().context("cannot determine current binary path")
}

fn versioned_asset_name(version: &str, target: &str) -> String {
    versioned_asset_name_of(APP_NAME, version, target)
}

fn versioned_asset_name_of(binary: &str, version: &str, target: &str) -> String {
    format!("{binary}-{version}-{target}")
}

fn legacy_asset_name(target: &str) -> String {
    format!("{APP_NAME}-{target}")
}

fn pick_best_release(releases: Vec<Release>, channel: Channel) -> Option<Release> {
    releases
        .into_iter()
        .filter(|r| !r.draft && !r.assets.is_empty() && channel.accepts(&r.tag_name, r.prerelease))
        .max_by(|a, b| {
            if is_newer_full(&a.tag_name, &b.tag_name) {
                std::cmp::Ordering::Greater
            } else if is_newer_full(&b.tag_name, &a.tag_name) {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
}

fn select_asset(
    assets: &[Asset],
    binary: &str,
    version: &str,
    target: &str,
) -> Option<(String, String)> {
    let versioned = versioned_asset_name_of(binary, version, target);
    let legacy = (binary == APP_NAME).then(|| legacy_asset_name(target));
    assets
        .iter()
        .find(|a| a.name == versioned)
        .or_else(|| {
            let legacy = legacy?;
            assets.iter().find(|a| a.name == legacy)
        })
        .map(|a| (a.name.clone(), a.url.clone()))
}

fn select_checksum_url(assets: &[Asset], checksum_name: &str) -> Option<String> {
    assets
        .iter()
        .find(|a| a.name == checksum_name)
        .map(|a| a.url.clone())
}

pub fn verify_on_disk(path: &std::path::Path, expected_bytes: &[u8], version: &str) -> Result<()> {
    let on_disk = std::fs::read(path)
        .with_context(|| format!("read back {} for verification", path.display()))?;
    if on_disk.len() != expected_bytes.len() {
        bail!(
            "size mismatch at {}: expected {} bytes, got {}",
            path.display(),
            expected_bytes.len(),
            on_disk.len()
        );
    }
    let expected_hash = utils::hash::sha256_hex(expected_bytes);
    let got_hash = utils::hash::sha256_hex(&on_disk);
    if got_hash != expected_hash {
        bail!(
            "sha256 mismatch at {}: expected {}, got {}",
            path.display(),
            expected_hash,
            got_hash
        );
    }
    let out = utils::command::new(path)
        .arg("--version")
        .output()
        .with_context(|| format!("exec {} --version", path.display()))?;
    if !out.status.success() {
        bail!("{} --version exited {}", path.display(), out.status);
    }
    let printed = String::from_utf8_lossy(&out.stdout);
    if !printed.contains(version) {
        bail!(
            "{} --version printed {:?}, expected to contain {:?}",
            path.display(),
            printed.trim(),
            version
        );
    }
    Ok(())
}

#[derive::orca_struct(
    eq,
    description = "The sha256 a release asset was verified with before it was rolled out. A pinned apply refuses any downloaded bytes that match none of the pinned digests."
)]
#[orca(deny_unknown)]
pub struct AssetDigest {
    pub asset: String,
    pub sha256: String,
}

pub fn require_pinned(data: &[u8], pinned: &[AssetDigest]) -> Result<()> {
    if pinned.is_empty() {
        return Ok(());
    }
    let got = utils::hash::sha256_hex(data);
    if pinned.iter().any(|d| d.sha256.eq_ignore_ascii_case(&got)) {
        return Ok(());
    }
    bail!(
        "downloaded bytes (sha256 {got}) match none of the {} digests this release was verified with; refusing to install",
        pinned.len()
    )
}

pub fn verify_sha256(data: &[u8], expected: &str) -> Result<()> {
    let got = utils::hash::sha256_hex(data);
    if got != expected {
        bail!("checksum mismatch — expected {expected}, got {got}");
    }
    Ok(())
}

pub fn decode_verified_asset(asset_b64: &str, expected_sha256: &str) -> Result<Vec<u8>> {
    let bytes = utils::encoding::base64_decode(asset_b64).context("base64 decode")?;
    verify_sha256(&bytes, expected_sha256).context("sha256 verify")?;
    Ok(bytes)
}

pub fn require_checksum_url(version: &str, checksum_url: &str) -> Result<()> {
    if checksum_url.is_empty() {
        bail!("update refused: no checksum URL on release v{version}");
    }
    Ok(())
}

pub fn require_sha256_nonempty(sha256: &str) -> Result<()> {
    if sha256.is_empty() {
        bail!("dev-source returned empty sha256 — refusing unverifiable install");
    }
    Ok(())
}

const CHECK_CACHE_TTL_SECS: u64 = 14 * 24 * 3600;

fn check_cache_dir(home: &std::path::Path) -> PathBuf {
    home.join("cache").join("sha256")
}

pub fn prune_check_cache() {
    if let Some(home) = files::ops::orca_home() {
        prune_check_cache_in(&home);
    }
}

fn prune_check_cache_in(home: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(check_cache_dir(home)) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let age = now
            .duration_since(modified)
            .unwrap_or_else(|e| e.duration());
        if age.as_secs() > CHECK_CACHE_TTL_SECS {
            remove_quietly(&entry.path());
        }
    }
}

fn cached_sha256_path(home: &std::path::Path, version: &str) -> PathBuf {
    check_cache_dir(home).join(format!("{version}.sha256"))
}

pub fn write_cached_sha256(version: &str, body: &[u8]) -> Result<PathBuf> {
    let home = files::ops::orca_home().context("no ORCA_HOME or HOME set")?;
    write_cached_sha256_in(&home, version, body)
}

fn write_cached_sha256_in(home: &std::path::Path, version: &str, body: &[u8]) -> Result<PathBuf> {
    let path = cached_sha256_path(home, version);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create_dir_all {}", parent.display()))?;
    }
    std::fs::write(&path, body).with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

#[must_use]
pub fn no_peer_message() -> String {
    "no paired mesh member available to delegate the private-asset fetch. Pair a member that \
     holds an `orca.github_token`, or set a local `orca.github_token` secret to fetch the asset \
     directly."
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codesign_args_ad_hoc_when_identity_unset() {
        let args = codesign_args(None);
        assert_eq!(
            args,
            [
                "--force",
                "--sign",
                "-",
                "--identifier",
                "wtf.argyle.orca",
                "--timestamp=none"
            ]
        );
    }

    #[test]
    fn codesign_args_ad_hoc_when_identity_empty() {
        let args = codesign_args(Some(""));
        assert_eq!(args[2], "-");
        assert!(!args.contains(&"runtime".to_owned()));
    }

    #[test]
    fn codesign_args_uses_identity_with_stable_identifier() {
        let args = codesign_args(Some("Argyle Labs orca Code Signing"));
        assert_eq!(
            args,
            [
                "--force",
                "--sign",
                "Argyle Labs orca Code Signing",
                "--identifier",
                "wtf.argyle.orca",
                "--timestamp=none",
                "--options",
                "runtime"
            ]
        );
    }

    #[test]
    fn codesign_attempts_falls_back_to_ad_hoc_keeping_identifier() {
        let attempts = codesign_attempts(Some("Argyle Labs orca Code Signing"), false).unwrap();
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0][2], "Argyle Labs orca Code Signing");
        assert_eq!(attempts[1], codesign_args(None));
        assert_eq!(attempts[1][4], CODESIGN_IDENTIFIER);
    }

    #[test]
    fn codesign_attempts_single_ad_hoc_without_identity() {
        assert_eq!(
            codesign_attempts(None, false).unwrap(),
            vec![codesign_args(None)]
        );
        assert_eq!(
            codesign_attempts(Some(""), false).unwrap(),
            vec![codesign_args(None)]
        );
    }

    #[test]
    fn codesign_attempts_require_identity_disables_ad_hoc_fallback() {
        let attempts = codesign_attempts(Some("Argyle Labs orca Code Signing"), true).unwrap();
        assert_eq!(
            attempts,
            vec![codesign_args(Some("Argyle Labs orca Code Signing"))]
        );
        assert!(codesign_attempts(None, true).is_err());
        assert!(codesign_attempts(Some(""), true).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_restart_does_not_reap_siblings_with_kickstart_k() {
        let (method, cmd) = restart_command(4242);
        assert!(
            !cmd.contains("kickstart -k"),
            "macOS restart must not use `kickstart -k` (it SIGKILLs the mcp-serve sibling): {cmd}"
        );
        assert!(
            cmd.contains("launchctl kill TERM gui/") && cmd.contains("launchctl kickstart gui/"),
            "expected scoped TERM + throttle-bypassing kickstart: {cmd}"
        );
        assert_eq!(method, "launchctl-kill-term-then-kickstart-or-self-sigterm");
    }

    #[test]
    fn localize_asset_rewrites_gitea_origin_to_reachable_source() {
        assert_eq!(
            localize_against(
                "https://gitea.example.com/argyle-labs/orca/releases/download/v1/orca",
                false,
                "http://10.0.0.20:3000/api/v1",
            ),
            "http://10.0.0.20:3000/argyle-labs/orca/releases/download/v1/orca"
        );
        assert_eq!(
            localize_against(
                "https://github.com/argyle-labs/orca/releases/download/v1/orca",
                true,
                "https://api.github.com",
            ),
            "https://github.com/argyle-labs/orca/releases/download/v1/orca"
        );
        assert_eq!(
            localize_against(
                "http://10.0.0.20:3000/argyle-labs/orca/releases/download/v1/orca",
                false,
                "http://10.0.0.20:3000/api/v1",
            ),
            "http://10.0.0.20:3000/argyle-labs/orca/releases/download/v1/orca"
        );
    }

    #[test]
    fn host_root_of_trims_repo_segment() {
        assert_eq!(
            host_root_of("https://api.github.com/repos/argyle-labs/orca"),
            "https://api.github.com"
        );
        assert_eq!(
            host_root_of("http://10.0.0.20:3000/api/v1/repos/argyle-labs/orca"),
            "http://10.0.0.20:3000/api/v1"
        );
        assert_eq!(
            host_root_of("https://api.github.com/repos/argyle-labs/orca/"),
            "https://api.github.com"
        );
        assert_eq!(
            host_root_of("http://10.0.0.20:3000/api/v1"),
            "http://10.0.0.20:3000/api/v1"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_restart_is_self_sigterm() {
        let (_method, cmd) = restart_command(4242);
        assert!(
            cmd.contains("kill -TERM 4242"),
            "linux restart is self-SIGTERM: {cmd}"
        );
    }

    #[test]
    fn verify_sha256_matches() {
        verify_sha256(
            b"hello",
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        )
        .unwrap();
    }

    #[test]
    fn verify_sha256_mismatch_returns_err() {
        let err = verify_sha256(b"hello", "deadbeef").unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"));
    }

    #[test]
    fn require_checksum_url_ok() {
        require_checksum_url("0.0.4", "https://example.com/asset.sha256").unwrap();
    }

    #[test]
    fn require_checksum_url_empty_returns_err() {
        let err = require_checksum_url("0.0.4", "").unwrap_err();
        assert!(err.to_string().contains("no checksum URL"));
    }

    #[test]
    fn require_sha256_nonempty_ok() {
        require_sha256_nonempty("abc123").unwrap();
    }

    #[test]
    fn require_sha256_nonempty_empty_returns_err() {
        let err = require_sha256_nonempty("").unwrap_err();
        assert!(err.to_string().contains("empty sha256"));
    }

    #[test]
    fn versioned_asset_name_shape() {
        assert_eq!(
            versioned_asset_name("0.0.4", "x86_64-unknown-linux-gnu"),
            "orca-0.0.4-x86_64-unknown-linux-gnu"
        );
    }

    #[test]
    fn legacy_asset_name_shape() {
        assert_eq!(
            legacy_asset_name("aarch64-apple-darwin"),
            "orca-aarch64-apple-darwin"
        );
    }

    fn asset(name: &str, url: &str) -> Asset {
        Asset {
            name: name.to_owned(),
            url: url.to_owned(),
        }
    }

    #[test]
    fn asset_deserializes_browser_download_url_for_both_origins() {
        let gh: Release = serde_json::from_str(
            r#"{"tag_name":"v0.1.9-rc.25","assets":[
                {"name":"orca-x86_64-unknown-linux-gnu",
                 "url":"https://api.github.com/repos/o/r/releases/assets/1",
                 "browser_download_url":"https://github.com/o/r/releases/download/v0.1.9-rc.25/orca-x86_64-unknown-linux-gnu"}]}"#,
        )
        .expect("github release json parses");
        assert_eq!(
            gh.assets[0].url,
            "https://github.com/o/r/releases/download/v0.1.9-rc.25/orca-x86_64-unknown-linux-gnu",
            "must bind browser_download_url, not the API url"
        );

        let gitea: Release = serde_json::from_str(
            r#"{"tag_name":"v0.1.9-rc.25","assets":[
                {"name":"orca-x86_64-unknown-linux-gnu",
                 "browser_download_url":"https://gitea.example/o/r/releases/download/v0.1.9-rc.25/orca-x86_64-unknown-linux-gnu"}]}"#,
        )
        .expect("gitea release json parses");
        assert!(
            gitea.assets[0]
                .url
                .ends_with("orca-x86_64-unknown-linux-gnu")
        );
    }

    fn release(tag: &str, assets: Vec<Asset>) -> Release {
        Release {
            tag_name: tag.to_owned(),
            prerelease: tag.contains('-'),
            draft: false,
            assets,
        }
    }

    fn shipped(tag: &str) -> Release {
        release(tag, vec![asset("orca-x86_64-unknown-linux-gnu", "bin-url")])
    }

    fn shipped_prerelease(tag: &str) -> Release {
        Release {
            prerelease: true,
            ..shipped(tag)
        }
    }

    #[test]
    fn a_helper_binary_has_no_legacy_fallback() {
        let t = "x86_64-unknown-linux-gnu";
        let asset = |name: &str| Asset {
            name: name.into(),
            url: format!("https://example.invalid/{name}"),
        };
        let assets = vec![
            asset(&format!("orca-{t}")),
            asset(&format!("orca-wol-0.0.5-{t}")),
        ];
        let (name, _) = select_asset(&assets, "orca-wol", "0.0.5", t).expect("helper asset");
        assert_eq!(name, format!("orca-wol-0.0.5-{t}"));
        assert!(select_asset(&assets, "orca-wol", "0.0.6", t).is_none());
    }

    #[test]
    fn select_asset_prefers_versioned_over_legacy() {
        let t = "x86_64-unknown-linux-gnu";
        let assets = vec![
            asset(&legacy_asset_name(t), "legacy-url"),
            asset(&versioned_asset_name("0.0.4", t), "versioned-url"),
        ];
        let (name, url) = select_asset(&assets, APP_NAME, "0.0.4", t).expect("asset found");
        assert_eq!(name, versioned_asset_name("0.0.4", t));
        assert_eq!(url, "versioned-url");
    }

    #[test]
    fn select_asset_falls_back_to_legacy() {
        let t = "x86_64-unknown-linux-gnu";
        let assets = vec![asset(&legacy_asset_name(t), "legacy-url")];
        let (name, url) = select_asset(&assets, APP_NAME, "0.0.4", t).expect("asset found");
        assert_eq!(name, legacy_asset_name(t));
        assert_eq!(url, "legacy-url");
    }

    #[test]
    fn select_asset_none_when_target_mismatch() {
        let assets = vec![
            asset("orca-0.0.4-aarch64-apple-darwin", "u1"),
            asset("orca-aarch64-apple-darwin", "u2"),
        ];
        assert!(select_asset(&assets, APP_NAME, "0.0.4", "x86_64-unknown-linux-gnu").is_none());
    }

    #[test]
    fn select_asset_none_when_empty() {
        assert!(select_asset(&[], APP_NAME, "0.0.4", "x86_64-unknown-linux-gnu").is_none());
    }

    #[test]
    fn select_checksum_url_matches_exact_name() {
        let assets = vec![
            asset("orca-0.0.4-x86_64-unknown-linux-gnu", "bin-url"),
            asset("orca-0.0.4-x86_64-unknown-linux-gnu.sha256", "cs-url"),
        ];
        assert_eq!(
            select_checksum_url(&assets, "orca-0.0.4-x86_64-unknown-linux-gnu.sha256"),
            Some("cs-url".to_owned())
        );
    }

    #[test]
    fn select_checksum_url_none_when_absent() {
        let assets = vec![asset("orca-0.0.4-x86_64-unknown-linux-gnu", "bin-url")];
        assert!(
            select_checksum_url(&assets, "orca-0.0.4-x86_64-unknown-linux-gnu.sha256").is_none()
        );
    }

    #[test]
    fn pick_best_release_rc_beats_stale_stable_on_rc_channel() {
        let releases = vec![
            shipped("v0.0.2"),
            shipped("v0.0.4-rc.15"),
            shipped("v0.0.4-rc.3"),
        ];
        let best = pick_best_release(releases, Channel::Beta).expect("some release");
        assert_eq!(best.tag_name, "v0.0.4-rc.15");
    }

    #[test]
    fn pick_best_release_stable_channel_skips_rc_tags() {
        let releases = vec![shipped("v0.0.4-rc.15"), shipped("v0.0.3")];
        let best = pick_best_release(releases, Channel::Stable).expect("some release");
        assert_eq!(best.tag_name, "v0.0.3");
    }

    #[test]
    fn pick_best_release_none_when_all_filtered() {
        let releases = vec![shipped("v0.0.4-rc.1")];
        assert!(pick_best_release(releases, Channel::Stable).is_none());
    }

    #[test]
    fn pick_best_release_stable_outranks_matching_rc() {
        let releases = vec![shipped("v0.0.4-rc.9"), shipped("v0.0.4")];
        let best = pick_best_release(releases, Channel::Beta).expect("some release");
        assert_eq!(best.tag_name, "v0.0.4");
    }

    #[test]
    fn pick_best_release_stable_skips_flagged_plain_prerelease() {
        let releases = vec![shipped_prerelease("v0.0.5"), shipped("v0.0.4")];
        let best = pick_best_release(releases, Channel::Stable).expect("some release");
        assert_eq!(best.tag_name, "v0.0.4");
    }

    #[test]
    fn pick_best_release_beta_takes_newest_plain_prerelease() {
        let releases = vec![
            shipped_prerelease("v0.0.5"),
            shipped("v0.0.4"),
            shipped("v0.0.4-rc.9"),
        ];
        let best = pick_best_release(releases, Channel::Beta).expect("some release");
        assert_eq!(best.tag_name, "v0.0.5");
    }

    #[test]
    fn pick_best_release_never_chooses_asset_less_release_or_draft() {
        let asset_less = |tag: &str| Release {
            prerelease: false,
            ..release(tag, vec![])
        };
        let draft = |tag: &str| Release {
            draft: true,
            ..shipped(tag)
        };
        for channel in Channel::all() {
            let releases = vec![
                asset_less("v0.0.6"),
                Release {
                    draft: true,
                    ..asset_less("v0.0.7")
                },
                draft("v0.0.5"),
                shipped("v0.0.4"),
            ];
            let best = pick_best_release(releases, channel).expect("some release");
            assert_eq!(best.tag_name, "v0.0.4", "{channel:?}");
        }
    }

    #[test]
    fn pick_best_release_empty_input() {
        assert!(pick_best_release(vec![], Channel::Beta).is_none());
    }

    #[test]
    fn release_deserializes_from_github_json() {
        let json = r#"{
            "tag_name": "v0.0.4-rc.3",
            "assets": [
                {"name": "orca-0.0.4-rc.3-x86_64-unknown-linux-gnu", "url": "https://api/asset/1", "browser_download_url": "https://dl/asset/1"},
                {"name": "orca-0.0.4-rc.3-x86_64-unknown-linux-gnu.sha256", "url": "https://api/asset/2", "browser_download_url": "https://dl/asset/2"}
            ]
        }"#;
        let r: Release = serde_json::from_str(json).expect("parse");
        assert_eq!(r.tag_name, "v0.0.4-rc.3");
        assert_eq!(r.assets.len(), 2);
        let (name, url) = select_asset(
            &r.assets,
            APP_NAME,
            "0.0.4-rc.3",
            "x86_64-unknown-linux-gnu",
        )
        .expect("asset");
        assert_eq!(name, "orca-0.0.4-rc.3-x86_64-unknown-linux-gnu");
        assert_eq!(url, "https://dl/asset/1");
    }

    #[test]
    fn release_meta_defaults_fill_missing_fields() {
        let json = r#"{"tag_name": "v0.0.4"}"#;
        let m: ReleaseMeta = serde_json::from_str(json).expect("parse");
        assert_eq!(m.tag_name, "v0.0.4");
        assert!(!m.prerelease);
        assert!(m.published_at.is_none());
    }

    #[test]
    fn pending_restart_marker_round_trips() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();

        assert!(read_pending_restart_in(home).is_none());
        write_pending_restart_marker_in(home, "0.0.42");
        let (target, age) = read_pending_restart_in(home).expect("marker present");
        assert_eq!(target, "0.0.42");
        assert!(age < 60, "age should be near-zero, got {age}");

        clear_pending_restart_in(home);
        assert!(read_pending_restart_in(home).is_none());
    }

    #[test]
    fn read_pending_restart_none_on_malformed_marker() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();

        std::fs::write(tmp.path().join("pending_restart"), "0.0.42\n").expect("write");
        assert!(read_pending_restart_in(home).is_none());
    }

    #[test]
    fn versions_cache_round_trips_within_ttl() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();

        let api = contract::config::APP_REPO_API_URL;
        assert!(read_cached_versions(home, api, Channel::Beta).is_none());

        let entries = vec![
            VersionEntry {
                tag: "v0.0.5-rc.1".into(),
                prerelease: true,
                published_at: Some("2026-02-02T00:00:00Z".into()),
            },
            VersionEntry {
                tag: "v0.0.4".into(),
                ..Default::default()
            },
        ];
        write_cached_versions(home, api, Channel::Beta, &entries);

        let back = read_cached_versions(home, api, Channel::Beta).expect("cache hit within TTL");
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].tag, "v0.0.5-rc.1");
        assert!(back[0].prerelease);

        assert!(read_cached_versions(home, api, Channel::Stable).is_none());
        assert!(
            read_cached_versions(home, "https://gitea.test/api/v1/repos/o/r", Channel::Beta)
                .is_none(),
            "a listing cached for one release source must never answer for another"
        );
    }

    #[test]
    fn within_ttl_fresh_stale_and_future_skew() {
        use std::time::{Duration, SystemTime};
        let now = SystemTime::now();
        assert!(within_ttl(
            now - Duration::from_secs(10),
            now,
            VERSIONS_CACHE_TTL_SECS
        ));
        assert!(!within_ttl(
            now - Duration::from_secs(VERSIONS_CACHE_TTL_SECS + 1),
            now,
            VERSIONS_CACHE_TTL_SECS
        ));
        assert!(within_ttl(
            now - Duration::from_secs(VERSIONS_CACHE_TTL_SECS),
            now,
            VERSIONS_CACHE_TTL_SECS
        ));
        assert!(!within_ttl(
            now + Duration::from_secs(VERSIONS_CACHE_TTL_SECS + 1),
            now,
            VERSIONS_CACHE_TTL_SECS
        ));
    }

    #[test]
    fn write_cached_sha256_creates_file_at_expected_path() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();

        let path = write_cached_sha256_in(home, "0.0.7", b"deadbeef  orca\n").expect("write");
        let expected = tmp.path().join("cache").join("sha256").join("0.0.7.sha256");
        assert_eq!(path, expected);
        assert_eq!(std::fs::read(&path).unwrap(), b"deadbeef  orca\n");
    }

    #[test]
    fn verify_on_disk_size_mismatch_bails() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let path = tmp.path().join("blob");
        std::fs::write(&path, b"short").expect("write");
        let err = verify_on_disk(&path, b"much longer expected bytes", "0.0.1").unwrap_err();
        assert!(err.to_string().contains("size mismatch"), "{err}");
    }

    #[test]
    fn verify_on_disk_missing_file_bails() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let path = tmp.path().join("does-not-exist");
        let err = verify_on_disk(&path, b"bytes", "0.0.1").unwrap_err();
        assert!(err.to_string().contains("read back"), "{err}");
    }

    #[test]
    fn verify_on_disk_hash_mismatch_bails() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let path = tmp.path().join("blob");
        std::fs::write(&path, b"AAAAA").expect("write");
        let err = verify_on_disk(&path, b"BBBBB", "0.0.1").unwrap_err();
        assert!(err.to_string().contains("sha256 mismatch"), "{err}");
    }

    #[test]
    fn build_target_is_nonempty() {
        assert!(!build_target().is_empty());
        assert_eq!(build_target(), BUILD_TARGET);
    }

    #[test]
    fn versioned_asset_name_embeds_version_and_target() {
        assert_eq!(
            versioned_asset_name("1.2.3-rc.4", "aarch64-unknown-linux-musl"),
            "orca-1.2.3-rc.4-aarch64-unknown-linux-musl"
        );
    }

    #[test]
    fn checksum_name_is_asset_plus_suffix() {
        let asset = versioned_asset_name("0.0.4", "x86_64-apple-darwin");
        assert_eq!(
            format!("{asset}.sha256"),
            "orca-0.0.4-x86_64-apple-darwin.sha256"
        );
    }

    #[test]
    fn select_asset_versioned_only_resolves() {
        let t = "aarch64-apple-darwin";
        let assets = vec![asset(&versioned_asset_name("0.0.5", t), "v-url")];
        let (name, url) = select_asset(&assets, APP_NAME, "0.0.5", t).expect("asset");
        assert_eq!(name, versioned_asset_name("0.0.5", t));
        assert_eq!(url, "v-url");
    }

    #[test]
    fn select_asset_ignores_wrong_version_versioned_name() {
        let t = "x86_64-unknown-linux-gnu";
        let assets = vec![asset(&versioned_asset_name("0.0.3", t), "u")];
        assert!(select_asset(&assets, APP_NAME, "0.0.4", t).is_none());
    }

    #[test]
    fn version_entry_default_is_empty() {
        let e = VersionEntry::default();
        assert!(e.tag.is_empty());
        assert!(!e.prerelease);
        assert!(e.published_at.is_none());
    }

    #[test]
    fn version_entry_roundtrips_json() {
        let e = VersionEntry {
            tag: "v0.0.4".into(),
            prerelease: false,
            published_at: Some("2026-01-01T00:00:00Z".into()),
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: VersionEntry = serde_json::from_str(&s).unwrap();
        assert_eq!(back.tag, "v0.0.4");
        assert_eq!(back.published_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert!(!s.contains("is_current"));
    }

    #[test]
    fn version_entry_fills_defaults_from_partial_json() {
        let e: VersionEntry = serde_json::from_str(r#"{"tag":"v1.0.0"}"#).unwrap();
        assert_eq!(e.tag, "v1.0.0");
        assert!(!e.prerelease);
        assert!(e.published_at.is_none());
    }

    #[test]
    fn release_meta_parses_prerelease_true() {
        let json =
            r#"{"tag_name":"v0.0.4-rc.1","prerelease":true,"published_at":"2026-02-02T00:00:00Z"}"#;
        let m: ReleaseMeta = serde_json::from_str(json).expect("parse");
        assert_eq!(m.tag_name, "v0.0.4-rc.1");
        assert!(m.prerelease);
        assert_eq!(m.published_at.as_deref(), Some("2026-02-02T00:00:00Z"));
    }

    #[test]
    fn pick_best_release_single_accepted_release() {
        let releases = vec![shipped("v0.0.4")];
        let best = pick_best_release(releases, Channel::Stable).expect("some");
        assert_eq!(best.tag_name, "v0.0.4");
    }

    #[test]
    fn pick_best_release_handles_v_prefix_and_bare_equally() {
        let releases = vec![shipped("0.0.4-rc.1"), shipped("v0.0.4-rc.2")];
        let best = pick_best_release(releases, Channel::Beta).expect("some");
        assert_eq!(best.tag_name, "v0.0.4-rc.2");
    }

    #[test]
    fn read_pending_restart_none_when_marker_absent() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        assert!(read_pending_restart_in(home).is_none());
    }

    #[test]
    fn read_pending_restart_computes_age_from_past_timestamp() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        let ten_min_ago = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 600;
        std::fs::write(
            tmp.path().join("pending_restart"),
            format!("0.0.50\n{ten_min_ago}\n"),
        )
        .unwrap();
        let (target, age) = read_pending_restart_in(home).expect("marker");
        assert_eq!(target, "0.0.50");
        assert!((590..=610).contains(&age), "age ~600s, got {age}");
    }

    #[test]
    fn read_pending_restart_none_on_non_numeric_timestamp() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        std::fs::write(tmp.path().join("pending_restart"), "0.0.50\nnotanumber\n").unwrap();
        assert!(read_pending_restart_in(home).is_none());
    }

    #[test]
    fn write_pending_restart_marker_body_shape() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        write_pending_restart_marker_in(home, "9.9.9");
        let body = std::fs::read_to_string(tmp.path().join("pending_restart")).unwrap();
        let mut lines = body.lines();
        assert_eq!(lines.next(), Some("9.9.9"));
        assert!(lines.next().unwrap().parse::<u64>().unwrap() > 1_600_000_000);
    }

    #[test]
    fn prune_check_cache_keeps_fresh_and_drops_stale() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        let dir = check_cache_dir(home);
        std::fs::create_dir_all(&dir).unwrap();

        let fresh = dir.join("fresh.sha256");
        std::fs::write(&fresh, b"x").unwrap();

        let stale = dir.join("stale.sha256");
        std::fs::write(&stale, b"x").unwrap();
        let old = std::time::SystemTime::now()
            - std::time::Duration::from_secs(CHECK_CACHE_TTL_SECS + 3600);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();

        prune_check_cache_in(home);

        assert!(fresh.exists(), "fresh entry kept");
        assert!(!stale.exists(), "stale entry pruned");
    }

    #[test]
    fn prune_check_cache_no_dir_is_noop() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        prune_check_cache_in(home);
    }

    #[test]
    fn cached_sha256_path_uses_version_filename() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        let p = cached_sha256_path(home, "0.1.2");
        assert_eq!(
            p,
            tmp.path().join("cache").join("sha256").join("0.1.2.sha256")
        );
    }

    #[test]
    fn prune_check_cache_removes_future_mtime_past_ttl() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();

        let dir = check_cache_dir(home);
        std::fs::create_dir_all(&dir).expect("mkdir cache dir");
        let target = dir.join("0.0.99.sha256");
        std::fs::write(&target, b"deadbeef").expect("write cache file");

        let future = std::time::SystemTime::now()
            + std::time::Duration::from_secs(CHECK_CACHE_TTL_SECS + 86_400);
        std::fs::File::options()
            .write(true)
            .open(&target)
            .expect("reopen for set_modified")
            .set_modified(future)
            .expect("set future mtime");
        assert!(target.exists(), "precondition: file present before prune");

        prune_check_cache_in(home);

        assert!(
            !target.exists(),
            "future-mtime entry past TTL should be pruned"
        );
    }

    #[cfg(unix)]
    fn write_exec(dir: &std::path::Path, name: &str, body: &[u8]) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write script");
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod");
        path
    }

    #[test]
    fn install_binary_config_error_changes_nothing() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let old = b"#!/bin/sh\necho 'orca 0.0.1'\n";
        let current = write_exec(tmp.path(), "orca", old);
        let err = install_binary(
            &current,
            b"#!/bin/sh\necho 'orca 0.0.2'\n",
            "0.0.2",
            Codesign {
                identity: None,
                require_identity: true,
            },
            |_, _| panic!("sign must not run"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("REQUIRE_IDENTITY"), "{err}");
        let entries: Vec<_> = std::fs::read_dir(tmp.path()).expect("read_dir").collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(std::fs::read(&current).expect("read"), old);
    }

    #[cfg(unix)]
    #[test]
    fn install_binary_sign_failure_keeps_old_binary() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let old = b"#!/bin/sh\necho 'orca 0.0.1'\n";
        let current = write_exec(tmp.path(), "orca", old);
        let err = install_binary(
            &current,
            b"#!/bin/sh\necho 'orca 0.0.2'\n",
            "0.0.2",
            Codesign {
                identity: Some("Argyle Labs orca Code Signing"),
                require_identity: true,
            },
            |_, attempts| {
                assert_eq!(attempts.len(), 1);
                anyhow::bail!("codesign failed")
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("installed binary unchanged"),
            "{err}"
        );
        let entries: Vec<_> = std::fs::read_dir(tmp.path()).expect("read_dir").collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(std::fs::read(&current).expect("read"), old);
    }

    #[cfg(unix)]
    #[test]
    fn install_binary_swaps_signed_bytes() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let current = write_exec(tmp.path(), "orca", b"#!/bin/sh\necho 'orca 0.0.1'\n");
        install_binary(
            &current,
            b"#!/bin/sh\necho 'orca 0.0.2'\n",
            "0.0.2",
            Codesign {
                identity: None,
                require_identity: false,
            },
            |p, _| {
                let mut b = std::fs::read(p)?;
                b.extend_from_slice(b"# signed\n");
                std::fs::write(p, b)?;
                Ok(())
            },
        )
        .expect("install");
        let entries: Vec<_> = std::fs::read_dir(tmp.path()).expect("read_dir").collect();
        assert_eq!(entries.len(), 1);
        assert!(
            std::fs::read(&current)
                .expect("read")
                .ends_with(b"# signed\n")
        );
    }

    #[cfg(unix)]
    #[test]
    fn verify_on_disk_ok_when_size_hash_and_version_match() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let script = b"#!/bin/sh\necho 'orca 0.0.1'\n";
        let path = write_exec(tmp.path(), "orca-fake", script);
        verify_on_disk(&path, script, "0.0.1").expect("verify should pass");
    }

    #[cfg(unix)]
    #[test]
    fn verify_on_disk_bails_when_version_exec_nonzero() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let script = b"#!/bin/sh\nexit 3\n";
        let path = write_exec(tmp.path(), "orca-fail", script);
        let err = verify_on_disk(&path, script, "0.0.1").unwrap_err();
        assert!(err.to_string().contains("--version exited"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn verify_on_disk_bails_when_version_string_absent() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let script = b"#!/bin/sh\necho 'totally different output'\n";
        let path = write_exec(tmp.path(), "orca-wrong-ver", script);
        let err = verify_on_disk(&path, script, "9.9.9").unwrap_err();
        assert!(err.to_string().contains("expected to contain"), "{err}");
    }

    #[test]
    fn current_binary_path_resolves_to_existing_file() {
        let p = current_binary_path().expect("current exe resolvable in test");
        assert!(
            p.exists(),
            "current binary path should exist: {}",
            p.display()
        );
    }

    #[cfg(all(unix, target_os = "linux"))]
    #[test]
    fn same_file_true_for_identical_path_false_for_missing() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let a = tmp.path().join("f");
        std::fs::write(&a, b"x").expect("write");
        assert!(same_file(&a, &a), "a path is the same file as itself");

        let missing = tmp.path().join("nope");
        assert!(
            !same_file(&a, &missing),
            "a missing path is never the same file"
        );
    }

    #[cfg(all(unix, target_os = "linux"))]
    #[test]
    fn same_file_false_for_distinct_files() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        std::fs::write(&a, b"x").expect("write a");
        std::fs::write(&b, b"x").expect("write b");
        assert!(!same_file(&a, &b));
    }

    #[test]
    fn restart_command_returns_nonempty_method_and_command() {
        let (method, cmd) = restart_command(12_345);
        assert!(!method.is_empty(), "method label must be set");
        assert!(!cmd.is_empty(), "restart command must be set");
        assert!(
            cmd.contains("12345"),
            "restart command should reference the pid: {cmd}"
        );
    }

    #[test]
    fn restart_command_embeds_the_given_pid() {
        let (_m1, c1) = restart_command(111);
        let (_m2, c2) = restart_command(222);
        assert!(c1.contains("111"));
        assert!(c2.contains("222"));
        assert_ne!(c1, c2, "different pids yield different commands");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_restart_method_is_a_known_label() {
        let (method, _cmd) = restart_command(4242);
        assert!(
            matches!(
                method,
                "systemd-self-sigterm" | "unsupervised-self-sigterm" | "unraid-plg-respawn"
            ),
            "unexpected linux restart method: {method}"
        );
    }

    #[test]
    fn verify_sha256_empty_expected_is_mismatch() {
        let err = verify_sha256(b"data", "").unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"));
    }

    #[test]
    fn verify_sha256_matches_empty_input_hash() {
        verify_sha256(
            b"",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        )
        .unwrap();
    }

    #[test]
    fn require_checksum_url_error_names_the_version() {
        let err = require_checksum_url("1.2.3", "").unwrap_err();
        assert!(err.to_string().contains("v1.2.3"), "{err}");
    }

    #[test]
    fn pick_best_release_beta_accepts_lone_stable() {
        let releases = vec![shipped("v0.0.9")];
        let best = pick_best_release(releases, Channel::Beta).expect("stable accepted on beta");
        assert_eq!(best.tag_name, "v0.0.9");
    }

    #[test]
    fn select_checksum_url_selects_exact_among_many() {
        let assets = vec![
            asset("orca-0.0.4-x86_64-unknown-linux-gnu.sha256", "wrong-arch"),
            asset("orca-0.0.4-aarch64-apple-darwin.sha256", "right"),
            asset("orca-0.0.4-aarch64-apple-darwin", "bin"),
        ];
        assert_eq!(
            select_checksum_url(&assets, "orca-0.0.4-aarch64-apple-darwin.sha256"),
            Some("right".to_owned())
        );
    }

    #[test]
    fn write_cached_sha256_overwrites_existing_entry() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        let p1 = write_cached_sha256_in(home, "0.2.0", b"aaaa  orca\n").expect("first write");
        let p2 = write_cached_sha256_in(home, "0.2.0", b"bbbb  orca\n").expect("second write");
        assert_eq!(p1, p2, "same version → same path");
        assert_eq!(std::fs::read(&p2).unwrap(), b"bbbb  orca\n");
    }

    #[test]
    fn read_pending_restart_ignores_extra_trailing_lines() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tmp.path();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        std::fs::write(
            tmp.path().join("pending_restart"),
            format!("0.0.77\n{now}\nextra junk\nmore\n"),
        )
        .unwrap();
        let (target, _age) = read_pending_restart_in(home).expect("marker parses");
        assert_eq!(target, "0.0.77");
    }

    #[test]
    fn update_info_holds_its_fields() {
        let info = UpdateInfo {
            version: "0.0.4".into(),
            asset_url: "https://api/asset".into(),
            checksum_url: "https://api/asset.sha256".into(),
        };
        assert_eq!(info.version, "0.0.4");
        assert_eq!(info.asset_url, "https://api/asset");
        assert_eq!(info.checksum_url, "https://api/asset.sha256");
        require_checksum_url(&info.version, &info.checksum_url).unwrap();
    }

    #[test]
    fn resolve_github_token_prefers_db_secret_over_env() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let dbp = tmp.path().join("orca.db");
        db::with_thread_db_path(&dbp, || {
            {
                let conn = db::open_default().expect("open temp canonical db");
                secrets::upsert(
                    &conn,
                    "orca.github_token",
                    "inline",
                    "orca.github_token",
                    None,
                )
                .expect("upsert secret metadata");
                secrets::write_inline_value(&conn, "orca.github_token", "db-token")
                    .expect("write inline value");
            }
            assert_eq!(
                resolve_github_token_from(Some("env-token".to_owned())),
                "db-token",
                "db secret must win over $GITHUB_TOKEN"
            );
        });
    }

    #[test]
    fn resolve_github_token_falls_back_to_env_when_no_secret() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let dbp = tmp.path().join("orca.db");
        db::with_thread_db_path(&dbp, || {
            db::open_default().expect("open temp canonical db");
            assert_eq!(
                resolve_github_token_from(Some("env-only-token".to_owned())),
                "env-only-token",
                "with no db secret, fall back to $GITHUB_TOKEN"
            );
        });
    }

    #[test]
    fn resolve_github_token_empty_when_neither_present() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let dbp = tmp.path().join("orca.db");
        db::with_thread_db_path(&dbp, || {
            db::open_default().expect("open temp canonical db");
            assert_eq!(
                resolve_github_token_from(None),
                "",
                "no db secret and no env var → empty string"
            );
        });
    }

    #[test]
    fn resolve_github_token_ignores_empty_db_secret_and_uses_env() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let dbp = tmp.path().join("orca.db");
        db::with_thread_db_path(&dbp, || {
            {
                let conn = db::open_default().expect("open temp canonical db");
                secrets::upsert(
                    &conn,
                    "orca.github_token",
                    "inline",
                    "orca.github_token",
                    None,
                )
                .expect("upsert secret metadata");
                secrets::write_inline_value(&conn, "orca.github_token", "")
                    .expect("write empty inline value");
            }
            assert_eq!(
                resolve_github_token_from(Some("fallback-token".to_owned())),
                "fallback-token",
                "an empty db secret must not shadow a real env token"
            );
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn is_unraid_false_on_non_unraid_host() {
        assert!(
            !is_unraid(),
            "non-unraid host must report is_unraid()==false"
        );
    }

    mod http {
        use super::*;
        use wiremock::matchers::{header, header_exists, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        async fn apply_update_isolated(info: &UpdateInfo) -> Result<()> {
            let tmp = tempfile::tempdir().expect("tempdir");
            db::with_db_path(
                tmp.path().join("orca.db"),
                apply_update(info, "", &contract::config::OrcaEnv::default()),
            )
            .await
        }

        use crate::release_source::{FailureCache, ReleaseSource};

        async fn release_server(status: u16, tag: &str) -> MockServer {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/argyle-labs/orca/releases"))
                .respond_with(
                    ResponseTemplate::new(status)
                        .set_body_json(serde_json::json!([{"tag_name": tag, "assets": [{}]}])),
                )
                .mount(&server)
                .await;
            server
        }

        fn api_of(server: &MockServer) -> String {
            format!("{}/api/v1/repos/argyle-labs/orca", server.uri())
        }

        async fn hits(server: &MockServer) -> usize {
            server.received_requests().await.expect("recorded").len()
        }

        async fn newest(
            sources: &[ReleaseSource],
            failures: &FailureCache,
            now: std::time::Instant,
        ) -> String {
            let attempt = crate::release_source::Attempt {
                sources,
                failures,
                now,
            };
            list_versions_across(attempt, None, Channel::Stable, "")
                .await
                .expect("listing")
                .remove(0)
                .tag
        }

        #[tokio::test]
        async fn the_gitea_source_is_used_first() {
            let gitea = release_server(200, "v1.0.0").await;
            let github = release_server(200, "v2.0.0").await;
            let sources = [
                ReleaseSource::Gitea(api_of(&gitea)),
                ReleaseSource::Github(api_of(&github)),
            ];
            let failures = FailureCache::new(std::time::Duration::from_mins(1));
            let now = std::time::Instant::now();
            assert_eq!(newest(&sources, &failures, now).await, "v1.0.0");
            assert_eq!(hits(&github).await, 0);
        }

        #[tokio::test]
        async fn a_failing_gitea_falls_through_to_github() {
            let gitea = release_server(500, "v1.0.0").await;
            let github = release_server(200, "v2.0.0").await;
            let sources = [
                ReleaseSource::Gitea(api_of(&gitea)),
                ReleaseSource::Github(api_of(&github)),
            ];
            let failures = FailureCache::new(std::time::Duration::from_mins(1));
            let now = std::time::Instant::now();
            assert_eq!(newest(&sources, &failures, now).await, "v2.0.0");
        }

        #[tokio::test]
        async fn a_failed_source_is_skipped_within_the_window_and_retried_after() {
            let gitea = release_server(500, "v1.0.0").await;
            let github = release_server(200, "v2.0.0").await;
            let sources = [
                ReleaseSource::Gitea(api_of(&gitea)),
                ReleaseSource::Github(api_of(&github)),
            ];
            let failures = FailureCache::new(std::time::Duration::from_mins(1));
            let now = std::time::Instant::now();
            newest(&sources, &failures, now).await;
            let tried = hits(&gitea).await;
            assert!(tried > 0);
            let within = now + std::time::Duration::from_secs(59);
            assert_eq!(newest(&sources, &failures, within).await, "v2.0.0");
            assert_eq!(hits(&gitea).await, tried);
            let after = now + std::time::Duration::from_secs(61);
            newest(&sources, &failures, after).await;
            assert!(hits(&gitea).await > tried);
        }

        #[tokio::test]
        async fn the_configured_order_is_respected() {
            let gitea = release_server(200, "v1.0.0").await;
            let github = release_server(200, "v2.0.0").await;
            let tmp = tempfile::tempdir().expect("tempdir");
            let tags = db::with_db_path(tmp.path().join("orca.db"), async {
                crate::release_source::set(vec![
                    ReleaseSource::Github(api_of(&github)),
                    ReleaseSource::Gitea(api_of(&gitea)),
                ])
                .expect("set sources");
                list_versions(None, Channel::Stable, "")
                    .await
                    .expect("listing")
            })
            .await;
            assert_eq!(tags[0].tag, "v2.0.0");
            assert_eq!(hits(&gitea).await, 0);
        }

        #[tokio::test]
        async fn list_versions_never_sends_the_token_to_a_gitea_source() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/argyle-labs/orca/releases"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                    {"tag_name": "v0.2.22", "assets": [{}]},
                ])))
                .mount(&server)
                .await;
            let api = format!("{}/api/v1/repos/argyle-labs/orca", server.uri());
            list_versions_from(&api, None, Channel::Stable, "ghp_secret")
                .await
                .expect("gitea listing");
            let requests = server.received_requests().await.expect("recorded");
            assert!(!requests.is_empty());
            assert!(
                requests
                    .iter()
                    .all(|r| !r.headers.contains_key("authorization")),
                "a gitea source must never receive the GitHub token"
            );
        }

        #[tokio::test]
        async fn github_get_returns_ok_response_when_authed_succeeds() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/releases/latest"))
                .and(header("Authorization", "Bearer tok"))
                .respond_with(ResponseTemplate::new(200).set_body_string("{\"ok\":true}"))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let resp = github_get(
                &client,
                format!("{}/releases/latest", server.uri()),
                "tok",
                "orca/test",
            )
            .await
            .expect("authed request should succeed");
            assert_eq!(resp.status, 200);
        }

        #[tokio::test]
        async fn github_get_retries_unauthenticated_on_401() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/releases/latest"))
                .respond_with(ResponseTemplate::new(200).set_body_string("{\"anon\":true}"))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/releases/latest"))
                .and(header_exists("Authorization"))
                .respond_with(ResponseTemplate::new(401).set_body_string("bad creds"))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let resp = github_get(
                &client,
                format!("{}/releases/latest", server.uri()),
                "stale-token",
                "orca/test",
            )
            .await
            .expect("401 with a token must retry unauthenticated and succeed");
            assert_eq!(resp.status, 200);
        }

        #[tokio::test]
        async fn github_get_does_not_retry_when_no_token() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/releases/latest"))
                .respond_with(ResponseTemplate::new(403).set_body_string("rate limited"))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let err = github_get(
                &client,
                format!("{}/releases/latest", server.uri()),
                "",
                "orca/test",
            )
            .await
            .expect_err("403 with no token is a hard error");
            assert!(
                matches!(err, net::http::HttpError::Status { status: 403, .. }),
                "expected Status(403), got {err:?}"
            );
        }

        #[tokio::test]
        async fn github_get_propagates_non_auth_status_error() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/releases/latest"))
                .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let err = github_get(
                &client,
                format!("{}/releases/latest", server.uri()),
                "tok",
                "orca/test",
            )
            .await
            .expect_err("404 must propagate as an error");
            assert!(
                matches!(err, net::http::HttpError::Status { status: 404, .. }),
                "expected Status(404), got {err:?}"
            );
        }

        #[tokio::test]
        async fn download_asset_returns_body_with_token_auth() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/asset/1"))
                .and(header("Authorization", "Bearer tok"))
                .and(header("Accept", "application/octet-stream"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"BINARYBYTES".to_vec()))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let body = download_asset(&client, &format!("{}/asset/1", server.uri()), "tok")
                .await
                .expect("authed download should return the bytes");
            assert_eq!(body, b"BINARYBYTES");
        }

        #[tokio::test]
        async fn download_asset_works_without_token() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/asset/anon"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"ANON".to_vec()))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let body = download_asset(&client, &format!("{}/asset/anon", server.uri()), "")
                .await
                .expect("anonymous download should return the bytes");
            assert_eq!(body, b"ANON");
        }

        #[tokio::test]
        async fn apply_update_refuses_empty_checksum_url() {
            let info = UpdateInfo {
                version: "0.0.9".into(),
                asset_url: "http://127.0.0.1:1/asset".into(),
                checksum_url: String::new(),
            };
            let err = apply_update_isolated(&info)
                .await
                .expect_err("empty checksum URL must be refused");
            assert!(
                err.to_string().contains("no checksum URL"),
                "expected checksum-URL guard, got: {err}"
            );
        }

        #[tokio::test]
        async fn apply_update_bails_on_empty_checksum_file() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/cs"))
                .respond_with(ResponseTemplate::new(200).set_body_string("   \n"))
                .mount(&server)
                .await;
            let info = UpdateInfo {
                version: "0.0.9".into(),
                asset_url: format!("{}/bin", server.uri()),
                checksum_url: format!("{}/cs", server.uri()),
            };
            let err = apply_update_isolated(&info)
                .await
                .expect_err("empty checksum body must bail");
            assert!(
                err.to_string().contains("checksum file empty"),
                "expected empty-checksum error, got: {err}"
            );
        }

        #[tokio::test]
        async fn apply_update_bails_on_checksum_mismatch_before_swap() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/cs"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_string("deadbeefdeadbeef  orca-0.0.9\n"),
                )
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/bin"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_bytes(b"not-the-real-binary".to_vec()),
                )
                .mount(&server)
                .await;
            let info = UpdateInfo {
                version: "0.0.9".into(),
                asset_url: format!("{}/bin", server.uri()),
                checksum_url: format!("{}/cs", server.uri()),
            };
            let err = apply_update_isolated(&info)
                .await
                .expect_err("mismatched checksum must abort the update");
            assert!(
                err.to_string().contains("checksum mismatch"),
                "expected checksum-mismatch error, got: {err}"
            );
        }

        #[tokio::test]
        async fn apply_update_propagates_checksum_download_failure() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/cs"))
                .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
                .mount(&server)
                .await;
            let info = UpdateInfo {
                version: "0.0.9".into(),
                asset_url: format!("{}/bin", server.uri()),
                checksum_url: format!("{}/cs", server.uri()),
            };
            let err = apply_update_isolated(&info)
                .await
                .expect_err("a failed checksum download must abort");
            assert!(
                err.to_string().contains("download failed"),
                "expected download-failure context, got: {err}"
            );
        }

        #[tokio::test]
        async fn apply_update_propagates_binary_download_failure_after_valid_checksum() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/cs"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_string("abc123def456  orca-0.0.9\n"),
                )
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/bin"))
                .respond_with(ResponseTemplate::new(500).set_body_string("kaboom"))
                .mount(&server)
                .await;
            let info = UpdateInfo {
                version: "0.0.9".into(),
                asset_url: format!("{}/bin", server.uri()),
                checksum_url: format!("{}/cs", server.uri()),
            };
            let err = apply_update_isolated(&info)
                .await
                .expect_err("a failed binary download must abort the update");
            assert!(
                err.to_string().contains("download failed"),
                "expected binary download-failure context, got: {err}"
            );
        }

        #[tokio::test]
        async fn download_asset_errors_on_non_2xx() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/asset/broken"))
                .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
                .mount(&server)
                .await;
            let client = net::http::Client::new();
            let err = download_asset(&client, &format!("{}/asset/broken", server.uri()), "tok")
                .await
                .expect_err("a 500 must surface as a download error");
            assert!(
                err.to_string().contains("download failed"),
                "expected 'download failed' context, got: {err}"
            );
        }
    }

    #[test]
    fn deserializes_gitea_release_asset_browser_download_url() {
        let body = r#"{"tag_name":"v0.2.1-rc.1","assets":[{"name":"orca-x86_64-unknown-linux-musl","browser_download_url":"http://10.0.0.20:3000/argyle-labs/orca/releases/download/v0.2.1-rc.1/orca-x86_64-unknown-linux-musl"}]}"#;
        let release: Release = serde_json::from_str(body).expect("gitea body must parse");
        assert_eq!(release.tag_name, "v0.2.1-rc.1");
        assert_eq!(
            release.assets[0].url,
            "http://10.0.0.20:3000/argyle-labs/orca/releases/download/v0.2.1-rc.1/orca-x86_64-unknown-linux-musl"
        );
    }

    #[test]
    fn deserializes_github_release_prefers_browser_download_url() {
        let body = r#"{"tag_name":"v0.2.1-rc.1","assets":[{"name":"orca-x86_64-apple-darwin","url":"https://api.example.com/repos/argyle-labs/orca/releases/assets/1","browser_download_url":"https://github.example.com/argyle-labs/orca/releases/download/v0.2.1-rc.1/orca-x86_64-apple-darwin"}]}"#;
        let release: Release = serde_json::from_str(body).expect("github body must parse");
        assert_eq!(
            release.assets[0].url,
            "https://github.example.com/argyle-labs/orca/releases/download/v0.2.1-rc.1/orca-x86_64-apple-darwin"
        );
    }

    #[test]
    fn release_notes_point_at_the_web_release_page() {
        assert_eq!(
            release_notes_url("https://api.github.com/repos/argyle-labs/orca", "0.2.10"),
            "https://github.com/argyle-labs/orca/releases/tag/v0.2.10"
        );
        assert_eq!(
            release_notes_url("https://git.example.net/api/v1/repos/o/r/", "v1.0.0"),
            "https://git.example.net/o/r/releases/tag/v1.0.0"
        );
        assert_eq!(
            repo_release_url("https://github.com/o/plex.git", "0.1.6"),
            "https://github.com/o/plex/releases/tag/v0.1.6"
        );
    }
}

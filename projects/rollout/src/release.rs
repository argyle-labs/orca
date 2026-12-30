use anyhow::Context;
use system::update::AssetDigest;
use system::update_state::{Channel, is_newer_full};
use system_plugins::release_targets::TARGET_TRIPLES;

const RELEASES_PAGE: usize = 50;
const TOOLKIT_PACKAGE: &str = "orca-plugin-toolkit";
const ORCA_ARTIFACT: &str = "orca";
const GITHUB_PREFIX: &str = "https://github.com/";

#[derive::orca_struct(
    eq,
    hash,
    rename_all = "snake_case",
    description = "What a release ships: the orca daemon, or one registry plugin."
)]
#[orca(tag = "kind")]
pub enum Artifact {
    Orca,
    Plugin { name: String },
}

impl Artifact {
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Orca => ORCA_ARTIFACT.to_owned(),
            Self::Plugin { name } => format!("plugin:{name}"),
        }
    }

    #[must_use]
    pub fn parse_key(key: &str) -> Option<Self> {
        if key == ORCA_ARTIFACT {
            return Some(Self::Orca);
        }
        key.strip_prefix("plugin:").map(|name| Self::Plugin {
            name: name.to_owned(),
        })
    }

    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Orca => ORCA_ARTIFACT.to_owned(),
            Self::Plugin { name } => format!("plugin {name}"),
        }
    }

    #[must_use]
    pub fn plugin_name(&self) -> Option<&str> {
        match self {
            Self::Orca => None,
            Self::Plugin { name } => Some(name),
        }
    }

    fn signed_as(&self) -> &str {
        self.plugin_name().unwrap_or(ORCA_ARTIFACT)
    }

    fn asset_stems(&self, version: &str) -> Vec<String> {
        match self {
            Self::Orca => vec![
                format!("{ORCA_ARTIFACT}-{version}"),
                ORCA_ARTIFACT.to_owned(),
            ],
            Self::Plugin { name } => vec![format!("{name}-v{version}")],
        }
    }
}

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
pub enum SignatureCheck {
    #[orca(
        description = "Every binary in the release carries a minisign signature that verified against a trusted key. Required for any automatic roll."
    )]
    Verified,
    #[orca(
        description = "At least one binary has no signature; checksums were verified, but nothing rolls automatically."
    )]
    NotPublished,
}

#[derive::orca_struct(
    eq,
    description = "What was checked about a release, for every target build, before any plan was made."
)]
pub struct Verification {
    #[orca(
        description = "The sha256 of every binary in the release. Each system's update is pinned to these and refuses other bytes."
    )]
    pub digests: Vec<AssetDigest>,
    pub signature: SignatureCheck,
    #[orca(
        optional,
        description = "For a plugin: the plugin-toolkit version it was built against, from its Cargo.lock at the release tag."
    )]
    pub toolkit: Option<String>,
    pub verified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    Rejected(String),
    Unavailable(String),
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(why) => write!(f, "rejected: {why}"),
            Self::Unavailable(why) => write!(f, "could not be checked: {why}"),
        }
    }
}

fn unavailable(e: impl std::fmt::Display) -> VerifyError {
    VerifyError::Unavailable(e.to_string())
}

#[must_use]
pub fn toolkit_compatible(toolkit: &str, orca: &str) -> bool {
    let series = |v: &str| {
        let mut parts = v.trim_start_matches('v').split(['.', '-', '+']);
        (
            parts.next().map(str::to_owned),
            parts.next().map(str::to_owned),
        )
    };
    series(toolkit) == series(orca) && !is_newer_full(toolkit, orca)
}

#[async_trait::async_trait]
pub trait ReleaseFeed: Send + Sync {
    async fn latest(&self, artifact: &Artifact, channel: Channel)
    -> anyhow::Result<Option<String>>;
    async fn verify(&self, artifact: &Artifact, version: &str)
    -> Result<Verification, VerifyError>;
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct FeedRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<FeedAsset>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct FeedAsset {
    pub name: String,
    #[serde(default)]
    pub browser_download_url: String,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct CargoLock {
    #[serde(default)]
    package: Vec<CargoLockPackage>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct CargoLockPackage {
    name: String,
    version: String,
}

#[must_use]
pub fn newest_for_channel<'a>(
    tags: impl Iterator<Item = (&'a str, bool)>,
    channel: Channel,
) -> Option<String> {
    tags.filter(|(t, prerelease)| channel.accepts(t, *prerelease))
        .map(|(t, _)| t.trim_start_matches('v'))
        .fold(None, |best: Option<&str>, t| match best {
            Some(b) if !is_newer_full(t, b) => Some(b),
            _ => Some(t),
        })
        .map(str::to_owned)
}

pub fn toolkit_from_lock(lock: &str) -> anyhow::Result<String> {
    let parsed: CargoLock = toml::from_str(lock).context("parse Cargo.lock")?;
    parsed
        .package
        .into_iter()
        .find(|p| p.name == TOOLKIT_PACKAGE)
        .map(|p| p.version)
        .with_context(|| format!("Cargo.lock names no `{TOOLKIT_PACKAGE}`"))
}

#[must_use]
pub fn binaries<'a>(release: &'a FeedRelease, stems: &[String]) -> Vec<&'a FeedAsset> {
    release
        .assets
        .iter()
        .filter(|a| {
            stems.iter().any(|stem| {
                a.name
                    .strip_prefix(stem.as_str())
                    .and_then(|rest| rest.strip_prefix('-'))
                    .is_some_and(|triple| TARGET_TRIPLES.contains(&triple))
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
pub struct BinaryUnderTest<'a> {
    pub signed_as: &'a str,
    pub version: &'a str,
    pub name: &'a str,
    pub bytes: &'a [u8],
    pub sidecar: &'a [u8],
    pub minisig: Option<&'a str>,
    pub keys: &'a [&'a str],
}

pub fn check_binary(bin: BinaryUnderTest<'_>) -> Result<(AssetDigest, bool), VerifyError> {
    let BinaryUnderTest {
        signed_as,
        version,
        name,
        bytes,
        sidecar,
        minisig,
        keys,
    } = bin;
    let expected = String::from_utf8_lossy(sidecar)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let sha256 = utils::hash::sha256_hex(bytes);
    if expected.is_empty() {
        return Err(VerifyError::Rejected(format!("{name}.sha256 is empty")));
    }
    if expected != sha256 {
        return Err(VerifyError::Rejected(format!(
            "{name} has sha256 {sha256}, its .sha256 says {expected}"
        )));
    }
    let signed = match minisig {
        Some(sig) => {
            let attested = system_plugins::plugin_sig::verify(bytes, sig, signed_as, keys)
                .map_err(|e| VerifyError::Rejected(format!("{name}: {e:#}")))?;
            if attested.version.trim_start_matches('v') != version.trim_start_matches('v') {
                return Err(VerifyError::Rejected(format!(
                    "{name} is signed as version {}, not {version}",
                    attested.version
                )));
            }
            true
        }
        None => false,
    };
    Ok((
        AssetDigest {
            asset: name.to_owned(),
            sha256,
        },
        signed,
    ))
}

struct ServedRelease {
    api: String,
    token: utils::secret::Secret<String>,
    release: FeedRelease,
}

#[derive(Debug)]
pub struct RegistrySource {
    ctx: contract::ToolCtx,
}

impl RegistrySource {
    #[must_use]
    pub const fn new(ctx: contract::ToolCtx) -> Self {
        Self { ctx }
    }

    async fn repo_sources(
        &self,
        artifact: &Artifact,
    ) -> Result<Vec<system::release_source::ReleaseSource>, VerifyError> {
        let sources = system::release_source::configured_or_defaults();
        let Some(name) = artifact.plugin_name() else {
            return Ok(sources);
        };
        let entry = system_plugins::plugin_manager::catalog_entry(&self.ctx, name)
            .await
            .ok_or_else(|| {
                VerifyError::Unavailable(format!("plugin `{name}` is not in the plugin registry"))
            })?;
        let repo = entry.repo_url.strip_prefix(GITHUB_PREFIX).ok_or_else(|| {
            VerifyError::Rejected(format!("plugin `{name}` has repo url {}", entry.repo_url))
        })?;
        let repo = repo.trim_end_matches('/');
        Ok(sources.iter().map(|s| s.for_repo(repo)).collect())
    }

    async fn release(
        &self,
        artifact: &Artifact,
        version: &str,
    ) -> Result<ServedRelease, VerifyError> {
        let sources = self.repo_sources(artifact).await?;
        let github_token = system::update::resolve_github_token(&self.ctx.config.env);
        let github_token = github_token.as_str();
        system::release_source::SourceAttempt::live(&sources)
            .first_success(|from| async move {
                let token = from.token(github_token);
                let mut request = net::http::shared()
                    .get(format!("{}/releases/tags/v{version}", from.api()))
                    .header("Accept", "application/json")
                    .header(
                        "User-Agent",
                        format!("orca/{}", utils::build_info::version()),
                    )
                    .timeout(std::time::Duration::from_secs(30));
                if !token.is_empty() {
                    request = request.bearer(token);
                }
                let release: FeedRelease = request.send().await?.json()?;
                Ok(ServedRelease {
                    api: from.api().to_owned(),
                    token: utils::secret::Secret::new(token.to_owned()),
                    release,
                })
            })
            .await
            .map_err(unavailable)
    }

    async fn verify_binaries(
        &self,
        artifact: &Artifact,
        served: &ServedRelease,
        version: &str,
    ) -> Result<(Vec<AssetDigest>, bool), VerifyError> {
        let client = net::http::shared();
        let release = &served.release;
        let fetch = |url: &str| {
            let url = system::update::localize_for(&served.api, url);
            async move {
                let token =
                    system::release_source::github_token_for(&url, served.token.expose_secret());
                system::update::download_asset(client, &url, token)
                    .await
                    .map_err(unavailable)
            }
        };
        let find = |name: &str| release.assets.iter().find(|a| a.name == name);
        let bins = binaries(release, &artifact.asset_stems(version));
        if bins.is_empty() {
            return Err(VerifyError::Rejected(format!(
                "v{version} publishes no {} binaries",
                artifact.label()
            )));
        }
        let repo_url = match artifact.plugin_name() {
            Some(name) => system_plugins::plugin_manager::catalog_entry(&self.ctx, name)
                .await
                .map(|e| e.repo_url),
            None => None,
        };
        let keys = system::plugin_source::PluginOrigin::signing_keys(
            &system::plugin_source::configured_or_defaults(),
            repo_url.as_deref(),
        );
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let mut digests = Vec::new();
        let mut all_signed = true;
        for bin in bins {
            let sidecar = find(&format!("{}.sha256", bin.name))
                .ok_or_else(|| VerifyError::Rejected(format!("{} has no .sha256", bin.name)))?;
            let sidecar = fetch(&sidecar.browser_download_url).await?;
            let bytes = fetch(&bin.browser_download_url).await?;
            let minisig = match find(&format!("{}.minisig", bin.name)) {
                Some(sig) => Some(
                    String::from_utf8(fetch(&sig.browser_download_url).await?).map_err(|_| {
                        VerifyError::Rejected(format!("{}.minisig is not text", bin.name))
                    })?,
                ),
                None => None,
            };
            let (digest, signed) = check_binary(BinaryUnderTest {
                signed_as: artifact.signed_as(),
                version,
                name: &bin.name,
                bytes: &bytes,
                sidecar: &sidecar,
                minisig: minisig.as_deref(),
                keys: &keys,
            })?;
            all_signed &= signed;
            digests.push(digest);
        }
        Ok((digests, all_signed))
    }

    async fn toolkit(&self, name: &str, version: &str) -> Result<String, VerifyError> {
        let entry = system_plugins::plugin_manager::catalog_entry(&self.ctx, name)
            .await
            .ok_or_else(|| {
                VerifyError::Unavailable(format!("plugin `{name}` is not in the plugin registry"))
            })?;
        let lock = system_plugins::plugin_fetch::fetch_file(
            &entry.repo_url,
            "Cargo.lock",
            Some(&format!("v{version}")),
            &self.ctx.config.env,
        )
        .await
        .map_err(unavailable)?;
        toolkit_from_lock(&lock.content).map_err(|e| VerifyError::Rejected(format!("{e:#}")))
    }
}

async fn list_orca_releases() -> anyhow::Result<Vec<FeedRelease>> {
    let api = system::update::release_api_base();
    let resp = net::http::shared()
        .get(format!(
            "{api}/releases?limit={RELEASES_PAGE}&per_page={RELEASES_PAGE}"
        ))
        .header("Accept", "application/json")
        .header(
            "User-Agent",
            format!("orca/{}", utils::build_info::version()),
        )
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("list releases from {api}"))?;
    resp.json().context("parse releases json")
}

#[async_trait::async_trait]
impl ReleaseFeed for RegistrySource {
    async fn latest(
        &self,
        artifact: &Artifact,
        channel: Channel,
    ) -> anyhow::Result<Option<String>> {
        match artifact {
            Artifact::Orca => {
                let releases = list_orca_releases().await?;
                Ok(newest_for_channel(
                    releases
                        .iter()
                        .filter(|r| !r.draft && !r.assets.is_empty())
                        .map(|r| (r.tag_name.as_str(), r.prerelease)),
                    channel,
                ))
            }
            Artifact::Plugin { name } => {
                let entry = system_plugins::plugin_manager::catalog_entry(&self.ctx, name)
                    .await
                    .with_context(|| format!("plugin `{name}` is not in the plugin registry"))?;
                let version = system_plugins::plugin_fetch::resolve_version(
                    system_plugins::plugin_fetch::PluginSource {
                        name,
                        repo_url: &entry.repo_url,
                        version: None,
                        prereleases: system_plugins::plugin_fetch::Prereleases::included(
                            channel == Channel::Beta,
                        ),
                        env: &self.ctx.config.env,
                    },
                )
                .await?;
                Ok(Some(version))
            }
        }
    }

    async fn verify(
        &self,
        artifact: &Artifact,
        version: &str,
    ) -> Result<Verification, VerifyError> {
        let release = self.release(artifact, version).await?;
        let (digests, all_signed) = self.verify_binaries(artifact, &release, version).await?;
        let toolkit = match artifact.plugin_name() {
            Some(name) => Some(self.toolkit(name, version).await?),
            None => None,
        };
        Ok(Verification {
            digests,
            signature: if all_signed {
                SignatureCheck::Verified
            } else {
                SignatureCheck::NotPublished
            },
            toolkit,
            verified_at: utils::time::now_rfc3339(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_keys_round_trip() {
        for a in [
            Artifact::Orca,
            Artifact::Plugin {
                name: "caddy".to_owned(),
            },
        ] {
            assert_eq!(Artifact::parse_key(&a.key()), Some(a));
        }
        assert_eq!(Artifact::parse_key("nope"), None);
    }

    #[test]
    fn the_newest_release_on_a_channel_wins() {
        let tags = [
            ("v0.2.8", false),
            ("v0.2.9-rc.3", true),
            ("v0.2.9-rc.12", true),
            ("v0.2.7", false),
        ];
        assert_eq!(
            newest_for_channel(tags.iter().copied(), Channel::Stable).as_deref(),
            Some("0.2.8")
        );
        assert_eq!(
            newest_for_channel(tags.iter().copied(), Channel::Beta).as_deref(),
            Some("0.2.9-rc.12")
        );
        let flagged = [("v0.2.10", true), ("v0.2.9", false), ("v0.2.9-rc.12", true)];
        assert_eq!(
            newest_for_channel(flagged.iter().copied(), Channel::Stable).as_deref(),
            Some("0.2.9")
        );
        assert_eq!(
            newest_for_channel(flagged.iter().copied(), Channel::Beta).as_deref(),
            Some("0.2.10")
        );
        assert_eq!(newest_for_channel(std::iter::empty(), Channel::Beta), None);
    }

    #[test]
    fn a_plugin_built_on_a_newer_or_other_series_toolkit_is_incompatible() {
        assert!(toolkit_compatible("0.2.5-rc.2", "0.2.9"));
        assert!(toolkit_compatible("0.2.9", "0.2.9"));
        assert!(!toolkit_compatible("0.2.10", "0.2.9"));
        assert!(!toolkit_compatible("0.1.9", "0.2.0"));
    }

    #[test]
    fn the_toolkit_version_comes_from_the_lockfile() {
        let lock = r#"
version = 4

[[package]]
name = "caddy"
version = "0.1.0"

[[package]]
name = "orca-plugin-toolkit"
version = "0.2.5-rc.2"
"#;
        assert_eq!(toolkit_from_lock(lock).unwrap(), "0.2.5-rc.2");
        assert!(toolkit_from_lock("version = 4\n").is_err());
    }

    fn release(names: &[&str]) -> FeedRelease {
        FeedRelease {
            tag_name: "v0.2.9".to_owned(),
            draft: false,
            prerelease: false,
            assets: names
                .iter()
                .map(|n| FeedAsset {
                    name: (*n).to_owned(),
                    browser_download_url: format!("https://example.invalid/{n}"),
                })
                .collect(),
        }
    }

    #[test]
    fn every_target_build_is_a_binary_to_verify() {
        let rel = release(&[
            "orca-x86_64-unknown-linux-gnu",
            "orca-x86_64-unknown-linux-gnu.sha256",
            "orca-0.2.9-aarch64-apple-darwin",
            "orca-wol-x86_64-unknown-linux-gnu",
            "orca-0.2.9-0.rc.12.x86_64.rpm",
            "checksums.sha256",
            "orca_0.2.9_amd64.deb",
        ]);
        let names: Vec<&str> = binaries(&rel, &Artifact::Orca.asset_stems("0.2.9"))
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "orca-x86_64-unknown-linux-gnu",
                "orca-0.2.9-aarch64-apple-darwin"
            ]
        );
        let caddy = Artifact::Plugin {
            name: "caddy".to_owned(),
        };
        let rel = release(&["caddy-v0.0.7-x86_64-unknown-linux-musl"]);
        assert_eq!(binaries(&rel, &caddy.asset_stems("0.0.7")).len(), 1);
    }

    const DEMO: &[u8] = include_bytes!("../../system-plugins/tests/fixtures/plugin_sig/demo");
    const DEMO_SIG: &str =
        include_str!("../../system-plugins/tests/fixtures/plugin_sig/demo.minisig");
    const TEST_KEY: &str = include_str!("../../system-plugins/tests/fixtures/plugin_sig/test.pub");

    fn bin<'a>(
        sidecar: &'a [u8],
        minisig: Option<&'a str>,
        keys: &'a [&'a str],
    ) -> BinaryUnderTest<'a> {
        BinaryUnderTest {
            signed_as: "demo",
            version: "1.2.3",
            name: "demo-x",
            bytes: DEMO,
            sidecar,
            minisig,
            keys,
        }
    }

    #[test]
    fn a_checksum_mismatch_rejects_the_release() {
        let good = utils::hash::sha256_hex(DEMO);
        let (digest, signed) = check_binary(bin(good.as_bytes(), None, &[])).unwrap();
        assert_eq!(digest.sha256, good);
        assert!(!signed, "no signature is not verified");
        let bad = check_binary(bin(b"deadbeef  demo-x", None, &[])).unwrap_err();
        assert!(matches!(bad, VerifyError::Rejected(_)), "{bad}");
        let empty = check_binary(bin(b"", None, &[])).unwrap_err();
        assert!(matches!(empty, VerifyError::Rejected(_)), "{empty}");
    }

    #[test]
    fn a_signature_must_verify_for_this_artifact_and_this_version() {
        let sha = utils::hash::sha256_hex(DEMO);
        let key = TEST_KEY.lines().nth(1).unwrap();
        let keys = [key];
        let (_, signed) = check_binary(bin(sha.as_bytes(), Some(DEMO_SIG), &keys)).unwrap();
        assert!(signed);
        let wrong_version = BinaryUnderTest {
            version: "1.2.4",
            ..bin(sha.as_bytes(), Some(DEMO_SIG), &keys)
        };
        let err = check_binary(wrong_version).unwrap_err();
        assert!(
            matches!(&err, VerifyError::Rejected(m) if m.contains("signed as version 1.2.3")),
            "{err}"
        );
        let other_artifact = BinaryUnderTest {
            signed_as: "orca",
            ..bin(sha.as_bytes(), Some(DEMO_SIG), &keys)
        };
        assert!(matches!(
            check_binary(other_artifact),
            Err(VerifyError::Rejected(_))
        ));
        let untrusted = check_binary(bin(sha.as_bytes(), Some(DEMO_SIG), &[])).unwrap_err();
        assert!(matches!(untrusted, VerifyError::Rejected(_)));
        let garbage = check_binary(bin(sha.as_bytes(), Some("not a minisig"), &keys)).unwrap_err();
        assert!(matches!(garbage, VerifyError::Rejected(_)));
    }
}

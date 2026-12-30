use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use system::plugin_source::PluginOrigin;

use crate::plugin_discovery::{
    DiscoveredRelease, fetch_json, forge_request, list_repos, releases_request,
};

pub const KEY_ASSET: &str = "minisign.pub";

#[derive::orca_struct(
    description = "Trust-on-install plan for a plugin source without a pinned key: the key its repos publish as `minisign.pub`, for confirmation before it is pinned."
)]
pub struct SourceKeyPlan {
    pub source: PluginOrigin,
    #[orca(description = "The minisign key id, as `minisign` prints it.")]
    pub key_id: String,
    #[orca(description = "The base64 minisign public key that would be pinned.")]
    pub public_key: String,
    #[orca(description = "Repos whose latest release publishes this key.")]
    pub published_by: Vec<String>,
}

pub fn parse_public_key(file: &str) -> Result<(String, String)> {
    let key = file
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
        .context("minisign.pub holds no key line")?;
    minisign_verify::PublicKey::from_base64(key)
        .context("minisign.pub is not a minisign public key")?;
    let raw = utils::encoding::base64_decode(key)?;
    let id: [u8; 8] = raw
        .get(2..10)
        .and_then(|b| b.try_into().ok())
        .context("minisign public key is too short")?;
    Ok((format!("{:016X}", u64::from_le_bytes(id)), key.to_owned()))
}

async fn published_key(api: &str, full_name: &str, token: &str) -> Result<Option<String>> {
    let releases: Vec<DiscoveredRelease> =
        fetch_json(releases_request(api, full_name, token)).await?;
    let Some(asset) = releases
        .iter()
        .flat_map(|r| &r.assets)
        .find(|a| a.name == KEY_ASSET)
    else {
        return Ok(None);
    };
    let resp = forge_request(asset.browser_download_url.clone(), token)
        .send()
        .await?;
    if !(200..300).contains(&resp.status) {
        bail!(
            "download {KEY_ASSET} from {full_name}: HTTP {}",
            resp.status
        );
    }
    Ok(Some(resp.text()))
}

pub async fn plan_source_key(source: &PluginOrigin, github_token: &str) -> Result<SourceKeyPlan> {
    let scope = source.scope()?;
    let api = source.api_base();
    let token = system::release_source::github_token_for(&api, github_token);
    let mut keys: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for repo in list_repos(token, &api, scope).await? {
        if repo.archived {
            continue;
        }
        if let Some(file) = published_key(&api, &repo.full_name, token).await? {
            let key = parse_public_key(&file)
                .with_context(|| format!("{KEY_ASSET} on {}", repo.full_name))?;
            keys.entry(key).or_default().push(repo.full_name);
        }
    }
    let mut found = keys.into_iter();
    let Some(((key_id, public_key), published_by)) = found.next() else {
        bail!(
            "no repo on {} publishes a `{KEY_ASSET}` release asset",
            source.host
        );
    };
    if let Some(((other, _), _)) = found.next() {
        bail!(
            "{} publishes more than one signing key ({key_id}, {other}); pin one explicitly",
            source.host
        );
    }
    Ok(SourceKeyPlan {
        source: source.clone(),
        key_id,
        public_key,
        published_by,
    })
}

fn same_place(a: &PluginOrigin, b: &PluginOrigin) -> bool {
    a.forge == b.forge && a.host == b.host && a.org == b.org && a.repo == b.repo
}

pub fn apply_source_key_plan(plan: SourceKeyPlan) -> Result<Vec<PluginOrigin>> {
    let pinned = plan.source.signed_by(&plan.public_key);
    let mut sources = system::plugin_source::configured_or_defaults();
    match sources.iter_mut().find(|s| same_place(s, &pinned)) {
        Some(existing) => *existing = pinned,
        None => sources.push(pinned),
    }
    system::plugin_source::set(sources.clone())?;
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;
    use system::plugin_source::Forge;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn fixture(file: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/plugin_sig/{file}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn a_minisign_pub_file_yields_its_key_id_and_key() {
        let (id, key) = parse_public_key(&fixture("test.pub")).unwrap();
        assert_eq!(id, "060E7E61456F9A58");
        assert_eq!(key, fixture("test.pub").lines().nth(1).unwrap());
        assert!(parse_public_key("untrusted comment: x\nnot-a-key").is_err());
    }

    async fn publishing(full_name: &str, keyfile: &str) -> MockServer {
        let server = MockServer::start().await;
        let name = full_name.rsplit('/').next().unwrap();
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/repos/{full_name}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"name": name, "full_name": full_name})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/repos/{full_name}/releases")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                "tag_name": "v0.1.0",
                "assets": [{"name": KEY_ASSET, "browser_download_url": format!("{}/key", server.uri())}]
            }])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/key"))
            .respond_with(ResponseTemplate::new(200).set_body_string(fixture(keyfile)))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn a_source_without_a_key_plans_its_published_key_then_pins_it() {
        let server = publishing("someone/tool", "test.pub").await;
        let source = PluginOrigin::repo(Forge::Gitea, &server.uri(), "someone/tool");
        let plan = plan_source_key(&source, "").await.unwrap();
        assert_eq!(plan.key_id, "060E7E61456F9A58");
        assert_eq!(plan.published_by, vec!["someone/tool".to_owned()]);
        let tmp = tempfile::tempdir().unwrap();
        db::with_db_path(tmp.path().join("orca.db"), async {
            let public_key = plan.public_key.clone();
            let sources = apply_source_key_plan(plan).unwrap();
            let pinned = sources.last().unwrap();
            assert_eq!(pinned.repo.as_deref(), Some("someone/tool"));
            assert_eq!(pinned.public_key.as_deref(), Some(public_key.as_str()));
            assert_eq!(system::plugin_source::configured().unwrap(), sources);
        })
        .await;
    }

    #[tokio::test]
    async fn a_source_publishing_no_key_has_no_plan() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/someone/tool"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"name": "tool", "full_name": "someone/tool"}),
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/someone/tool/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let source = PluginOrigin::repo(Forge::Gitea, &server.uri(), "someone/tool");
        let err = plan_source_key(&source, "").await.unwrap_err();
        assert!(format!("{err:#}").contains(KEY_ASSET), "{err:#}");
    }
}

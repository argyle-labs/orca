use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use contract::plan::{ExecutionPlan, PlannedChange};
use plugin_toolkit::prelude::{ToolCtx, orca_tool};
use system::plugin_source::{Forge, PluginOrigin};

use crate::plugin_discovery::{
    DiscoveredRelease, fetch_asset_text, fetch_json, list_repos, releases_request,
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
    fetch_asset_text(&asset.browser_download_url, token)
        .await
        .with_context(|| format!("{KEY_ASSET} from {full_name}"))
        .map(Some)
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

const SOURCE_CREATE_TOOL: &str = "plugin.source.create";

#[derive::orca_struct(args, copy)]
pub struct PluginSourceListArgs {}

#[derive::orca_struct(no_clone)]
pub struct PluginSourceListOutput {
    #[orca(
        description = "Plugin sources in discovery order; the first source naming a plugin wins."
    )]
    pub sources: Vec<PluginOrigin>,
}

#[orca_tool(
    id = "01a2c57c-7c63-7644-a654-c0c403417527",
    domain = "plugin.source",
    verb = "list",
    description = "List the plugin sources discovery walks, in order, with each source's pinned signing key."
)]
fn plugin_source_list(
    _args: PluginSourceListArgs,
    _ctx: &ToolCtx,
) -> Result<PluginSourceListOutput> {
    Ok(PluginSourceListOutput {
        sources: system::plugin_source::configured()?,
    })
}

#[derive::orca_struct(args, rename_all = "camelCase")]
pub struct PluginSourceCreateArgs {
    #[arg(long, value_enum)]
    pub forge: Forge,
    #[arg(long)]
    #[orca(
        description = "Forge host, e.g. `forge.example`; an `http(s)://` base is used as given."
    )]
    pub host: String,
    #[arg(long)]
    #[orca(optional, description = "Scan every repo in this org.")]
    pub org: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "Check only this repo, `<owner>/<name>`.")]
    pub repo: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The minisign public key to pin. Omit to plan: the source's published `minisign.pub` is fetched and shown by key id, and `plan.apply` pins exactly that key."
    )]
    pub public_key: Option<String>,
}

impl PluginSourceCreateArgs {
    fn origin(&self) -> PluginOrigin {
        PluginOrigin {
            forge: self.forge,
            host: self.host.clone(),
            org: self.org.clone(),
            repo: self.repo.clone(),
            public_key: None,
        }
    }
}

#[derive::orca_struct(verbatim, no_clone)]
#[orca(untagged)]
pub enum PluginSourceCreateOutput {
    Plan(Box<ExecutionPlan>),
    Applied(PluginSourceListOutput),
}

fn source_key_execution_plan(
    args: &PluginSourceCreateArgs,
    plan: &SourceKeyPlan,
) -> Result<ExecutionPlan> {
    let pinned = PluginSourceCreateArgs {
        public_key: Some(plan.public_key.clone()),
        ..args.clone()
    };
    let inputs: contract::JsonAny = serde_json::to_value(&pinned)?.into();
    let target = plan.source.web_base();
    let published = if plan.published_by.is_empty() {
        String::new()
    } else {
        format!(", published by {}", plan.published_by.join(", "))
    };
    let change = PlannedChange::new(target.clone(), "pin")
        .with_detail(format!("pin minisign key {}{published}", plan.key_id));
    Ok(ExecutionPlan::generic(SOURCE_CREATE_TOOL, inputs.clone())
        .detailed(
            format!("Trust plugin source {target} signed by key {}", plan.key_id),
            vec![change],
        )
        .replaying(inputs))
}

#[orca_tool(
    id = "01a2c57c-7c63-7d69-834a-82d63ed77387",
    domain = "plugin.source",
    verb = "create",
    role = "admin",
    core_planned = false,
    dry_run_aware = true,
    description = "Add or re-key a plugin source (`org` or single `repo` on a gitea/github `host`). Without `publicKey` the verb only plans: it fetches the `minisign.pub` the source's repos publish and returns the trust plan naming its key id; `plan.apply` with that `planId` pins exactly that key and stores the source. With `publicKey` it pins the given key (or plans it under `dryRun`)."
)]
async fn plugin_source_create(
    args: PluginSourceCreateArgs,
    ctx: &ToolCtx,
) -> Result<PluginSourceCreateOutput> {
    let origin = args.origin();
    origin.scope()?;
    let plan = match args.public_key.as_deref() {
        None => {
            let token = system::update::resolve_github_token(&ctx.config.env);
            plan_source_key(&origin, token.as_str()).await?
        }
        Some(key) => {
            let (key_id, public_key) = parse_public_key(key)?;
            SourceKeyPlan {
                source: origin,
                key_id,
                public_key,
                published_by: Vec::new(),
            }
        }
    };
    if args.public_key.is_none() || ctx.dry_run() {
        return Ok(PluginSourceCreateOutput::Plan(Box::new(
            source_key_execution_plan(&args, &plan)?,
        )));
    }
    Ok(PluginSourceCreateOutput::Applied(PluginSourceListOutput {
        sources: apply_source_key_plan(plan)?,
    }))
}

#[derive::orca_struct(args, rename_all = "camelCase")]
pub struct PluginSourceDeleteArgs {
    #[arg(long, value_enum)]
    pub forge: Forge,
    #[arg(long)]
    pub host: String,
    #[arg(long)]
    #[orca(optional)]
    pub org: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub repo: Option<String>,
}

#[orca_tool(
    id = "01a2c57c-7c63-77da-893d-08df7d40af16",
    domain = "plugin.source",
    verb = "delete",
    role = "admin",
    description = "Remove a plugin source by its forge, host and `org` or `repo`. The last source cannot be removed."
)]
fn plugin_source_delete(
    args: PluginSourceDeleteArgs,
    _ctx: &ToolCtx,
) -> Result<PluginSourceListOutput> {
    let target = PluginOrigin {
        forge: args.forge,
        host: args.host,
        org: args.org,
        repo: args.repo,
        public_key: None,
    };
    let mut sources = system::plugin_source::configured()?;
    let before = sources.len();
    sources.retain(|s| !same_place(s, &target));
    if sources.len() == before {
        return Err(contract::OrcaError::not_found(format!(
            "no plugin source at {}",
            target.web_base()
        ))
        .with_code("plugin.source.not_found")
        .into());
    }
    system::plugin_source::set(sources.clone())?;
    Ok(PluginSourceListOutput { sources })
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn tool_ctx(tmp: &tempfile::TempDir) -> ToolCtx {
        ToolCtx::new(std::sync::Arc::new(
            contract::config::Config::under(tmp.path()).with_db_path(tmp.path().join("orca.db")),
        ))
    }

    #[tokio::test]
    async fn source_create_plans_the_published_key_and_its_replay_pins_it() {
        let server = publishing("someone/tool", "test.pub").await;
        let tmp = tempfile::tempdir().unwrap();
        let ctx = tool_ctx(&tmp);
        db::with_db_path(tmp.path().join("orca.db"), async {
            let args = PluginSourceCreateArgs {
                forge: Forge::Gitea,
                host: server.uri(),
                org: None,
                repo: Some("someone/tool".to_owned()),
                public_key: None,
            };
            let PluginSourceCreateOutput::Plan(plan) =
                plugin_source_create(args, &ctx).await.unwrap()
            else {
                panic!("a source without a key only plans");
            };
            assert_eq!(plan.tool, SOURCE_CREATE_TOOL);
            let detail = plan.changes[0].detail.clone().unwrap_or_default();
            assert!(detail.contains("060E7E61456F9A58"), "{detail}");
            assert_eq!(
                system::plugin_source::configured().unwrap(),
                PluginOrigin::defaults()
            );
            let replay: PluginSourceCreateArgs =
                serde_json::from_value(plan.replay.clone().unwrap().0).unwrap();
            assert!(replay.public_key.is_some());
            let PluginSourceCreateOutput::Applied(applied) =
                plugin_source_create(replay, &ctx).await.unwrap()
            else {
                panic!("a pinned key applies");
            };
            let listed = plugin_source_list(PluginSourceListArgs {}, &ctx).unwrap();
            assert_eq!(listed.sources, applied.sources);
            assert_eq!(listed.sources.len(), PluginOrigin::defaults().len() + 1);
            let removed = plugin_source_delete(
                PluginSourceDeleteArgs {
                    forge: Forge::Gitea,
                    host: server.uri(),
                    org: None,
                    repo: Some("someone/tool".to_owned()),
                },
                &ctx,
            )
            .unwrap();
            assert_eq!(removed.sources, PluginOrigin::defaults());
            assert_eq!(
                system::plugin_source::configured().unwrap(),
                removed.sources
            );
        })
        .await;
    }

    #[tokio::test]
    async fn source_delete_of_an_unknown_source_is_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = tool_ctx(&tmp);
        db::with_db_path(tmp.path().join("orca.db"), async {
            let err = plugin_source_delete(
                PluginSourceDeleteArgs {
                    forge: Forge::Gitea,
                    host: "forge.test".to_owned(),
                    org: Some("nobody".to_owned()),
                    repo: None,
                },
                &ctx,
            )
            .unwrap_err();
            let code = err
                .downcast_ref::<contract::OrcaError>()
                .and_then(|e| e.code.as_deref());
            assert_eq!(code, Some("plugin.source.not_found"));
        })
        .await;
    }
}

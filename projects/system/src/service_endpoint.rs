//! Typed endpoints on service instances, and the LLM-provider view derived
//! from them. Every caller that needs "which LLM backends exist" reads
//! [`llm_providers`] rather than re-filtering endpoints itself.

use std::collections::{BTreeSet, HashSet};

use anyhow::{Result, anyhow, bail};
pub use db::service_endpoints::validate_url;
use db::service_endpoints::{self as store, ServiceEndpointRow};
use derive::orca_tool;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;

use crate::service_instance::endpoint_db;
use crate::system_id::SystemId;

pub const LLM_TAG: &str = "llm";
pub const OPENAI_COMPATIBLE: &str = "openai-compatible";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub id: String,
    pub instance_id: String,
    pub url: String,
    pub protocol: String,
    pub tags: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The system that created the endpoint; only it can repoint or delete it fleet-wide.
    pub origin_system_id: String,
}

impl From<ServiceEndpointRow> for Endpoint {
    fn from(r: ServiceEndpointRow) -> Self {
        Endpoint {
            id: r.id,
            instance_id: r.instance_id,
            url: r.url,
            protocol: r.protocol,
            tags: r.tags.into_iter().collect(),
            label: r.label,
            origin_system_id: r.origin_system_id,
        }
    }
}

impl From<&Endpoint> for ServiceEndpointRow {
    fn from(e: &Endpoint) -> Self {
        ServiceEndpointRow {
            id: e.id.clone(),
            instance_id: e.instance_id.clone(),
            url: e.url.clone(),
            protocol: e.protocol.clone(),
            tags: e.tags.iter().cloned().collect(),
            label: e.label.clone(),
            origin_system_id: e.origin_system_id.clone(),
        }
    }
}

impl Endpoint {
    pub fn is_llm(&self) -> bool {
        self.tags.contains(LLM_TAG) || self.protocol == OPENAI_COMPATIBLE
    }
}

fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

pub fn validate_protocol(raw: &str) -> Result<String> {
    let p = raw.trim().to_ascii_lowercase();
    if !is_token(&p) {
        bail!("endpoint protocol must be a non-empty [a-z0-9-_.] token, got {raw:?}");
    }
    Ok(p)
}

pub fn validate_tags(raw: &[String]) -> Result<BTreeSet<String>> {
    raw.iter()
        .map(|t| {
            let t = t.trim().to_ascii_lowercase();
            if is_token(&t) {
                Ok(t)
            } else {
                Err(anyhow!(
                    "endpoint tag must be a non-empty [a-z0-9-_.] token, got {t:?}"
                ))
            }
        })
        .collect()
}

fn validate_label(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceRef {
    pub id: String,
    pub name: String,
    pub host: String,
    pub enabled: bool,
}

pub fn instances() -> Result<Vec<InstanceRef>> {
    let mut out: Vec<InstanceRef> = endpoint_db::list_with_ids()?
        .into_iter()
        .map(|(id, row)| InstanceRef {
            id,
            name: row.name,
            host: row.host,
            enabled: row.enabled,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Resolve an instance by its id or its `<provider>/<instance>` name.
pub fn resolve_instance(key: &str) -> Result<InstanceRef> {
    let key = key.trim();
    instances()?
        .into_iter()
        .find(|i| i.id == key || i.name == key)
        .ok_or_else(|| anyhow!("service instance {key:?} not found"))
}

/// Endpoints whose instance still exists; rows orphaned by a missed cascade are
/// left out.
pub fn list(conn: &Connection, instance_id: Option<&str>) -> Result<Vec<Endpoint>> {
    let live: HashSet<String> = instances()?.into_iter().map(|i| i.id).collect();
    Ok(store::list(conn, instance_id)?
        .into_iter()
        .filter(|e| live.contains(&e.instance_id))
        .map(Endpoint::from)
        .collect())
}

pub struct NewEndpoint<'a> {
    pub instance: &'a str,
    pub url: &'a str,
    pub protocol: &'a str,
    pub tags: &'a [String],
    pub label: Option<&'a str>,
}

/// A loopback URL is only meaningful on the system it is relative to, so the
/// instance's host must name a known system.
fn require_system_for_loopback(conn: &Connection, url: &str, instance: &InstanceRef) -> Result<()> {
    if store::is_loopback(url) && crate::system_id::resolve(conn, &instance.host).is_none() {
        bail!(
            "a loopback url needs instance {:?} to have a host that names a known system",
            instance.name
        );
    }
    Ok(())
}

pub fn create(conn: &Connection, new: NewEndpoint<'_>) -> Result<Endpoint> {
    let origin_system_id = db::config_store::local_system_id(conn);
    if origin_system_id.is_empty() {
        bail!("this system has no id yet; start the orca daemon before adding endpoints");
    }
    let instance = resolve_instance(new.instance)?;
    let url = validate_url(new.url)?;
    require_system_for_loopback(conn, &url, &instance)?;
    let ep = Endpoint {
        id: utils::id::new(),
        instance_id: instance.id,
        url,
        protocol: validate_protocol(new.protocol)?,
        tags: validate_tags(new.tags)?,
        label: validate_label(new.label),
        origin_system_id,
    };
    store::upsert(conn, &(&ep).into())?;
    Ok(ep)
}

#[derive(Default)]
pub struct EndpointPatch<'a> {
    pub url: Option<&'a str>,
    pub protocol: Option<&'a str>,
    pub tags: Option<&'a [String]>,
    pub label: Option<&'a str>,
}

pub fn update(
    conn: &Connection,
    id: &str,
    patch: EndpointPatch<'_>,
) -> Result<(Endpoint, Vec<String>)> {
    let mut ep: Endpoint = store::get(conn, id)?
        .ok_or_else(|| anyhow!("service endpoint {id:?} not found"))?
        .into();
    let mut applied = Vec::new();
    if let Some(u) = patch.url {
        ep.url = validate_url(u)?;
        require_system_for_loopback(conn, &ep.url, &resolve_instance(&ep.instance_id)?)?;
        applied.push("url".to_string());
    }
    if let Some(p) = patch.protocol {
        ep.protocol = validate_protocol(p)?;
        applied.push("protocol".to_string());
    }
    if let Some(t) = patch.tags {
        ep.tags = validate_tags(t)?;
        applied.push("tags".to_string());
    }
    if let Some(l) = patch.label {
        ep.label = validate_label(Some(l));
        applied.push("label".to_string());
    }
    if applied.is_empty() {
        bail!("no fields to update; pass at least one flag");
    }
    if !store::update(conn, &(&ep).into())? {
        bail!("service endpoint {id:?} not found");
    }
    Ok((ep, applied))
}

pub fn delete(conn: &Connection, id: &str) -> Result<bool> {
    store::delete(conn, id)
}

pub fn delete_for_instance(conn: &Connection, instance_id: &str) -> Result<usize> {
    store::delete_for_instance(conn, instance_id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LlmProvider {
    pub provider_id: String,
    pub instance_id: String,
    /// `None` when the instance's host is unset or names no single known system.
    pub system_id: Option<SystemId>,
    /// Relative to `system_id`: calls are forwarded to that system over the
    /// mesh, so a loopback URL reaches that system's own loopback.
    pub base_url: String,
    pub protocol: String,
}

/// Every LLM backend reachable through an enabled service instance: endpoints
/// tagged `llm` or speaking `openai-compatible`. Endpoints whose instance is
/// disabled or gone are omitted.
pub fn llm_providers(conn: &Connection) -> Result<Vec<LlmProvider>> {
    let live: std::collections::HashMap<String, InstanceRef> = instances()?
        .into_iter()
        .filter(|i| i.enabled)
        .map(|i| (i.id.clone(), i))
        .collect();
    Ok(list(conn, None)?
        .into_iter()
        .filter(Endpoint::is_llm)
        .filter_map(|e| {
            let inst = live.get(&e.instance_id)?;
            let system_id = crate::system_id::resolve(conn, &inst.host);
            if system_id.is_none() && store::is_loopback(&e.url) {
                return None;
            }
            Some(LlmProvider {
                provider_id: e.id,
                instance_id: e.instance_id,
                system_id,
                base_url: e.url,
                protocol: e.protocol,
            })
        })
        .collect())
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct EndpointListArgs {
    /// Only endpoints of this instance (id or `<provider>/<instance>`).
    #[arg(long)]
    pub instance: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointListOutput {
    pub endpoints: Vec<Endpoint>,
}

/// List typed endpoints on service instances.
#[orca_tool(domain = "service.instance.endpoint", verb = "list", role = "read")]
async fn service_instance_endpoint_list(
    args: EndpointListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<EndpointListOutput> {
    let conn = db::open_default()?;
    let instance_id = args
        .instance
        .as_deref()
        .map(|k| resolve_instance(k).map(|i| i.id))
        .transpose()?;
    Ok(EndpointListOutput {
        endpoints: list(&conn, instance_id.as_deref())?,
    })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointCreateArgs {
    /// Owning instance: id or `<provider>/<instance>`.
    #[arg(long)]
    pub instance: String,
    /// Base URL: https to any host, or http to a private address or LAN name.
    /// No credentials, query, or fragment.
    #[arg(long)]
    pub url: String,
    /// Wire protocol, e.g. `http`, `openai-compatible`, `ollama`.
    #[arg(long)]
    pub protocol: String,
    /// Repeatable. `llm` marks the endpoint as an LLM provider.
    #[arg(long = "tag", action = clap::ArgAction::Append)]
    #[serde(default)]
    pub tags: Vec<String>,
    #[arg(long)]
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointOutput {
    pub endpoint: Endpoint,
}

/// Add a typed endpoint to a service instance.
#[orca_tool(domain = "service.instance.endpoint", verb = "create")]
async fn service_instance_endpoint_create(
    args: EndpointCreateArgs,
    _ctx: &contract::ToolCtx,
) -> Result<EndpointOutput> {
    let conn = db::open_default()?;
    let endpoint = create(
        &conn,
        NewEndpoint {
            instance: &args.instance,
            url: &args.url,
            protocol: &args.protocol,
            tags: &args.tags,
            label: args.label.as_deref(),
        },
    )?;
    Ok(EndpointOutput { endpoint })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointUpdateArgs {
    #[arg(long)]
    pub id: Id,
    #[arg(long)]
    #[serde(default)]
    pub url: Option<String>,
    #[arg(long)]
    #[serde(default)]
    pub protocol: Option<String>,
    /// Replaces the whole tag set. Repeatable; `tags: []` clears every tag.
    #[arg(long = "tag", action = clap::ArgAction::Append)]
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Empty string clears the label.
    #[arg(long)]
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointUpdateOutput {
    pub endpoint: Endpoint,
    pub applied: Vec<String>,
}

/// Update a typed endpoint on a service instance.
#[orca_tool(domain = "service.instance.endpoint", verb = "update")]
async fn service_instance_endpoint_update(
    args: EndpointUpdateArgs,
    _ctx: &contract::ToolCtx,
) -> Result<EndpointUpdateOutput> {
    let conn = db::open_default()?;
    let (endpoint, applied) = update(
        &conn,
        args.id.as_str(),
        EndpointPatch {
            url: args.url.as_deref(),
            protocol: args.protocol.as_deref(),
            tags: args.tags.as_deref(),
            label: args.label.as_deref(),
        },
    )?;
    Ok(EndpointUpdateOutput { endpoint, applied })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointDeleteArgs {
    #[arg(long)]
    pub id: Id,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointDeleteOutput {
    pub id: String,
    pub changed: bool,
}

/// Remove a typed endpoint from a service instance.
#[orca_tool(domain = "service.instance.endpoint", verb = "delete")]
async fn service_instance_endpoint_delete(
    args: EndpointDeleteArgs,
    _ctx: &contract::ToolCtx,
) -> Result<EndpointDeleteOutput> {
    let conn = db::open_default()?;
    let changed = delete(&conn, &args.id)?;
    Ok(EndpointDeleteOutput {
        id: args.id.into_string(),
        changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_instance::EndpointRow;

    fn instance(name: &str, host: &str, enabled: bool) -> EndpointRow {
        EndpointRow {
            name: name.into(),
            host: host.into(),
            runtime: String::new(),
            method: String::new(),
            routes: Default::default(),
            enabled,
        }
    }

    const HERE: &str = "sys-here";

    fn stamp_local_system(conn: &Connection) {
        db::settings::set(conn, db::config_store::LOCAL_SYSTEM_ID_SETTING, HERE).unwrap();
    }

    fn with_db(f: impl FnOnce(&Connection)) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = db::open_default().unwrap();
            stamp_local_system(&conn);
            f(&conn);
        });
    }

    fn new<'a>(
        instance: &'a str,
        url: &'a str,
        protocol: &'a str,
        tags: &'a [String],
    ) -> NewEndpoint<'a> {
        NewEndpoint {
            instance,
            url,
            protocol,
            tags,
            label: None,
        }
    }

    #[test]
    fn protocol_and_tags_are_lowercase_tokens() {
        assert_eq!(
            validate_protocol(" OpenAI-Compatible ").unwrap(),
            "openai-compatible"
        );
        assert!(validate_protocol("").is_err());
        assert!(validate_protocol("has space").is_err());
        let tags = validate_tags(&["LLM".into(), "llm".into(), "gpu".into()]).unwrap();
        assert_eq!(tags.into_iter().collect::<Vec<_>>(), vec!["gpu", "llm"]);
        assert!(validate_tags(&["".into()]).is_err());
    }

    #[test]
    fn an_endpoint_round_trips_by_instance_name_or_id() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "freyr", true)).unwrap();
            let inst = resolve_instance("ollama/main").unwrap();
            assert!(utils::id::is_uuidv7(&inst.id));
            assert_eq!(resolve_instance(&inst.id).unwrap(), inst);

            let tags = vec!["llm".to_string()];
            let mut n = new("ollama/main", "http://10.0.10.21:1234/v1", "ollama", &tags);
            n.label = Some("  gpu box ");
            let ep = create(conn, n).unwrap();
            assert!(utils::id::is_uuidv7(&ep.id));
            assert_eq!(ep.instance_id, inst.id);
            assert_eq!(ep.label.as_deref(), Some("gpu box"));
            assert_eq!(list(conn, Some(&inst.id)).unwrap(), vec![ep.clone()]);

            let (updated, applied) = update(
                conn,
                &ep.id,
                EndpointPatch {
                    protocol: Some("openai-compatible"),
                    label: Some(""),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(applied, vec!["protocol", "label"]);
            assert_eq!(updated.protocol, "openai-compatible");
            assert_eq!(updated.label, None);
            assert_eq!(list(conn, None).unwrap(), vec![updated]);

            let (cleared, _) = update(
                conn,
                &ep.id,
                EndpointPatch {
                    tags: Some(&[]),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(cleared.tags.is_empty());

            assert!(update(conn, &ep.id, EndpointPatch::default()).is_err());
            assert!(delete(conn, &ep.id).unwrap());
            assert!(list(conn, None).unwrap().is_empty());
        });
    }

    #[test]
    fn create_refuses_until_this_system_has_an_id() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = db::open_default().unwrap();
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            let refused = create(&conn, new("ollama/main", "https://a.example", "http", &[]));
            assert!(refused.unwrap_err().to_string().contains("no id yet"));
            stamp_local_system(&conn);
            let ep = create(&conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            assert_eq!(ep.origin_system_id, HERE);
        });
    }

    #[test]
    fn create_refuses_an_unknown_instance_or_invalid_fields() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            assert!(create(conn, new("nope/x", "https://a.example", "http", &[])).is_err());
            assert!(
                create(
                    conn,
                    new("ollama/main", "https://u:p@a.example", "http", &[])
                )
                .is_err()
            );
            assert!(create(conn, new("ollama/main", "https://a.example", "", &[])).is_err());
            assert!(list(conn, None).unwrap().is_empty());
        });
    }

    #[test]
    fn llm_providers_are_llm_tagged_or_openai_compatible_on_live_instances() {
        with_db(|conn| {
            let freyr = utils::id::new();
            db::mesh::peerdb::upsert_peer(conn, &freyr, "freyr", "freyr.example", 8099, None, "")
                .unwrap();
            endpoint_db::insert(&instance("ollama/main", "freyr", true)).unwrap();
            endpoint_db::insert(&instance("vllm/off", "baldur", false)).unwrap();
            endpoint_db::insert(&instance("unknown/main", "no-such-host", true)).unwrap();
            assert_eq!(
                crate::system_id::resolve(conn, &freyr),
                Some(freyr.parse().unwrap())
            );
            assert_eq!(crate::system_id::resolve(conn, &utils::id::new()), None);
            endpoint_db::insert(&instance("syncthing/main", "", true)).unwrap();
            let llm = vec!["llm".to_string()];
            let tagged = create(
                conn,
                new("ollama/main", "http://127.0.0.1:11434", "ollama", &llm),
            )
            .unwrap();
            let compat = create(
                conn,
                new(
                    "syncthing/main",
                    "https://openai.example.com/v1",
                    OPENAI_COMPATIBLE,
                    &[],
                ),
            )
            .unwrap();
            create(
                conn,
                new("syncthing/main", "https://sync.example.com", "http", &[]),
            )
            .unwrap();
            create(
                conn,
                new(
                    "vllm/off",
                    "https://vllm.example.com/v1",
                    OPENAI_COMPATIBLE,
                    &[],
                ),
            )
            .unwrap();
            let unresolved = create(
                conn,
                new(
                    "unknown/main",
                    "https://unknown.example.com/v1",
                    OPENAI_COMPATIBLE,
                    &[],
                ),
            )
            .unwrap();

            create(
                conn,
                new(
                    "unknown/main",
                    "http://localhost:1234",
                    OPENAI_COMPATIBLE,
                    &[],
                ),
            )
            .unwrap_err();

            let mut got = llm_providers(conn).unwrap();
            got.sort_by(|a, b| a.base_url.cmp(&b.base_url));
            let ollama = resolve_instance("ollama/main").unwrap();
            let sync = resolve_instance("syncthing/main").unwrap();
            let unknown = resolve_instance("unknown/main").unwrap();
            assert_eq!(
                got,
                vec![
                    LlmProvider {
                        provider_id: tagged.id,
                        instance_id: ollama.id,
                        system_id: Some(freyr.parse().unwrap()),
                        base_url: "http://127.0.0.1:11434".into(),
                        protocol: "ollama".into(),
                    },
                    LlmProvider {
                        provider_id: compat.id,
                        instance_id: sync.id,
                        system_id: None,
                        base_url: "https://openai.example.com/v1".into(),
                        protocol: OPENAI_COMPATIBLE.into(),
                    },
                    LlmProvider {
                        provider_id: unresolved.id,
                        instance_id: unknown.id,
                        system_id: None,
                        base_url: "https://unknown.example.com/v1".into(),
                        protocol: OPENAI_COMPATIBLE.into(),
                    },
                ]
            );
        });
    }

    #[test]
    fn deleting_an_instance_takes_its_endpoints_with_it() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            endpoint_db::insert(&instance("vllm/main", "", true)).unwrap();
            let doomed = resolve_instance("ollama/main").unwrap();
            create(conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            let kept = create(conn, new("vllm/main", "https://b.example", "http", &[])).unwrap();

            assert!(crate::service_instance::remove(conn, "ollama/main").unwrap());
            assert_eq!(list(conn, None).unwrap(), vec![kept.clone()]);
            assert!(store::list(conn, Some(&doomed.id)).unwrap().is_empty());
            assert!(!crate::service_instance::remove(conn, "ollama/main").unwrap());

            assert!(crate::service_instance::remove(conn, &kept.instance_id).unwrap());
            assert!(list(conn, None).unwrap().is_empty());
            assert!(resolve_instance("vllm/main").is_err());
        });
    }

    #[test]
    fn a_corrupt_instance_row_does_not_hide_its_siblings() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "freyr", true)).unwrap();
            endpoint_db::insert(&instance("vllm/broken", "", true)).unwrap();
            endpoint_db::insert(&instance("lmstudio/old", "", true)).unwrap();
            conn.execute(
                "UPDATE endpoints SET config = '{not json' WHERE name = 'vllm/broken'",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE endpoints SET config = '{\"host\": 5, \"runtime\": \"docker\"}' WHERE name = 'lmstudio/old'",
                [],
            )
            .unwrap();

            let names: Vec<String> = instances().unwrap().into_iter().map(|i| i.name).collect();
            assert_eq!(names, vec!["lmstudio/old", "ollama/main"]);
            let retyped = endpoint_db::get("lmstudio/old").unwrap().unwrap();
            assert_eq!(
                (retyped.host.as_str(), retyped.runtime.as_str()),
                ("", "docker")
            );
            assert!(endpoint_db::get("vllm/broken").is_err());
        });
    }

    #[test]
    fn endpoints_of_a_vanished_instance_are_not_listed() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            create(conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            endpoint_db::remove("ollama/main").unwrap();
            assert!(list(conn, None).unwrap().is_empty());
        });
    }

    #[test]
    fn endpoint_verbs_register_with_read_list_and_admin_gated_writes() {
        let names = dispatch::names();
        for verb in ["list", "create", "update", "delete"] {
            let name = format!("service.instance.endpoint.{verb}");
            assert!(names.contains(&name.as_str()), "missing {name}");
        }
        assert_eq!(
            dispatch::required_role("service.instance.endpoint.list"),
            Some("read")
        );
        let gated = dispatch::execute_gated_names();
        for verb in ["create", "update", "delete"] {
            let name = format!("service.instance.endpoint.{verb}");
            assert_eq!(dispatch::required_role(&name), Some("admin"), "{name}");
            assert!(gated.contains(&name.as_str()), "{name} must accept dryRun");
        }
        assert!(!gated.contains(&"service.instance.endpoint.list"));
    }

    #[test]
    fn instance_delete_is_admin_gated_and_accepts_dry_run() {
        let gated = dispatch::execute_gated_names();
        assert_eq!(
            dispatch::required_role("service.instance.delete"),
            Some("admin")
        );
        assert!(gated.contains(&"service.instance.delete"));
        for read in ["service.instance.list", "service.instance.detail"] {
            assert!(!gated.contains(&read), "{read} must not be execute-gated");
        }
    }

    #[test]
    fn instance_list_and_detail_show_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = db::open_default().unwrap();
            stamp_local_system(&conn);
            endpoint_db::insert(&instance("ollama/main", "freyr", true)).unwrap();
            endpoint_db::insert(&instance("syncthing/main", "", true)).unwrap();
            let ep = create(
                &conn,
                new("ollama/main", "http://10.0.10.21:1234", "lmstudio", &[]),
            )
            .unwrap();
            drop(conn);
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config {
                anthropic_api_key: None,
                lmstudio_url: String::new(),
                ollama_url: String::new(),
                default_model: contract::config::Model::LMStudio {
                    id: String::new(),
                    url: String::new(),
                },
                app_dir: dir.path().to_path_buf(),
                memory_root: dir.path().to_path_buf(),
                db_path: dir.path().join("t.db"),
                ports: Default::default(),
            }));
            let listed = rt
                .block_on(dispatch::dispatch(
                    "service.instance.list",
                    serde_json::json!({}),
                    &ctx,
                ))
                .unwrap();
            let rows = listed["endpoints"].as_array().unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["name"], "ollama/main");
            assert_eq!(rows[0]["endpoints"][0]["id"], ep.id.as_str());
            assert_eq!(rows[1]["endpoints"].as_array().unwrap().len(), 0);

            let detail = rt
                .block_on(dispatch::dispatch(
                    "service.instance.detail",
                    serde_json::json!({"name": "ollama/main"}),
                    &ctx,
                ))
                .unwrap();
            assert_eq!(
                detail["endpoint"]["endpoints"][0]["url"],
                "http://10.0.10.21:1234"
            );
            assert_eq!(detail["endpoint"]["id"], ep.instance_id.as_str());

            let by_id = rt
                .block_on(dispatch::dispatch(
                    "service.instance.detail",
                    serde_json::json!({"name": ep.instance_id}),
                    &ctx,
                ))
                .unwrap();
            assert_eq!(by_id["endpoint"]["name"], "ollama/main");
        });
    }
}

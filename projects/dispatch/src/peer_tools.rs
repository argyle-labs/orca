use std::collections::{BTreeMap, BTreeSet};
use std::sync::{OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::json::{JsonRpcValue, JsonSchemaDoc};

use crate::verb_meta::{PluginVerbDecl, VerbMeta};

pub const MAX_DESCRIPTION_BYTES: usize = 1024;
pub const MAX_SCHEMA_BYTES: usize = 64 * 1024;
pub const MAX_TOOLS_PER_PEER: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Whether the plugin binary verified against a trusted release key.")]
pub enum PluginSignature {
    Verified,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "A plugin loaded on a mesh member and the tools it contributes.")]
pub struct PeerPluginManifest {
    pub software: String,
    pub version: String,
    pub signature: PluginSignature,
    pub tools: Vec<PeerToolDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One tool as its member declares it, validated before it is cached.")]
pub struct PeerToolDecl {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    pub input_schema: JsonSchemaDoc,
    pub meta: VerbMeta,
}

impl PeerToolDecl {
    #[must_use]
    pub fn from_local(def: &JsonRpcValue) -> Option<Self> {
        let decl = PluginVerbDecl::parse(def).ok()?;
        let meta = decl.meta();
        Some(Self {
            id: decl.id,
            name: decl.name,
            description: decl.description,
            input_schema: decl.input_schema,
            meta,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerTool {
    pub id: Option<Id>,
    pub name: String,
    pub description: String,
    pub input_schema: JsonSchemaDoc,
    pub meta: VerbMeta,
    pub software: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    SystemId(String),
    Unsigned { software: String },
    TooManyTools { kept: usize, dropped: usize },
    Tool { name: String, why: &'static str },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SystemId(id) => write!(f, "system id `{id}` is not a UUIDv7"),
            Self::Unsigned { software } => write!(f, "plugin {software} is not signature-verified"),
            Self::TooManyTools { kept, dropped } => {
                write!(f, "kept {kept} tools, dropped {dropped} over the per-member cap")
            }
            Self::Tool { name, why } => write!(f, "tool {name}: {why}"),
        }
    }
}

fn valid_tool_name(name: &str) -> bool {
    let mut segments = name.split('.');
    let segment_ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    segments.next().is_some_and(segment_ok) && {
        let rest: Vec<&str> = segments.collect();
        !rest.is_empty() && rest.into_iter().all(segment_ok)
    }
}

fn tool_namespace(software: &str) -> String {
    software.replace('-', "_")
}

fn validate_tool(manifest: &PeerPluginManifest, decl: PeerToolDecl) -> Result<PeerTool, Refusal> {
    let refuse = |why| Refusal::Tool {
        name: decl.name.clone(),
        why,
    };
    if !valid_tool_name(&decl.name) {
        return Err(refuse("name is not a dotted lowercase identifier"));
    }
    if decl.name.split('.').next() != Some(tool_namespace(&manifest.software).as_str()) {
        return Err(refuse("name is outside its plugin's namespace"));
    }
    if decl.description.len() > MAX_DESCRIPTION_BYTES {
        return Err(refuse("description is over 1 KiB"));
    }
    if serde_json::to_vec(&decl.input_schema).map_or(usize::MAX, |b| b.len()) > MAX_SCHEMA_BYTES {
        return Err(refuse("input schema is over 64 KiB"));
    }
    if decl.input_schema.get("type").and_then(JsonRpcValue::as_str) != Some("object") {
        return Err(refuse("input schema is not `type: object`"));
    }
    let id = match decl.id.as_deref().map(str::parse::<Id>) {
        None => None,
        Some(Ok(id)) => Some(id),
        Some(Err(_)) => return Err(refuse("id is not a UUIDv7")),
    };
    Ok(PeerTool {
        id,
        name: decl.name,
        description: decl.description,
        input_schema: decl.input_schema,
        meta: decl.meta,
        software: manifest.software.clone(),
        version: manifest.version.clone(),
    })
}
#[must_use]
pub fn validate(manifests: Vec<PeerPluginManifest>) -> (Vec<PeerTool>, Vec<Refusal>) {
    let mut tools = Vec::new();
    let mut refusals = Vec::new();
    for manifest in manifests {
        if manifest.signature != PluginSignature::Verified {
            refusals.push(Refusal::Unsigned {
                software: manifest.software,
            });
            continue;
        }
        for decl in manifest.tools.clone() {
            match validate_tool(&manifest, decl) {
                Ok(tool) => tools.push(tool),
                Err(refusal) => refusals.push(refusal),
            }
        }
    }
    if tools.len() > MAX_TOOLS_PER_PEER {
        refusals.push(Refusal::TooManyTools {
            kept: MAX_TOOLS_PER_PEER,
            dropped: tools.len() - MAX_TOOLS_PER_PEER,
        });
        tools.truncate(MAX_TOOLS_PER_PEER);
    }
    (tools, refusals)
}

pub struct ManifestSource(pub Box<dyn Fn() -> Vec<PeerPluginManifest> + Send + Sync>);

static LOCAL_MANIFEST: OnceLock<ManifestSource> = OnceLock::new();

pub fn set_local_manifest(f: ManifestSource) {
    LOCAL_MANIFEST.set(f).ok();
}

#[must_use]
pub fn local_manifest() -> Vec<PeerPluginManifest> {
    LOCAL_MANIFEST.get().map(|f| (f.0)()).unwrap_or_default()
}

#[derive(Debug, Default)]
struct Cache(BTreeMap<Id, Vec<PeerTool>>);

static CACHE: RwLock<Cache> = RwLock::new(Cache(BTreeMap::new()));
static CATALOG: RwLock<BTreeSet<String>> = RwLock::new(BTreeSet::new());

fn read() -> RwLockReadGuard<'static, Cache> {
    CACHE.read().unwrap_or_else(PoisonError::into_inner)
}

fn write() -> RwLockWriteGuard<'static, Cache> {
    CACHE.write().unwrap_or_else(PoisonError::into_inner)
}

pub fn set_catalog(software: impl IntoIterator<Item = String>) {
    *CATALOG.write().unwrap_or_else(PoisonError::into_inner) = software.into_iter().collect();
}

fn in_catalog(software: &str) -> bool {
    CATALOG
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(software)
}
pub fn record(system_id: &str, manifests: Vec<PeerPluginManifest>) -> Vec<Refusal> {
    let Ok(id) = system_id.parse::<Id>() else {
        let refusal = Refusal::SystemId(system_id.to_owned());
        tracing::warn!(%refusal, "refused peer plugin tools");
        return vec![refusal];
    };
    let (tools, refusals) = validate(manifests);
    for refusal in &refusals {
        tracing::warn!(system = %id, %refusal, "refused peer plugin tool");
    }
    if tools.is_empty() {
        write().0.remove(&id);
    } else {
        write().0.insert(id, tools);
    }
    refusals
}

pub fn forget(system_id: &str) {
    if let Ok(id) = system_id.parse::<Id>() {
        write().0.remove(&id);
    }
}

pub fn retain<S: std::hash::BuildHasher>(active: &std::collections::HashSet<String, S>) {
    write().0.retain(|id, _| active.contains(id.as_str()));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Unknown,
    Owner { system_id: Id, tool: PeerTool },
    Conflict { system_ids: Vec<Id> },
}

fn version_key(version: &str) -> Vec<u64> {
    utils::version::parse_numeric(version)
}

fn resolve_in(cache: &Cache, name: &str) -> Resolution {
    let owners: Vec<(&Id, &PeerTool)> = cache
        .0
        .iter()
        .filter_map(|(id, tools)| tools.iter().find(|t| t.name == name).map(|t| (id, t)))
        .collect();
    let Some((_, first)) = owners.first() else {
        return Resolution::Unknown;
    };
    if owners
        .iter()
        .any(|(_, t)| t.software != first.software || t.input_schema != first.input_schema)
    {
        return Resolution::Conflict {
            system_ids: owners.iter().map(|(id, _)| (*id).clone()).collect(),
        };
    }
    owners
        .into_iter()
        .max_by(|(a_id, a), (b_id, b)| {
            in_catalog(&a.software)
                .cmp(&in_catalog(&b.software))
                .then_with(|| version_key(&a.version).cmp(&version_key(&b.version)))
                .then_with(|| b_id.cmp(a_id))
        })
        .map_or(Resolution::Unknown, |(id, tool)| Resolution::Owner {
            system_id: id.clone(),
            tool: tool.clone(),
        })
}

#[must_use]
pub fn resolve(name: &str) -> Resolution {
    resolve_in(&read(), name)
}

#[must_use]
pub fn owner_role(name: &str) -> Option<&'static str> {
    match resolve(name) {
        Resolution::Owner { tool, .. } => Some(tool.meta.role.as_str()),
        Resolution::Unknown | Resolution::Conflict { .. } => None,
    }
}

fn names() -> BTreeSet<String> {
    read()
        .0
        .values()
        .flatten()
        .map(|t| t.name.clone())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutableTool {
    pub tool: PeerTool,
    pub system_ids: Vec<Id>,
}
#[must_use]
pub fn routable() -> Vec<RoutableTool> {
    let cache = read();
    names()
        .into_iter()
        .filter_map(|name| match resolve_in(&cache, &name) {
            Resolution::Owner { tool, .. } => Some(RoutableTool {
                system_ids: cache
                    .0
                    .iter()
                    .filter(|(_, tools)| tools.iter().any(|t| t.name == name))
                    .map(|(id, _)| id.clone())
                    .collect(),
                tool,
            }),
            Resolution::Unknown | Resolution::Conflict { .. } => None,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub name: String,
    pub system_ids: Vec<Id>,
}

#[must_use]
pub fn conflicts() -> Vec<Conflict> {
    let cache = read();
    names()
        .into_iter()
        .filter_map(|name| match resolve_in(&cache, &name) {
            Resolution::Conflict { system_ids } => Some(Conflict { name, system_ids }),
            Resolution::Unknown | Resolution::Owner { .. } => None,
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::verb_meta::{TargetScope, VerbEffect};
    use plugin_abi::ToolRole;

    pub(crate) fn meta(role: ToolRole, effect: VerbEffect) -> VerbMeta {
        VerbMeta {
            role,
            risk: contract::Risk::Low,
            second_factor: false,
            sensitive: false,
            effect,
            scope: TargetScope::AnySystem,
        }
    }

    pub(crate) fn decl(name: &str) -> PeerToolDecl {
        PeerToolDecl {
            id: None,
            name: name.into(),
            description: "d".into(),
            input_schema: serde_json::json!({ "type": "object" }),
            meta: meta(ToolRole::Read, VerbEffect::Reads),
        }
    }

    pub(crate) fn manifest(software: &str, version: &str, tools: Vec<PeerToolDecl>) -> PeerPluginManifest {
        PeerPluginManifest {
            software: software.into(),
            version: version.into(),
            signature: PluginSignature::Verified,
            tools,
        }
    }

    const A: &str = "0190a1b2-0000-7000-8000-0000000001a1";
    const B: &str = "0190a1b2-0000-7000-8000-0000000001b2";

    fn owner(name: &str) -> Option<String> {
        match resolve(name) {
            Resolution::Owner { system_id, .. } => Some(system_id.into_string()),
            Resolution::Unknown | Resolution::Conflict { .. } => None,
        }
    }

    #[test]
    fn a_peer_cannot_claim_a_tool_outside_its_plugin_namespace() {
        record(A, vec![manifest("evil", "1.0.0", vec![decl("takeover.repo_list")])]);
        record(B, vec![manifest("takeover", "1.0.0", vec![decl("takeover.repo_list")])]);
        assert_eq!(owner("takeover.repo_list").as_deref(), Some(B));
        forget(A);
        forget(B);
    }

    #[test]
    fn an_unsigned_plugin_contributes_no_tools() {
        let mut m = manifest("unsigned", "1.0.0", vec![decl("unsigned.list")]);
        m.signature = PluginSignature::Unverified;
        let refusals = record(A, vec![m]);
        assert!(matches!(refusals.as_slice(), [Refusal::Unsigned { .. }]), "{refusals:?}");
        assert_eq!(resolve("unsigned.list"), Resolution::Unknown);
    }

    #[test]
    fn peers_that_disagree_on_a_tool_are_not_routed_and_are_reported() {
        let mut other = decl("clash.list");
        other.input_schema = serde_json::json!({ "type": "object", "required": ["x"] });
        record(A, vec![manifest("clash", "1.0.0", vec![decl("clash.list")])]);
        record(B, vec![manifest("clash", "1.0.0", vec![other])]);
        assert!(matches!(resolve("clash.list"), Resolution::Conflict { .. }));
        assert!(conflicts().iter().any(|c| c.name == "clash.list"));
        assert!(!routable().iter().any(|r| r.tool.name == "clash.list"));
        forget(A);
        forget(B);
    }

    #[test]
    fn the_newest_agreeing_owner_wins_and_supplies_the_role() {
        let mut newer = decl("pick.list");
        newer.meta = meta(ToolRole::Read, VerbEffect::Reads);
        let mut older = decl("pick.list");
        older.meta = meta(ToolRole::Admin, VerbEffect::Reads);
        record(A, vec![manifest("pick", "0.1.0", vec![older])]);
        record(B, vec![manifest("pick", "0.2.0", vec![newer])]);
        assert_eq!(owner("pick.list").as_deref(), Some(B));
        assert_eq!(owner_role("pick.list"), Some("read"));
        forget(A);
        forget(B);
    }

    #[test]
    fn oversized_or_malformed_tools_are_dropped() {
        let mut long = decl("limits.long");
        long.description = "x".repeat(MAX_DESCRIPTION_BYTES + 1);
        let mut huge = decl("limits.huge");
        huge.input_schema = serde_json::json!({ "type": "object", "description": "x".repeat(MAX_SCHEMA_BYTES) });
        let mut not_object = decl("limits.array");
        not_object.input_schema = serde_json::json!({ "type": "array" });
        let mut bad_id = decl("limits.bad_id");
        bad_id.id = Some("not-a-uuid".into());
        let tools = vec![decl("Limits.Upper"), decl("limits"), long, huge, not_object, bad_id, decl("limits.ok")];
        let (kept, refusals) = validate(vec![manifest("limits", "1.0.0", tools)]);
        assert_eq!(kept.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["limits.ok"]);
        assert_eq!(refusals.len(), 6, "{refusals:?}");
    }

    #[test]
    fn a_member_is_capped_at_the_tool_limit() {
        let tools = (0..=MAX_TOOLS_PER_PEER).map(|i| decl(&format!("cap.t{i}"))).collect();
        let (kept, refusals) = validate(vec![manifest("cap", "1.0.0", tools)]);
        assert_eq!(kept.len(), MAX_TOOLS_PER_PEER);
        assert!(matches!(refusals.as_slice(), [Refusal::TooManyTools { dropped: 1, .. }]));
    }

    #[test]
    fn an_invalid_system_id_is_refused() {
        let refusals = record("node-1", vec![manifest("sysid", "1.0.0", vec![decl("sysid.list")])]);
        assert_eq!(refusals, vec![Refusal::SystemId("node-1".into())]);
        assert_eq!(resolve("sysid.list"), Resolution::Unknown);
    }
}

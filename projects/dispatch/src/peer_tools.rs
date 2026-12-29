use std::collections::BTreeMap;
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use plugin_abi::ToolRole;
use utils::json::{JsonRpcValue, JsonSchemaDoc};

#[derive::orca_struct(
    eq,
    description = "One tool a plugin loaded on a mesh member contributes."
)]
pub struct PeerPluginTool {
    #[orca(
        optional,
        description = "The tool's committed UUIDv7, when its plugin declares one."
    )]
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    pub input_schema: JsonSchemaDoc,
    pub role: ToolRole,
}

impl PeerPluginTool {
    fn from_def(def: &JsonRpcValue) -> Option<Self> {
        let name = def.get("name")?.as_str()?.to_owned();
        let role = ToolRole::parse(def.get("role")?.as_str()?)?;
        let id = def
            .get("id")
            .and_then(JsonRpcValue::as_str)
            .filter(|id| utils::id::is_uuidv7(id))
            .map(str::to_owned);
        Some(Self {
            id,
            name,
            description: def
                .get("description")
                .and_then(JsonRpcValue::as_str)
                .unwrap_or_default()
                .to_owned(),
            input_schema: def
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({ "type": "object" })),
            role,
        })
    }
}
#[must_use]
pub fn local_plugin_tools() -> Vec<PeerPluginTool> {
    crate::registry::dynamic_tool_defs()
        .iter()
        .filter_map(PeerPluginTool::from_def)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerTool {
    pub tool: PeerPluginTool,
    pub system_ids: Vec<String>,
}

type Cache = BTreeMap<String, Vec<PeerPluginTool>>;

static CACHE: RwLock<Cache> = RwLock::new(BTreeMap::new());

fn read() -> RwLockReadGuard<'static, Cache> {
    CACHE.read().unwrap_or_else(PoisonError::into_inner)
}

fn write() -> RwLockWriteGuard<'static, Cache> {
    CACHE.write().unwrap_or_else(PoisonError::into_inner)
}
pub fn record(system_id: &str, tools: Vec<PeerPluginTool>) {
    if !utils::id::is_uuidv7(system_id) {
        return;
    }
    let mut cache = write();
    let changed = if tools.is_empty() {
        cache.remove(system_id).is_some()
    } else if cache.get(system_id) == Some(&tools) {
        false
    } else {
        cache.insert(system_id.to_owned(), tools);
        true
    };
    drop(cache);
    if changed {
        contract::catalog_generation::bump();
    }
}

pub fn forget(system_id: &str) {
    if write().remove(system_id).is_some() {
        contract::catalog_generation::bump();
    }
}
pub fn retain<S: std::hash::BuildHasher>(active: &std::collections::HashSet<String, S>) {
    let mut cache = write();
    let before = cache.len();
    cache.retain(|id, _| active.contains(id));
    let changed = cache.len() != before;
    drop(cache);
    if changed {
        contract::catalog_generation::bump();
    }
}
#[must_use]
pub fn peer_tools() -> Vec<PeerTool> {
    let mut by_name: BTreeMap<String, PeerTool> = BTreeMap::new();
    for (system_id, tools) in read().iter() {
        for tool in tools {
            by_name
                .entry(tool.name.clone())
                .or_insert_with(|| PeerTool {
                    tool: tool.clone(),
                    system_ids: Vec::new(),
                })
                .system_ids
                .push(system_id.clone());
        }
    }
    by_name.into_values().collect()
}
#[must_use]
pub fn owners(name: &str) -> Vec<String> {
    read()
        .iter()
        .filter(|(_, tools)| tools.iter().any(|t| t.name == name))
        .map(|(id, _)| id.clone())
        .collect()
}
#[must_use]
pub fn role(name: &str) -> Option<&'static str> {
    read()
        .values()
        .flatten()
        .filter(|t| t.name == name)
        .map(|t| t.role)
        .max()
        .map(ToolRole::as_str)
}

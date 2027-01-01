use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

use contract::resource::ChangeOp;
use serde_json::Value;

use super::scope::{GrantVerb, Grantable, allows};

pub const MAX_ROWS_PER_MESH: usize = 10_000;

#[derive(Debug, Default)]
pub struct RemoteCache {
    rows: BTreeMap<(String, Grantable), BTreeMap<String, Value>>,
}

impl RemoteCache {
    pub fn apply(
        &mut self,
        mesh: &str,
        resource: Grantable,
        id: &str,
        op: ChangeOp,
        value: Option<Value>,
    ) {
        let rows = self.rows.entry((mesh.to_owned(), resource)).or_default();
        match (op, value) {
            (ChangeOp::Upsert, Some(mut value)) => {
                if rows.len() >= MAX_ROWS_PER_MESH && !rows.contains_key(id) {
                    return;
                }
                value["mesh"] = Value::String(mesh.to_owned());
                rows.insert(id.to_owned(), value);
            }
            (ChangeOp::Resync, _) => rows.clear(),
            (ChangeOp::Upsert | ChangeOp::Delete | ChangeOp::Leave, _) => {
                rows.remove(id);
            }
        }
    }

    pub fn forget(&mut self, mesh: &str) {
        self.rows.retain(|(m, _), _| m != mesh);
    }

    #[must_use]
    pub fn values(&self, resource: Grantable, mesh: &str) -> Vec<Value> {
        self.rows
            .get(&(mesh.to_owned(), resource))
            .map(|rows| rows.values().cloned().collect())
            .unwrap_or_default()
    }
}

pub static CACHE: LazyLock<RwLock<RemoteCache>> = LazyLock::new(RwLock::default);

#[must_use]
pub fn readable_meshes(resource: Grantable) -> Vec<String> {
    super::registry::read(|r| {
        r.links()
            .filter(|l| l.state() == super::link::LinkState::Active)
            .filter(|l| allows(l.received(), resource, GrantVerb::Read))
            .map(|l| l.remote.mesh_id.clone())
            .collect()
    })
    .unwrap_or_default()
}

#[must_use]
pub fn remote_values(resource: Grantable, mesh: &str) -> Vec<Value> {
    if !readable_meshes(resource).iter().any(|m| m == mesh) {
        return Vec::new();
    }
    CACHE
        .read()
        .map(|cache| cache.values(resource, mesh))
        .unwrap_or_default()
}

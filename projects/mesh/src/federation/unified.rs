use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};
use utils::json::ReplicaJson;

use contract::resource::ChangeOp;

use super::scope::{GrantVerb, Grantable, allows};

pub const MAX_ROWS_PER_MESH: usize = 10_000;

#[orca::object(no_schema, eq)]
pub struct FederatedChange {
    pub resource: Grantable,
    pub id: String,
    pub op: ChangeOp,
    pub value: Option<ReplicaJson>,
}

#[derive(Debug, Default)]
pub struct RemoteCache {
    rows: BTreeMap<(String, Grantable), BTreeMap<String, ReplicaJson>>,
}

impl RemoteCache {
    pub fn apply(&mut self, mesh: &str, change: FederatedChange) {
        let rows = self
            .rows
            .entry((mesh.to_owned(), change.resource))
            .or_default();
        match (change.op, change.value) {
            (ChangeOp::Upsert, Some(mut value)) => {
                if rows.len() >= MAX_ROWS_PER_MESH && !rows.contains_key(&change.id) {
                    return;
                }
                if let Some(fields) = value.as_object_mut() {
                    fields.insert("mesh".to_owned(), ReplicaJson::String(mesh.to_owned()));
                }
                rows.insert(change.id, value);
            }
            (ChangeOp::Resync, _) => rows.clear(),
            (ChangeOp::Ready, _) => {}
            (ChangeOp::Upsert | ChangeOp::Delete | ChangeOp::Leave, _) => {
                rows.remove(&change.id);
            }
        }
    }

    pub fn forget(&mut self, mesh: &str) {
        self.rows.retain(|(m, _), _| m != mesh);
    }

    #[must_use]
    pub fn values(&self, resource: Grantable, mesh: &str) -> Vec<ReplicaJson> {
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
pub fn remote_values(resource: Grantable, mesh: &str) -> Vec<ReplicaJson> {
    if !readable_meshes(resource).iter().any(|m| m == mesh) {
        return Vec::new();
    }
    CACHE
        .read()
        .map(|cache| cache.values(resource, mesh))
        .unwrap_or_default()
}

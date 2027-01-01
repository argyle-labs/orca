use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

use contract::resource::ChangeOp;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::scope::{GrantVerb, Grantable, allows};

pub const MAX_ROWS_PER_MESH: usize = 10_000;

pub trait HomeMesh {
    fn home_mesh(&self) -> &str;
}

#[orca::object(
    args,
    default,
    description = "Which mesh a list answers from; every mesh the caller can see when absent."
)]
pub struct MeshFilter {
    #[arg(long)]
    #[orca(optional)]
    pub mesh: Option<String>,
}

impl MeshFilter {
    #[must_use]
    pub fn admits(&self, mesh: &str) -> bool {
        self.mesh.as_deref().is_none_or(|wanted| wanted == mesh)
    }
}

#[must_use]
pub fn unify<T: HomeMesh>(local: Vec<T>, remote: Vec<T>, filter: &MeshFilter) -> Vec<T> {
    local
        .into_iter()
        .chain(remote)
        .filter(|row| filter.admits(row.home_mesh()))
        .collect()
}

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
    pub fn rows<T: DeserializeOwned>(&self, resource: Grantable, readable: &[String]) -> Vec<T> {
        self.rows
            .iter()
            .filter(|((mesh, r), _)| *r == resource && readable.contains(mesh))
            .flat_map(|(_, rows)| rows.values())
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect()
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
pub fn remote_rows<T: DeserializeOwned>(resource: Grantable) -> Vec<T> {
    let readable = readable_meshes(resource);
    CACHE
        .read()
        .map(|cache| cache.rows(resource, &readable))
        .unwrap_or_default()
}

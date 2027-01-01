use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, RwLock};

use anyhow::Result;
use contract::OrcaError;
use rusqlite::Connection;
use tokio::sync::broadcast::Receiver;

use super::link::{Link, SignedGrant};
use super::rows;

#[orca::object(
    eq,
    description = "A remote mesh CA this system accepts on mesh transport, for one link only."
)]
pub struct AdmittedPeer {
    pub link_id: String,
    pub mesh_id: String,
    pub ca_fp: String,
    pub routes: Vec<String>,
}

#[derive(Debug, Default)]
pub struct FederationRegistry {
    links: BTreeMap<String, Link>,
}

impl FederationRegistry {
    #[must_use]
    pub fn from_links(links: Vec<Link>) -> Self {
        Self {
            links: links.into_iter().map(|l| (l.id.clone(), l)).collect(),
        }
    }

    pub fn links(&self) -> impl Iterator<Item = &Link> {
        self.links.values()
    }

    pub fn get(&self, id: &str) -> Result<&Link> {
        self.links.get(id).ok_or_else(|| missing(id))
    }

    pub fn get_mut(&mut self, id: &str) -> Result<&mut Link> {
        self.links.get_mut(id).ok_or_else(|| missing(id))
    }

    pub fn insert(&mut self, link: Link) {
        self.links.insert(link.id.clone(), link);
    }

    #[must_use]
    pub fn by_mesh(&self, mesh_id: &str) -> Option<&Link> {
        self.links
            .values()
            .find(|l| l.remote.mesh_id == mesh_id && !l.revoked)
    }

    #[must_use]
    pub fn admitted(&self) -> Vec<AdmittedPeer> {
        self.links
            .values()
            .filter(|l| l.state() == super::link::LinkState::Active)
            .map(|l| AdmittedPeer {
                link_id: l.id.clone(),
                mesh_id: l.remote.mesh_id.clone(),
                ca_fp: l.remote.ca_fp.clone(),
                routes: l.remote.routes.clone(),
            })
            .collect()
    }

    #[must_use]
    pub fn admits(&self, link_id: &str, ca_fp: &str) -> bool {
        self.admitted()
            .iter()
            .any(|p| p.link_id == link_id && p.ca_fp == ca_fp)
    }
}

fn missing(id: &str) -> anyhow::Error {
    OrcaError::not_found(format!("no mesh link has the id `{id}`"))
        .with_code("meshes.not_found")
        .into()
}

struct LiveLink {
    registry: RwLock<Option<FederationRegistry>>,
    changes: Mutex<Receiver<&'static str>>,
}

static LIVE: LazyLock<LiveLink> = LazyLock::new(|| LiveLink {
    registry: RwLock::new(None),
    changes: Mutex::new(db::replicate::subscribe()),
});

fn load() -> Result<FederationRegistry> {
    db::pool::with_pooled_or_open(|conn| Ok(FederationRegistry::from_links(rows::links(conn)?)))
}

fn changed() -> bool {
    let Ok(mut rx) = LIVE.changes.lock() else {
        return true;
    };
    let mut seen = false;
    while let Ok(entity) = rx.try_recv() {
        seen |= entity == rows::LINKS || entity == rows::GRANTS;
    }
    seen
}

pub fn read<R>(f: impl FnOnce(&FederationRegistry) -> R) -> Result<R> {
    let stale = changed();
    {
        let guard = LIVE
            .registry
            .read()
            .map_err(|_| anyhow::anyhow!("federation registry is poisoned"))?;
        if let Some(registry) = guard.as_ref().filter(|_| !stale) {
            return Ok(f(registry));
        }
    }
    let registry = load()?;
    let out = f(&registry);
    if let Ok(mut guard) = LIVE.registry.write() {
        *guard = Some(registry);
    }
    Ok(out)
}

pub fn write<R>(f: impl FnOnce(&Connection, &mut FederationRegistry) -> Result<R>) -> Result<R> {
    let mut registry = load()?;
    let out = db::pool::with_pooled_or_open(|conn| f(conn, &mut registry))?;
    changed();
    if let Ok(mut guard) = LIVE.registry.write() {
        *guard = Some(registry);
    }
    Ok(out)
}

pub fn record_grant(conn: &Connection, link: &Link, inbound: bool) -> Result<()> {
    let grant: Option<&SignedGrant> = if inbound {
        link.inbound.as_ref()
    } else {
        link.outbound.as_ref()
    };
    grant.map_or(Ok(()), |g| rows::insert_grant(conn, &link.id, inbound, g))
}

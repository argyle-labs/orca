pub mod fill;
pub mod invite;
pub mod link;
pub mod registry;
pub mod resource;
pub mod rows;
pub mod scope;
pub mod unified;
pub mod wire;

#[cfg(test)]
mod tests;

use anyhow::Result;
use contract::resource::Method;
use contract::{CallerIdentity, OrcaError};

pub use link::{FederatedIdentity, TrustAnchor};
pub use registry::AdmittedPeer;

#[must_use]
pub fn admitted_peers() -> Vec<AdmittedPeer> {
    registry::read(registry::FederationRegistry::admitted).unwrap_or_default()
}

#[must_use]
pub fn admits(link_id: &str, ca_fp: &str) -> bool {
    registry::read(|r| r.admits(link_id, ca_fp)).unwrap_or(false)
}

pub fn authorize(
    who: &FederatedIdentity,
    resource: &str,
    method: Method,
) -> Result<CallerIdentity> {
    registry::read(|r| {
        r.by_mesh(&who.mesh_id)
            .or_else(|| r.links().find(|l| l.remote.mesh_id == who.mesh_id))
            .ok_or_else(|| {
                anyhow::Error::from(
                    OrcaError::forbidden(format!("mesh `{}` is not linked", who.mesh_id))
                        .with_code("federation.not_linked"),
                )
            })
            .and_then(|link| link.authorize(who, resource, method))
    })?
}

pub(crate) fn signing_key() -> Result<pki::BootstrapKey> {
    pki::load_or_init_bootstrap_key(&crate::pki_dir())
}

pub(crate) fn local_anchor(routes: Vec<String>) -> Result<TrustAnchor> {
    let own = crate::discovery::own_mesh().ok_or_else(|| {
        OrcaError::unavailable("this system has not formed a mesh yet").with_code("meshes.no_mesh")
    })?;
    Ok(TrustAnchor {
        mesh_id: own.mesh_id,
        mesh_name: own.mesh_name,
        ca_fp: own.mesh_fp,
        routes,
        signer_fp: pki::bootstrap_pubkey_fingerprint(&signing_key()?.verifying_key()),
    })
}

pub fn install() {
    plugin_toolkit::tool_registry::federation::set_source(
        plugin_toolkit::tool_registry::federation::FederationSource {
            local_mesh: || crate::discovery::own_mesh().map(|m| m.mesh_id),
            readable: |resource| {
                scope::Grantable::granted(resource)
                    .map(unified::readable_meshes)
                    .unwrap_or_default()
            },
            rows: |resource, mesh| {
                scope::Grantable::granted(resource)
                    .map(|r| unified::remote_values(r, mesh))
                    .unwrap_or_default()
            },
            forward: wire::forward,
        },
    );
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(fill::supervise());
    }
}

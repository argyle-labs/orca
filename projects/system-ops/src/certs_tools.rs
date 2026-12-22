//! `system.certs.list` — mesh cert + trust status for this host.
//!
//! Founder/member role, each mesh cert's days-remaining, the running orca
//! version, and the Tier-2 `secure` (secrets-storage) policy flag — one
//! read. The reframed home of the former `system.topology view=certs`.
//!
//! Lives in the `system` crate (not `mesh`): the cert-status reader was hoisted
//! into `utils::pki` (`mesh_cert_status`) and `secure` is a `db::mesh` read,
//! so this verb carries no mesh dependency — part of dissolving `system.topology`.
//! Peer-dispatchable, so `system certs list --peer <host>` reads a remote host's
//! cert status over the mesh (the handler runs on that host, reporting its own).

use derive_tool::orca_tool;

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Clone, Copy, Debug)]
pub struct SystemCertsListArgs {}

#[orca_tool(
    id = "4c84d53e-5e77-7431-aac8-edd86aa29c9c",
    domain = "system.certs",
    verb = "list",
    description = "Mesh cert inventory + trust/secrets status for the host this runs on. Pure filesystem read of the PKI dir, plus the DB-backed `secure` flag layered on top."
)]
fn system_certs_list(
    _args: SystemCertsListArgs,
    ctx: &contract::ToolCtx,
) -> utils::pki::MeshCertStatus {
    let pki_dir =
        contract::config::paths::pki_dir().unwrap_or_else(|_| ctx.config.app_dir.join("pki"));
    let mut out = utils::pki::mesh_cert_status(&pki_dir, utils::build_info::version());
    out.secure = db::pool::with_pooled_or_open(db::mesh::get_secure).unwrap_or(false);
    out
}

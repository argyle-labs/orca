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
fn system_certs_list(_args: SystemCertsListArgs, ctx: &contract::ToolCtx) -> pki::MeshCertStatus {
    let pki_dir =
        contract::config::paths::pki_dir().unwrap_or_else(|_| ctx.config.app_dir.join("pki"));
    let mut out = pki::mesh_cert_status(&pki_dir, utils::build_info::version());
    out.secure = db::pool::with_pooled_or_open(db::mesh::get_secure).unwrap_or(false);
    out
}

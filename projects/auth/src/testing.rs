use anyhow::Result;
use std::path::PathBuf;

pub fn member_pki() -> Result<PathBuf> {
    let pki = contract::config::paths::pki_dir()?;
    if !pki::mesh_server_cert_path(&pki).exists() {
        pki::init_mesh_ca(&pki, "member-a")?;
    }
    Ok(pki)
}

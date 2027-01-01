use anyhow::Result;
use std::path::PathBuf;

pub fn member_pki() -> Result<PathBuf> {
    let pki = contract::config::paths::pki_dir()?;
    if !pki::mesh_server_cert_path(&pki).exists() {
        pki::init_mesh_ca(&pki, "member-a")?;
    }
    Ok(pki)
}

#[cfg(test)]
pub(crate) fn with_db<R>(f: impl FnOnce() -> R) -> R {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).expect("migrate the test db");
    db::with_thread_db_path(&path, f)
}

#[cfg(test)]
pub(crate) fn seed_user(id: &str, role: &str) {
    db::pool::Db::process()
        .write(|c| {
            identities::users::insert(
                c,
                &identities::users::NewUser {
                    id,
                    username: id,
                    password_hash: "h",
                    role,
                    now: "t",
                },
            )
        })
        .expect("seed user");
}

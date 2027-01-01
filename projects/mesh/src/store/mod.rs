pub mod discovery;
pub mod legacy_ids;
pub mod membership;
pub mod peers;
pub mod reenroll;
pub mod registry;

pub use db::mesh::row_seal::{MeshCa, ca_fp, known_cas, verified_rank};
pub use db::mesh::{roster_generation, roster_written};
pub use discovery::*;
pub use legacy_ids::*;
pub use membership::*;
pub use peers::*;
pub use reenroll::*;
pub use registry::*;

fn roster() -> anyhow::Result<system::mesh_status::Roster> {
    let members = list_peers()?
        .into_iter()
        .map(|p| {
            let mut addresses: Vec<String> = peer_addresses(&p.peer_id)?
                .iter()
                .map(|r| r.value.clone())
                .collect();
            addresses.push(p.peer_addr);
            Ok(system::mesh_status::RosterMember {
                id: p.peer_id,
                hostname: p.peer_hostname,
                addresses,
                last_seen_at: p.last_seen_at,
                active: p.departed_at.is_none(),
            })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(system::mesh_status::Roster {
        members,
        secure: get_secure()?,
    })
}

inventory::submit! {
    system::mesh_status::RosterSource(roster)
}

pub async fn off_thread<R, F>(f: F) -> anyhow::Result<R>
where
    R: Send + 'static,
    F: FnOnce() -> anyhow::Result<R> + Send + 'static,
{
    let scoped = db::db_path_override_snapshot();
    tokio::task::spawn_blocking(move || match scoped {
        Some(path) => db::with_thread_db_path(&path, f),
        None => f(),
    })
    .await?
}

#[cfg(test)]
mod tests;

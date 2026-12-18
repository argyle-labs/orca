use anyhow::Result;

pub const LOCAL_PEER: &str = "local";

#[derive(Debug)]
pub struct Target {
    pub host: String,
    pub peer_id: String,
    pub peer_ref: String,
    pub is_local: bool,
}

pub fn fleet_targets() -> Result<Vec<Target>> {
    let local_id = system::host_identity::try_machine_id().ok_or_else(|| {
        anyhow::anyhow!("this system has no id: host identity was not initialized")
    })?;
    let peers = db::pool::with_pooled_or_open(db::mesh::list_peers)?;
    let remote: Vec<(String, String)> = peers
        .into_iter()
        .filter(|p| p.departed_at.is_none())
        .map(|p| (p.peer_hostname, p.peer_id))
        .collect();
    Ok(order_targets(
        remote,
        system::host_identity::cli_hostname_or_fallback(),
        local_id.to_owned(),
    ))
}

fn order_targets(
    remote: Vec<(String, String)>,
    local_host: String,
    local_id: String,
) -> Vec<Target> {
    let mut targets: Vec<Target> = remote
        .into_iter()
        .map(|(host, peer_id)| Target {
            host,
            peer_ref: peer_id.clone(),
            peer_id,
            is_local: false,
        })
        .collect();
    targets.push(Target {
        host: local_host,
        peer_id: local_id,
        peer_ref: LOCAL_PEER.to_owned(),
        is_local: true,
    });
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_targets_puts_local_last() {
        let remote = vec![
            ("kolvo".to_owned(), "id-kolvo".to_owned()),
            ("falko".to_owned(), "id-falko".to_owned()),
        ];
        let targets = order_targets(remote, "harlo".to_owned(), "id-harlo".to_owned());
        assert_eq!(targets.len(), 3);
        assert!(targets[..targets.len() - 1].iter().all(|t| !t.is_local));
        let last = targets.last().unwrap();
        assert!(last.is_local);
        assert_eq!(last.host, "harlo");
        assert_eq!(last.peer_ref, LOCAL_PEER);
        assert_eq!(last.peer_id, "id-harlo");
        assert!(targets.iter().all(|t| !t.peer_id.is_empty()));
        assert_eq!(targets[0].peer_ref, "id-kolvo");
        assert!(!targets[0].is_local);
    }

    #[test]
    fn order_targets_local_only_fleet() {
        let targets = order_targets(vec![], "solo".to_owned(), "id-solo".to_owned());
        assert_eq!(targets.len(), 1);
        assert!(targets[0].is_local);
        assert_eq!(targets[0].peer_id, "id-solo");
    }
}

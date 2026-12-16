//! Read-time `parent_peer_id` inference from TopologyClaims.
//!
//! Pure function, no IO. Called from `exec::list_enriched_impl`
//! after `system` fields are hydrated so the topology tree falls out of
//! a single locally-mirrored read.

use crate::mesh::MeshPeerDto;
use std::collections::HashMap;

/// Walk `peers` and fill in `system.parent_peer_id` + `parent_kind` for
/// every peer that any other peer claims via a matching MAC. Idempotent —
/// re-running on the same slice produces the same result.
pub fn infer(peers: &mut [MeshPeerDto]) {
    let mac_owner = mac_owner_index(peers);
    let host_index = host_index(peers);

    let mut by_runs_on: HashMap<usize, (String, String)> = HashMap::new();
    let mut by_emitter: HashMap<usize, (String, String)> = HashMap::new();
    for (emitter, claim, mac) in claimed_macs(peers) {
        let Some(child_id) = mac_owner.get(&mac.to_ascii_lowercase()) else {
            continue;
        };
        let Some(idx) = peers.iter().position(|p| &p.peer_id == child_id) else {
            continue;
        };
        let kind = parent_kind_for(&claim.kind).to_owned();
        match claim.runs_on.as_deref() {
            Some(runs_on) => {
                if let Some(parent) = host_index
                    .get(&host_key(runs_on))
                    .filter(|parent| *parent != child_id)
                {
                    by_runs_on
                        .entry(idx)
                        .or_insert_with(|| (parent.clone(), kind));
                }
            }
            None if claim.kind == "container" && &emitter.peer_id != child_id => {
                by_emitter
                    .entry(idx)
                    .or_insert_with(|| (emitter.peer_id.clone(), kind));
            }
            None => {}
        }
    }

    for (idx, peer) in peers.iter_mut().enumerate() {
        let Some(sys) = peer.system.as_mut() else {
            continue;
        };
        if sys.parent_peer_id.is_some() {
            continue;
        }
        if let Some((parent, kind)) = by_runs_on.get(&idx).or_else(|| by_emitter.get(&idx)) {
            sys.parent_peer_id = Some(parent.clone());
            sys.parent_kind = Some(kind.clone());
        }
    }
}

#[must_use]
pub fn guests(peers: &[MeshPeerDto]) -> Vec<crate::mesh::MeshGuest> {
    let mac_owner = mac_owner_index(peers);
    let host_index = host_index(peers);

    let mut chosen: std::collections::BTreeMap<(String, String), &contract::TopologyClaim> =
        std::collections::BTreeMap::new();
    for (_, claim) in claims(peers) {
        let is_guest = claim.kind == "lxc" || claim.kind == "vm";
        let is_member = claim
            .macs
            .iter()
            .any(|m| mac_owner.contains_key(&m.to_ascii_lowercase()));
        if !is_guest || is_member {
            continue;
        }
        let key = (claim.provider_instance.clone(), claim.id.clone());
        let keep_existing = chosen
            .get(&key)
            .is_some_and(|prev| prev.runs_on.is_some() || claim.runs_on.is_none());
        if !keep_existing {
            chosen.insert(key, claim);
        }
    }

    chosen
        .into_values()
        .map(|claim| {
            let parent_peer_id = claim
                .runs_on
                .as_deref()
                .and_then(|runs_on| host_index.get(&host_key(runs_on)).cloned());
            crate::mesh::MeshGuest {
                id: if claim.uuid.is_empty() {
                    format!("{}:{}", claim.provider_instance, claim.id)
                } else {
                    claim.uuid.clone()
                },
                kind: claim.kind.clone(),
                name: claim.name.clone(),
                state: claim.state.clone(),
                provider: claim.provider.clone(),
                provider_instance: claim.provider_instance.clone(),
                provider_id: claim.id.clone(),
                runs_on: claim.runs_on.clone(),
                parent_peer_id,
                macs: claim.macs.iter().map(|m| m.to_ascii_lowercase()).collect(),
            }
        })
        .collect()
}

fn claims(peers: &[MeshPeerDto]) -> impl Iterator<Item = (&MeshPeerDto, &contract::TopologyClaim)> {
    peers.iter().flat_map(|emitter| {
        emitter
            .system
            .iter()
            .flat_map(|sys| sys.claims.iter().flatten())
            .map(move |claim| (emitter, claim))
    })
}

fn claimed_macs(
    peers: &[MeshPeerDto],
) -> impl Iterator<Item = (&MeshPeerDto, &contract::TopologyClaim, &String)> {
    claims(peers)
        .flat_map(|(emitter, claim)| claim.macs.iter().map(move |mac| (emitter, claim, mac)))
}

fn mac_owner_index(peers: &[MeshPeerDto]) -> HashMap<String, String> {
    let mut mac_owner = HashMap::new();
    for p in peers {
        let Some(sys) = &p.system else { continue };
        for mac in &sys.macs {
            let key = mac.to_ascii_lowercase();
            if key.is_empty() || key == "00:00:00:00:00:00" {
                continue;
            }
            mac_owner.insert(key, p.peer_id.clone());
        }
    }
    mac_owner
}

fn host_index(peers: &[MeshPeerDto]) -> HashMap<String, String> {
    let mut index = HashMap::new();
    for p in peers {
        let names = std::iter::once(p.peer_id.as_str())
            .chain(std::iter::once(p.hostname.as_str()))
            .chain(p.system.as_ref().and_then(|s| s.hostname.as_deref()));
        for name in names.filter(|n| !n.is_empty()) {
            index
                .entry(host_key(name))
                .or_insert_with(|| p.peer_id.clone());
        }
    }
    index
}

fn host_key(name: &str) -> String {
    name.split('.').next().unwrap_or(name).to_ascii_lowercase()
}

fn parent_kind_for(claim_kind: &str) -> &'static str {
    match claim_kind {
        "vm" | "lxc" => "hypervisor",
        "container" => "host",
        _ => "host",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::TopologyFacts;
    use contract::TopologyClaim;

    fn peer(id: &str, mac: Option<&str>, claims: Vec<TopologyClaim>) -> MeshPeerDto {
        let sys = TopologyFacts {
            macs: mac.map(|m| m.to_string()).into_iter().collect(),
            claims: Some(claims),
            ..Default::default()
        };
        MeshPeerDto {
            peer_id: id.into(),
            hostname: id.into(),
            addr: String::new(),
            port: 0,
            last_seen_at: 0,
            trust_wire: Default::default(),
            status: "active".into(),
            routes: Default::default(),
            local: false,
            reachable: None,
            latency_ms: None,
            probe_error: None,
            version: None,
            target: None,
            frontend: None,
            mode: None,
            channel: None,
            pinned_to: None,
            update_latest: None,
            update_available: None,
            update_checked_secs: None,
            asleep: false,
            system: Some(sys),
            pubkey_fp: None,
        }
    }

    fn claim_on(kind: &str, mac: &str, runs_on: &str) -> TopologyClaim {
        TopologyClaim {
            runs_on: Some(runs_on.into()),
            ..claim(kind, mac)
        }
    }

    fn parent_of<'a>(peers: &'a [MeshPeerDto], id: &str) -> Option<&'a str> {
        peers
            .iter()
            .find(|p| p.peer_id == id)
            .and_then(|p| p.system.as_ref())
            .and_then(|s| s.parent_peer_id.as_deref())
    }

    #[test]
    fn runs_on_decides_parent_when_two_emitters_claim_same_mac() {
        let mut peers = vec![
            peer(
                "node-1",
                Some("aa:bb:cc:00:00:01"),
                vec![claim_on("lxc", "aa:bb:cc:00:00:09", "node-2")],
            ),
            peer(
                "node-2",
                Some("aa:bb:cc:00:00:02"),
                vec![claim_on("lxc", "aa:bb:cc:00:00:09", "node-2")],
            ),
            peer("guest", Some("aa:bb:cc:00:00:09"), vec![]),
        ];
        infer(&mut peers);
        assert_eq!(parent_of(&peers, "guest"), Some("node-2"));
    }

    #[test]
    fn runs_on_wins_over_emitter_without_runs_on() {
        let mut peers = vec![
            peer(
                "laptop",
                Some("aa:bb:cc:00:00:01"),
                vec![claim("lxc", "aa:bb:cc:00:00:09")],
            ),
            peer(
                "node-1",
                Some("aa:bb:cc:00:00:02"),
                vec![claim_on("lxc", "aa:bb:cc:00:00:09", "node-1.lan")],
            ),
            peer("guest", Some("aa:bb:cc:00:00:09"), vec![]),
        ];
        infer(&mut peers);
        assert_eq!(parent_of(&peers, "guest"), Some("node-1"));
    }

    #[test]
    fn unresolved_runs_on_does_not_fall_back_to_emitter() {
        let mut peers = vec![
            peer(
                "laptop",
                Some("aa:bb:cc:00:00:01"),
                vec![claim_on("lxc", "aa:bb:cc:00:00:09", "node-9")],
            ),
            peer("guest", Some("aa:bb:cc:00:00:09"), vec![]),
        ];
        infer(&mut peers);
        assert_eq!(parent_of(&peers, "guest"), None);
    }

    #[test]
    fn guests_dedupe_by_instance_and_id_and_parent_by_runs_on() {
        let mut on_node_2 = claim_on("vm", "aa:bb:cc:00:00:07", "node-2");
        on_node_2.id = "101".into();
        on_node_2.name = "nas-1".into();
        on_node_2.state = Some("running".into());
        let peers = vec![
            peer("node-1", Some("aa:bb:cc:00:00:01"), vec![on_node_2.clone()]),
            peer("node-2", Some("aa:bb:cc:00:00:02"), vec![on_node_2]),
        ];
        let out = guests(&peers);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, "vm");
        assert_eq!(out[0].name, "nas-1");
        assert_eq!(out[0].state.as_deref(), Some("running"));
        assert_eq!(out[0].parent_peer_id.as_deref(), Some("node-2"));
        assert_eq!(out[0].id, "p1:101");
    }

    #[test]
    fn guest_matching_a_member_mac_merges_into_the_member() {
        let peers = vec![
            peer(
                "node-1",
                Some("aa:bb:cc:00:00:01"),
                vec![claim_on("lxc", "aa:bb:cc:00:00:09", "node-1")],
            ),
            peer("guest", Some("aa:bb:cc:00:00:09"), vec![]),
        ];
        assert!(guests(&peers).is_empty());
    }

    #[test]
    fn guest_without_runs_on_has_unknown_host() {
        let mut peers = vec![
            peer(
                "laptop",
                Some("aa:bb:cc:00:00:01"),
                vec![claim("vm", "aa:bb:cc:00:00:09")],
            ),
            peer("guest", Some("aa:bb:cc:00:00:09"), vec![]),
        ];
        infer(&mut peers);
        assert_eq!(parent_of(&peers, "guest"), None);
        let lone = vec![peer(
            "laptop",
            Some("aa:bb:cc:00:00:01"),
            vec![claim("vm", "aa:bb:cc:00:00:07")],
        )];
        assert_eq!(guests(&lone)[0].parent_peer_id, None);
    }

    #[test]
    fn guests_skip_containers() {
        let peers = vec![peer(
            "node-1",
            Some("aa:bb:cc:00:00:01"),
            vec![claim("container", "aa:bb:cc:00:00:09")],
        )];
        assert!(guests(&peers).is_empty());
    }

    fn claim(kind: &str, mac: &str) -> TopologyClaim {
        TopologyClaim {
            kind: kind.into(),
            id: "100".into(),
            name: "child".into(),
            macs: vec![mac.into()],
            provider: "proxmox".into(),
            provider_instance: "p1".into(),
            runs_on: None,
            ..Default::default()
        }
    }

    #[test]
    fn vm_nests_under_hypervisor_via_mac() {
        let mut peers = vec![
            peer(
                "hyp1",
                Some("aa:bb:cc:00:00:01"),
                vec![claim_on("lxc", "AA:BB:CC:00:00:02", "hyp1")],
            ),
            peer("guest1", Some("aa:bb:cc:00:00:02"), vec![]),
        ];
        infer(&mut peers);
        let child = peers.iter().find(|p| p.peer_id == "guest1").unwrap();
        assert_eq!(
            child.system.as_ref().unwrap().parent_peer_id.as_deref(),
            Some("hyp1")
        );
        assert_eq!(
            child.system.as_ref().unwrap().parent_kind.as_deref(),
            Some("hypervisor")
        );
    }

    #[test]
    fn no_match_leaves_parent_none() {
        let mut peers = vec![
            peer(
                "hyp1",
                Some("aa:bb:cc:00:00:01"),
                vec![claim("vm", "ff:ff:ff:ff:ff:ff")],
            ),
            peer("guest1", Some("aa:bb:cc:00:00:02"), vec![]),
        ];
        infer(&mut peers);
        let child = peers.iter().find(|p| p.peer_id == "guest1").unwrap();
        assert!(child.system.as_ref().unwrap().parent_peer_id.is_none());
    }

    #[test]
    fn self_claim_does_not_self_parent() {
        let mut peers = vec![peer(
            "hyp1",
            Some("aa:bb:cc:00:00:01"),
            vec![claim("vm", "aa:bb:cc:00:00:01")],
        )];
        infer(&mut peers);
        assert!(peers[0].system.as_ref().unwrap().parent_peer_id.is_none());
    }

    #[test]
    fn container_kind_maps_to_host() {
        let mut peers = vec![
            peer(
                "hyp1",
                Some("aa:bb:cc:00:00:01"),
                vec![claim("container", "aa:bb:cc:00:00:02")],
            ),
            peer("svc", Some("aa:bb:cc:00:00:02"), vec![]),
        ];
        infer(&mut peers);
        let svc = peers.iter().find(|p| p.peer_id == "svc").unwrap();
        assert_eq!(
            svc.system.as_ref().unwrap().parent_kind.as_deref(),
            Some("host")
        );
    }
}

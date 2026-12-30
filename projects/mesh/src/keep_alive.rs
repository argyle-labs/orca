use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

const MAX_PEERS: usize = 1024;

#[derive(Debug, Default)]
struct KeepAlivePeers {
    tick: u64,
    last_seen: HashMap<String, u64>,
}

impl KeepAlivePeers {
    fn touch(&mut self, peer_id: &str) -> bool {
        self.tick += 1;
        let tick = self.tick;
        self.last_seen
            .get_mut(peer_id)
            .map(|seen| *seen = tick)
            .is_some()
    }

    fn insert(&mut self, peer_id: &str) {
        if self.touch(peer_id) {
            return;
        }
        if self.last_seen.len() >= MAX_PEERS
            && let Some(oldest) = self
                .last_seen
                .iter()
                .min_by_key(|(_, seen)| **seen)
                .map(|(peer, _)| peer.clone())
        {
            self.last_seen.remove(&oldest);
        }
        self.last_seen.insert(peer_id.to_owned(), self.tick);
    }
}

static PEERS: LazyLock<Mutex<KeepAlivePeers>> = LazyLock::new(Mutex::default);

fn peers() -> MutexGuard<'static, KeepAlivePeers> {
    PEERS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn record(peer_id: &str, advertised: bool) {
    let mut peers = peers();
    if advertised {
        peers.insert(peer_id);
    } else {
        peers.last_seen.remove(peer_id);
    }
}

pub(crate) fn advertised(peer_id: &str) -> bool {
    peers().touch(peer_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_alive_is_recorded_and_withdrawn_per_peer() {
        let peer = "keep-alive-test-peer";
        assert!(!advertised(peer));
        record(peer, true);
        assert!(advertised(peer));
        record(peer, false);
        assert!(!advertised(peer));
    }

    #[test]
    fn a_full_table_evicts_the_least_recently_used_peer() {
        let mut peers = KeepAlivePeers::default();
        for n in 0..MAX_PEERS {
            peers.insert(&format!("peer-{n}"));
        }
        assert!(peers.touch("peer-0"));
        peers.insert("newcomer");
        assert_eq!(peers.last_seen.len(), MAX_PEERS);
        assert!(peers.touch("peer-0"));
        assert!(peers.touch("newcomer"));
        assert!(!peers.touch("peer-1"));
    }
}

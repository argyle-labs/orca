const LEGACY_SERVER_SNI: &str = "pod.orca.local";

const LEGACY_BOOTSTRAP_SNI: &str = "pod-bootstrap.orca.local";

pub const LEGACY_SUBSCRIBE_EVENT: &str = "pod/subscribe.event";

pub const LEGACY_SUBSCRIBE_HEARTBEAT: &str = "pod/subscribe.heartbeat";

const MAX_KEEP_ALIVE_PEERS: usize = 1024;

static KEEP_ALIVE_PEERS: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

fn keep_alive_peers() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<String>> {
    KEEP_ALIVE_PEERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn record_keep_alive(peer_id: &str, advertised: bool) {
    let mut peers = keep_alive_peers();
    if !advertised {
        peers.remove(peer_id);
    } else if peers.len() < MAX_KEEP_ALIVE_PEERS {
        peers.insert(peer_id.to_owned());
    }
}

#[must_use]
pub fn advertises_keep_alive(peer_id: &str) -> bool {
    keep_alive_peers().contains(peer_id)
}

#[must_use]
pub fn accepts_server_sni(sni: &str) -> bool {
    sni == crate::MESH_SERVER_SAN || sni == LEGACY_SERVER_SNI
}

#[must_use]
pub fn accepts_bootstrap_sni(sni: &str) -> bool {
    sni == crate::MESH_BOOTSTRAP_SAN || sni == LEGACY_BOOTSTRAP_SNI
}

#[must_use]
pub const fn server_sni_fallback() -> &'static str {
    LEGACY_SERVER_SNI
}

#[must_use]
pub fn legacy_server_sans() -> Vec<String> {
    vec![LEGACY_SERVER_SNI.to_owned()]
}

#[must_use]
pub fn legacy_client_sans(host_cn: &str) -> Vec<String> {
    vec![format!("{host_cn}.{LEGACY_SERVER_SNI}")]
}

#[must_use]
pub fn legacy_bootstrap_sans() -> Vec<String> {
    vec![LEGACY_BOOTSTRAP_SNI.to_owned()]
}

#[must_use]
pub fn is_sni_refusal(err: &str) -> bool {
    let e = err.to_lowercase();
    let refused_the_name = e.contains("accessdenied")
        || e.contains("access denied")
        || e.contains("unrecognized name")
        || e.contains("unrecognized_name")
        || e.contains("handshake failure");
    let cert_lacks_the_name = e.contains("not valid for name");
    refused_the_name || cert_lacks_the_name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listener_answers_both_names() {
        assert!(accepts_server_sni(crate::MESH_SERVER_SAN));
        assert!(accepts_server_sni("pod.orca.local"));
        assert!(accepts_bootstrap_sni(crate::MESH_BOOTSTRAP_SAN));
        assert!(accepts_bootstrap_sni("pod-bootstrap.orca.local"));
        assert!(!accepts_server_sni("example.com"));
        assert!(!accepts_bootstrap_sni("example.com"));
        assert!(!accepts_server_sni(crate::MESH_BOOTSTRAP_SAN));
        assert!(!accepts_bootstrap_sni(crate::MESH_SERVER_SAN));
    }

    #[test]
    fn keep_alive_is_recorded_and_withdrawn_per_peer() {
        let peer = "keep-alive-test-peer";
        assert!(!advertises_keep_alive(peer));
        record_keep_alive(peer, true);
        assert!(advertises_keep_alive(peer));
        record_keep_alive(peer, false);
        assert!(!advertises_keep_alive(peer));
    }

    #[test]
    fn only_a_name_refusal_earns_a_second_dial() {
        assert!(is_sni_refusal("received fatal alert: AccessDenied"));
        assert!(is_sni_refusal("tlsv1 alert access denied"));
        assert!(is_sni_refusal(
            "TLS handshake (is the peer's mesh CA the same as ours?): invalid peer \
             certificate: certificate not valid for name \"mesh.orca.local\"; \
             certificate is only valid for DnsName(\"pod.orca.local\")"
        ));
        assert!(!is_sni_refusal(
            "connect 10.0.0.1:12002: Operation timed out"
        ));
        assert!(!is_sni_refusal("No route to host"));
        assert!(!is_sni_refusal("invalid peer certificate: UnknownIssuer"));
    }

    #[test]
    fn certs_carry_the_legacy_names_so_old_peers_can_validate_them() {
        assert!(legacy_server_sans().contains(&"pod.orca.local".to_owned()));
        assert!(legacy_bootstrap_sans().contains(&"pod-bootstrap.orca.local".to_owned()));
        assert!(legacy_client_sans("host-a").contains(&"host-a.pod.orca.local".to_owned()));
    }
}

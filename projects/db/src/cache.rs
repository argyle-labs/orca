use moka::sync::Cache;
use std::sync::LazyLock;
use std::time::Duration;

pub static HOST_STATUS_LATEST: LazyLock<Cache<String, HostStatusEntry>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(1024) // fleet size cap
        .time_to_live(Duration::from_secs(2))
        .build()
});

pub static PEER_RUNTIME_SPEC: LazyLock<Cache<String, RuntimeSpecEntry>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(1024)
        .time_to_live(Duration::from_secs(15))
        .build()
});

pub static WEB_RESPONSE: LazyLock<Cache<String, WebResponseEntry>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(2048)
        .time_to_live(Duration::from_secs(5))
        .build()
});

#[derive(Debug, Clone)]
pub struct WebResponseEntry {
    /// Serialized `contract::web::WebResponse` JSON. Kept as a string so `db`
    /// takes no dependency on `contract` — the server (de)serializes at the seam.
    pub response_json: String,
}

/// Invalidate every cached web response for `provider` (e.g. on plugin reload).
pub fn invalidate_web_provider(provider: &str) {
    let needle = format!("{provider}:");
    if let Err(e) = WEB_RESPONSE.invalidate_entries_if(move |k, _| k.starts_with(&needle)) {
        tracing::warn!("web cache invalidation for '{provider}' skipped: {e}");
    }
}

#[derive(Debug, Clone)]
pub struct HostStatusEntry {
    pub payload_json: String,
    pub snapshot_at_unix: i64,
}

#[derive(Debug, Clone)]
pub struct RuntimeSpecEntry {
    pub version: Option<String>,
    pub target: Option<String>,
    pub frontend: Option<String>,
    pub mode: Option<String>,
    pub channel: Option<String>,
}

/// Invalidate a peer's `host_status` cache entry. Called from the writer
/// after a successful INSERT so the next read sees the fresh row.
pub fn invalidate_host_status(peer_id: &str) {
    HOST_STATUS_LATEST.invalidate(peer_id);
}

/// Invalidate a peer's runtime-spec cache entry.
pub fn invalidate_peer_runtime(peer_id: &str) {
    PEER_RUNTIME_SPEC.invalidate(peer_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_status_roundtrips_then_evicts() {
        let key = "test-roundtrip".to_owned();
        HOST_STATUS_LATEST.insert(
            key.clone(),
            HostStatusEntry {
                payload_json: "{}".into(),
                snapshot_at_unix: 1,
            },
        );
        assert!(HOST_STATUS_LATEST.get(&key).is_some());
        invalidate_host_status(&key);
        // moka is eventually consistent on invalidation; force-sync.
        HOST_STATUS_LATEST.run_pending_tasks();
        assert!(HOST_STATUS_LATEST.get(&key).is_none());
    }

    #[test]
    fn runtime_spec_invalidation_clears_entry() {
        let key = "test-runtime".to_owned();
        PEER_RUNTIME_SPEC.insert(
            key.clone(),
            RuntimeSpecEntry {
                version: Some("0.0.7".into()),
                target: None,
                frontend: None,
                mode: None,
                channel: None,
            },
        );
        assert!(PEER_RUNTIME_SPEC.get(&key).is_some());
        invalidate_peer_runtime(&key);
        PEER_RUNTIME_SPEC.run_pending_tasks();
        assert!(PEER_RUNTIME_SPEC.get(&key).is_none());
    }
}

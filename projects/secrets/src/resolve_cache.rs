use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use utils::secret::Secret;

use crate::SecretRecord;

const TTL: Duration = Duration::from_secs(30);

const CAPACITY: usize = 256;

struct CachedSecret {
    backend: String,
    ref_path: String,
    epoch: Option<String>,
    resolved_at: Instant,
    value: Secret<String>,
}

impl CachedSecret {
    fn serves(&self, row: &SecretRecord, epoch: Option<&str>, now: Instant) -> bool {
        self.backend == row.backend
            && self.ref_path == row.ref_path
            && self.epoch.as_deref() == epoch
            && now.saturating_duration_since(self.resolved_at) < TTL
    }
}

#[derive(Default)]
struct ResolveCache {
    entries: HashMap<String, CachedSecret>,
}

impl ResolveCache {
    fn lookup(
        &mut self,
        row: &SecretRecord,
        epoch: Option<&str>,
        now: Instant,
    ) -> Option<Secret<String>> {
        if let Some(entry) = self.entries.get(&row.name)
            && entry.serves(row, epoch, now)
        {
            return Some(entry.value.clone());
        }
        self.entries.remove(&row.name);
        None
    }

    fn remember(
        &mut self,
        row: &SecretRecord,
        epoch: Option<&str>,
        value: &Secret<String>,
        now: Instant,
    ) {
        if self.entries.len() >= CAPACITY && !self.entries.contains_key(&row.name) {
            self.entries
                .retain(|_, e| now.saturating_duration_since(e.resolved_at) < TTL);
        }
        if self.entries.len() >= CAPACITY
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.resolved_at)
                .map(|(name, _)| name.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            row.name.clone(),
            CachedSecret {
                backend: row.backend.clone(),
                ref_path: row.ref_path.clone(),
                epoch: epoch.map(str::to_owned),
                resolved_at: now,
                value: value.clone(),
            },
        );
    }
}

static CACHE: LazyLock<Mutex<ResolveCache>> = LazyLock::new(Mutex::default);

fn with_cache<T>(f: impl FnOnce(&mut ResolveCache) -> T) -> T {
    f(&mut CACHE.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(crate) fn lookup(row: &SecretRecord) -> Option<Secret<String>> {
    let epoch = contract::secrets_backend::provider_epoch(&row.backend);
    with_cache(|c| c.lookup(row, epoch.as_deref(), Instant::now()))
}

pub(crate) fn remember(row: &SecretRecord, value: &Secret<String>) {
    let epoch = contract::secrets_backend::provider_epoch(&row.backend);
    with_cache(|c| c.remember(row, epoch.as_deref(), value, Instant::now()));
}

pub fn invalidate(name: &str) {
    with_cache(|c| c.entries.remove(name));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, ref_path: &str) -> SecretRecord {
        SecretRecord {
            name: name.to_owned(),
            backend: "vault".to_owned(),
            ref_path: ref_path.to_owned(),
            description: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn v() -> Secret<String> {
        Secret::new("v".to_owned())
    }

    fn exposed(s: &Secret<String>) -> String {
        s.expose_secret().clone()
    }

    #[test]
    fn a_hit_needs_the_same_ref_and_epoch_within_the_ttl() {
        let mut cache = ResolveCache::default();
        let now = Instant::now();
        let r = row("p.main.key", "x://orca/a/b");
        cache.remember(&r, Some("e1"), &v(), now);
        assert_eq!(
            cache
                .lookup(&r, Some("e1"), now)
                .as_ref()
                .map(exposed)
                .as_deref(),
            Some("v")
        );
        assert!(cache.lookup(&r, Some("e2"), now).is_none());
        cache.remember(&r, Some("e1"), &v(), now);
        assert!(
            cache
                .lookup(&row("p.main.key", "x://orca/a/c"), Some("e1"), now)
                .is_none()
        );
        cache.remember(&r, Some("e1"), &v(), now);
        assert!(cache.lookup(&r, Some("e1"), now + TTL).is_none());
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn the_cache_never_grows_past_its_capacity() {
        let mut cache = ResolveCache::default();
        let start = Instant::now();
        for i in 0..CAPACITY + 10 {
            let at = start + Duration::from_millis(u64::try_from(i).unwrap());
            cache.remember(&row(&format!("p.e{i}.key"), "x://a/b"), None, &v(), at);
        }
        assert_eq!(cache.entries.len(), CAPACITY);
        assert!(!cache.entries.contains_key("p.e0.key"));
        assert!(
            cache
                .entries
                .contains_key(&format!("p.e{}.key", CAPACITY + 9))
        );
    }

    #[test]
    fn invalidate_drops_the_entry() {
        let r = row("cache-test.main.key", "x://orca/a/b");
        remember(&r, &v());
        assert_eq!(lookup(&r).as_ref().map(exposed).as_deref(), Some("v"));
        invalidate(&r.name);
        assert!(lookup(&r).is_none());
    }

    struct Backend;

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for Backend {
        fn name(&self) -> &'static str {
            "cache-epoch-vault"
        }
        async fn resolve(&self, _ref_path: &str) -> anyhow::Result<String> {
            Ok("v".into())
        }
    }

    #[test]
    fn re_registering_the_backend_bumps_its_epoch_and_misses_the_cache() {
        use contract::secrets_backend::{deregister_provider, register_provider};
        let mut r = row("cache-epoch.main.key", "x://orca/a/b");
        r.backend = "cache-epoch-vault".to_owned();
        register_provider(std::sync::Arc::new(Backend)).unwrap();
        remember(&r, &v());
        assert_eq!(lookup(&r).as_ref().map(exposed).as_deref(), Some("v"));
        assert!(deregister_provider("cache-epoch-vault"));
        register_provider(std::sync::Arc::new(Backend)).unwrap();
        assert!(lookup(&r).is_none());
        assert!(deregister_provider("cache-epoch-vault"));
    }
}

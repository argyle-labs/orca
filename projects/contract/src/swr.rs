use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const COLD_FILL: Duration = Duration::from_secs(2);

pub struct Swr<T> {
    ttl: Duration,
    slots: Mutex<HashMap<String, Slot<T>>>,
}

impl<T> std::fmt::Debug for Swr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Swr")
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

struct Slot<T> {
    value: Option<Arc<T>>,
    error: Option<String>,
    fetched_at: Option<Instant>,
    refreshing: bool,
    filled: tokio::sync::watch::Sender<u64>,
}

impl<T> Slot<T> {
    fn new() -> Self {
        Self {
            value: None,
            error: None,
            fetched_at: None,
            refreshing: false,
            filled: tokio::sync::watch::Sender::new(0),
        }
    }
}

#[derive(Debug)]
pub struct Cached<T> {
    pub value: Option<Arc<T>>,
    pub error: Option<String>,
    pub age: Option<Duration>,
    pub stale: bool,
}

impl<T> Clone for Cached<T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            error: self.error.clone(),
            age: self.age,
            stale: self.stale,
        }
    }
}

impl<T> Cached<T> {
    const fn empty() -> Self {
        Self {
            value: None,
            error: None,
            age: None,
            stale: true,
        }
    }

    #[must_use]
    pub fn missing_reason(&self, what: &str) -> String {
        self.error
            .clone()
            .unwrap_or_else(|| format!("{what}: not cached yet; a background refresh is in flight"))
    }
}

impl<T: Send + Sync + 'static> Swr<T> {
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            slots: Mutex::new(HashMap::new()),
        }
    }

    pub async fn read<F, Fut>(&'static self, key: &str, first_fill: Duration, fetch: F) -> Cached<T>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let (mut filled, start_refresh) = self.claim_refresh(key);
        if start_refresh {
            self.spawn_refresh(key.to_owned(), fetch);
        }
        let never_filled = self.peek(key).is_none_or(|c| c.age.is_none());
        if never_filled
            && !first_fill.is_zero()
            && tokio::time::timeout(first_fill, filled.changed())
                .await
                .is_err()
        {
            return Cached::empty();
        }
        self.peek(key).unwrap_or_else(Cached::empty)
    }

    pub async fn refresh<F, Fut>(&'static self, key: &str, fetch: F) -> Cached<T>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let outcome = fetch().await;
        self.store(key, outcome);
        self.peek(key).unwrap_or_else(Cached::empty)
    }

    pub fn peek(&self, key: &str) -> Option<Cached<T>> {
        let slots = self.lock();
        let cached = slots.get(key).map(|slot| Cached {
            value: slot.value.clone(),
            error: slot.error.clone(),
            age: slot.fetched_at.map(|t| t.elapsed()),
            stale: !self.is_fresh(slot),
        });
        drop(slots);
        cached
    }

    pub fn remove(&self, key: &str) {
        self.lock().remove(key);
    }

    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        self.lock().retain(|k, _| keep(k));
    }

    fn claim_refresh(&self, key: &str) -> (tokio::sync::watch::Receiver<u64>, bool) {
        let mut slots = self.lock();
        let slot = slots.entry(key.to_owned()).or_insert_with(Slot::new);
        let filled = slot.filled.subscribe();
        let start_refresh = !slot.refreshing && !self.is_fresh(slot);
        slot.refreshing |= start_refresh;
        drop(slots);
        (filled, start_refresh)
    }

    fn is_fresh(&self, slot: &Slot<T>) -> bool {
        slot.fetched_at.is_some_and(|t| t.elapsed() < self.ttl)
    }

    fn spawn_refresh<F, Fut>(&'static self, key: String, fetch: F)
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        tokio::spawn(async move {
            let outcome = fetch().await;
            self.store(&key, outcome);
        });
    }

    fn store(&self, key: &str, outcome: anyhow::Result<T>) {
        let mut slots = self.lock();
        let slot = slots.entry(key.to_owned()).or_insert_with(Slot::new);
        match outcome {
            Ok(v) => {
                slot.value = Some(Arc::new(v));
                slot.error = None;
            }
            Err(e) => slot.error = Some(format!("{e:#}")),
        }
        slot.fetched_at = Some(Instant::now());
        slot.refreshing = false;
        slot.filled.send_modify(|g| *g += 1);
        drop(slots);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot<T>>> {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test(flavor = "multi_thread")]
    async fn stale_read_answers_from_cache_without_waiting_on_the_source() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        CACHE.refresh("k", || async { Ok(1) }).await;
        let started = Instant::now();
        let got = CACHE
            .read("k", Duration::from_secs(5), || async {
                CALLS.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok(2)
            })
            .await;
        assert!(started.elapsed() < Duration::from_millis(50));
        assert_eq!(got.value.as_deref(), Some(&1));
        assert!(got.stale);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn refresh_is_single_flight_per_key() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..20 {
            CACHE
                .read("k", Duration::ZERO, || async {
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    Ok(1)
                })
                .await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn first_fill_waits_only_up_to_its_budget() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let quick = CACHE
            .read("fast", Duration::from_secs(5), || async { Ok(7) })
            .await;
        assert_eq!(quick.value.as_deref(), Some(&7));
        let started = Instant::now();
        let slow = CACHE
            .read("slow", Duration::from_millis(30), || async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok(8)
            })
            .await;
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(slow.value.is_none());
        assert!(slow.missing_reason("slow").contains("not cached yet"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_refresh_keeps_the_last_good_value_and_is_not_retried_within_ttl() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        CACHE.refresh("k", || async { Ok(1) }).await;
        CACHE
            .refresh("k", || async { Err(anyhow::anyhow!("refused")) })
            .await;
        let got = CACHE
            .read("k", Duration::ZERO, || async {
                CALLS.fetch_add(1, Ordering::SeqCst);
                Ok(2)
            })
            .await;
        assert_eq!(got.value.as_deref(), Some(&1));
        assert_eq!(got.error.as_deref(), Some("refused"));
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);
    }
}

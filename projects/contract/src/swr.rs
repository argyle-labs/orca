use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

pub const COLD_FILL: Duration = Duration::from_secs(2);

const KEY_SEPARATOR: char = '\u{1f}';

#[must_use]
pub fn caller_scoped_key(system: &str, ctx: &crate::ToolCtx, view: &str) -> String {
    format!(
        "{system}{KEY_SEPARATOR}{}{KEY_SEPARATOR}{view}",
        ctx.cache_scope()
    )
}

fn system_of(key: &str) -> &str {
    key.split(KEY_SEPARATOR).next().unwrap_or(key)
}

pub struct Swr<T> {
    ttl: Duration,
    slots: Mutex<Slots<T>>,
}

impl<T> std::fmt::Debug for Swr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Swr")
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

struct Slots<T> {
    by_key: HashMap<String, Slot<T>>,
    last_ticket: u64,
}

impl<T> Slots<T> {
    const fn next_ticket(&mut self) -> u64 {
        self.last_ticket += 1;
        self.last_ticket
    }
}

struct Slot<T> {
    value: Option<Arc<T>>,
    value_at: Option<Instant>,
    error: Option<String>,
    attempted_at: Option<Instant>,
    tickets_before_creation: u64,
    newest_applied_ticket: u64,
    refreshes_in_flight: usize,
    filled: tokio::sync::watch::Sender<u64>,
}

impl<T> Slot<T> {
    fn new(tickets_before_creation: u64) -> Self {
        Self {
            value: None,
            value_at: None,
            error: None,
            attempted_at: None,
            tickets_before_creation,
            newest_applied_ticket: tickets_before_creation,
            refreshes_in_flight: 0,
            filled: tokio::sync::watch::Sender::new(0),
        }
    }

    const fn issued_this_incarnation(&self, ticket: u64) -> bool {
        ticket > self.tickets_before_creation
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

    pub fn into_value(self, what: &str) -> anyhow::Result<Arc<T>> {
        let reason = self.missing_reason(what);
        self.value.ok_or_else(|| anyhow::anyhow!(reason))
    }

    #[must_use]
    pub const fn last_refresh_failed(&self) -> bool {
        self.error.is_some()
    }
}

struct Refreshing<T: Send + Sync + 'static> {
    cache: &'static Swr<T>,
    key: String,
    ticket: u64,
    settled: bool,
}

impl<T: Send + Sync + 'static> Refreshing<T> {
    fn settle(mut self, outcome: anyhow::Result<T>) {
        self.settled = true;
        self.cache.store(&self.key, self.ticket, outcome);
    }
}

impl<T: Send + Sync + 'static> Drop for Refreshing<T> {
    fn drop(&mut self) {
        if !self.settled {
            self.cache.store(
                &self.key,
                self.ticket,
                Err(anyhow::anyhow!(
                    "refresh did not finish: it panicked or was cancelled"
                )),
            );
        }
    }
}

impl<T: Send + Sync + 'static> Swr<T> {
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            slots: Mutex::new(Slots {
                by_key: HashMap::new(),
                last_ticket: 0,
            }),
        }
    }

    pub async fn read<F, Fut>(&'static self, key: &str, first_fill: Duration, fetch: F) -> Cached<T>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let (mut filled, refresh) = self.claim(key, false);
        if let Some(refresh) = refresh {
            tokio::spawn(async move { refresh.settle(fetch().await) });
        }
        if self.never_attempted(key)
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
        let (_, refresh) = self.claim(key, true);
        if let Some(refresh) = refresh {
            refresh.settle(fetch().await);
        }
        self.peek(key).unwrap_or_else(Cached::empty)
    }

    pub async fn revalidate<F, Fut>(&'static self, key: &str, fetch: F) -> Cached<T>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let (mut filled, refresh) = self.claim(key, false);
        match refresh {
            Some(refresh) => refresh.settle(fetch().await),
            None if self.peek(key).is_some_and(|c| c.stale) => {
                filled.changed().await.ok();
            }
            None => {}
        }
        self.peek(key).unwrap_or_else(Cached::empty)
    }

    pub fn peek(&self, key: &str) -> Option<Cached<T>> {
        let slots = self.lock();
        let cached = slots.by_key.get(key).map(|slot| Cached {
            value: slot.value.clone(),
            error: slot.error.clone(),
            age: slot.value_at.map(|t| t.elapsed()),
            stale: !self.is_fresh(slot),
        });
        drop(slots);
        cached
    }

    pub fn remove(&self, key: &str) {
        self.lock().by_key.remove(key);
    }

    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        self.lock().by_key.retain(|k, _| keep(k));
    }

    pub fn retain_systems(&self, live_systems: &HashSet<String>) {
        self.retain_systems_where(|system| live_systems.contains(system));
    }

    pub fn retain_systems_where(&self, keep: impl Fn(&str) -> bool) {
        self.retain(|k| keep(system_of(k)));
    }

    fn never_attempted(&self, key: &str) -> bool {
        self.lock()
            .by_key
            .get(key)
            .is_none_or(|slot| slot.attempted_at.is_none())
    }

    fn claim(
        &'static self,
        key: &str,
        force: bool,
    ) -> (tokio::sync::watch::Receiver<u64>, Option<Refreshing<T>>) {
        let mut slots = self.lock();
        let tickets_so_far = slots.last_ticket;
        let slot = slots
            .by_key
            .entry(key.to_owned())
            .or_insert_with(|| Slot::new(tickets_so_far));
        let filled = slot.filled.subscribe();
        let start = force || (slot.refreshes_in_flight == 0 && !self.is_fresh(slot));
        if !start {
            return (filled, None);
        }
        slot.refreshes_in_flight += 1;
        let ticket = slots.next_ticket();
        drop(slots);
        let refresh = Refreshing {
            cache: self,
            key: key.to_owned(),
            ticket,
            settled: false,
        };
        (filled, Some(refresh))
    }

    fn is_fresh(&self, slot: &Slot<T>) -> bool {
        slot.attempted_at.is_some_and(|t| t.elapsed() < self.ttl)
    }

    fn store(&self, key: &str, ticket: u64, outcome: anyhow::Result<T>) {
        let mut slots = self.lock();
        let Some(slot) = slots.by_key.get_mut(key) else {
            return;
        };
        if !slot.issued_this_incarnation(ticket) {
            return;
        }
        slot.refreshes_in_flight = slot.refreshes_in_flight.saturating_sub(1);
        if ticket < slot.newest_applied_ticket {
            return;
        }
        let now = Instant::now();
        match outcome {
            Ok(v) => {
                slot.value = Some(Arc::new(v));
                slot.value_at = Some(now);
                slot.error = None;
            }
            Err(e) => slot.error = Some(format!("{e:#}")),
        }
        slot.attempted_at = Some(now);
        slot.newest_applied_ticket = ticket;
        slot.filled.send_modify(|g| *g += 1);
        drop(slots);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slots<T>> {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(test)]
    fn refreshes_in_flight(&self, key: &str) -> usize {
        self.lock()
            .by_key
            .get(key)
            .map_or(0, |slot| slot.refreshes_in_flight)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn until_settled<T: Send + Sync + 'static>(cache: &Swr<T>, key: &str) {
        while cache.refreshes_in_flight(key) > 0 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stale_read_answers_from_cache_without_waiting_on_the_source() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        CACHE.refresh("k", || async { Ok(1) }).await;
        let started = Instant::now();
        let got = CACHE
            .read("k", Duration::from_secs(5), || async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok(2)
            })
            .await;
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(got.value.as_deref(), Some(&1));
        assert!(got.stale);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn refresh_is_single_flight_per_key() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        for _ in 0..20 {
            CACHE
                .read("k", Duration::ZERO, || async {
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    RELEASE.notified().await;
                    Ok(1)
                })
                .await;
        }
        assert_eq!(CACHE.refreshes_in_flight("k"), 1);
        RELEASE.notify_one();
        until_settled(&CACHE, "k").await;
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(CACHE.peek("k").unwrap().value.as_deref(), Some(&1));
    }

    #[tokio::test(start_paused = true)]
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
        assert_eq!(started.elapsed(), Duration::from_millis(30));
        assert!(slow.value.is_none());
        assert!(slow.missing_reason("slow").contains("not cached yet"));
    }

    #[tokio::test(start_paused = true)]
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
        assert!(got.last_refresh_failed());
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn age_counts_from_the_last_success_not_the_last_failure() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        CACHE.refresh("k", || async { Ok(1) }).await;
        tokio::time::advance(Duration::from_secs(40)).await;
        let got = CACHE
            .refresh("k", || async { Err(anyhow::anyhow!("refused")) })
            .await;
        assert_eq!(got.age, Some(Duration::from_secs(40)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panicking_fetch_records_an_error_and_does_not_wedge_the_key() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        let first = CACHE
            .read("k", Duration::from_secs(30), || async {
                panic!("fetch blew up")
            })
            .await;
        assert!(first.value.is_none());
        assert!(first.error.unwrap().contains("panicked or was cancelled"));
        assert_eq!(CACHE.refreshes_in_flight("k"), 0);
        let second = CACHE
            .read("k", Duration::from_secs(30), || async { Ok(5) })
            .await;
        until_settled(&CACHE, "k").await;
        let recovered = CACHE.peek("k").unwrap();
        assert!(second.value.is_none() || second.value.as_deref() == Some(&5));
        assert_eq!(recovered.value.as_deref(), Some(&5));
        assert!(recovered.error.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_forced_refresh_records_an_error_and_does_not_wedge_the_key() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        let cancelled = tokio::time::timeout(
            Duration::from_millis(10),
            CACHE.refresh("k", std::future::pending),
        )
        .await;
        assert!(cancelled.is_err());
        assert_eq!(CACHE.refreshes_in_flight("k"), 0);
        let cached = CACHE.peek("k").unwrap();
        assert!(cached.error.unwrap().contains("panicked or was cancelled"));
        let next = CACHE.refresh("k", || async { Ok(9) }).await;
        assert_eq!(next.value.as_deref(), Some(&9));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_older_background_result_never_overwrites_a_newer_forced_one() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static BACKGROUND_CALLS: AtomicUsize = AtomicUsize::new(0);
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        CACHE
            .read("k", Duration::ZERO, || async {
                BACKGROUND_CALLS.fetch_add(1, Ordering::SeqCst);
                RELEASE.notified().await;
                Ok(1)
            })
            .await;
        let forced = CACHE.refresh("k", || async { Ok(2) }).await;
        assert_eq!(forced.value.as_deref(), Some(&2));
        CACHE
            .read("k", Duration::ZERO, || async {
                BACKGROUND_CALLS.fetch_add(1, Ordering::SeqCst);
                Ok(3)
            })
            .await;
        RELEASE.notify_one();
        until_settled(&CACHE, "k").await;
        assert_eq!(BACKGROUND_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(CACHE.peek("k").unwrap().value.as_deref(), Some(&2));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refresh_that_lands_after_its_key_was_removed_does_not_bring_it_back() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        static LANDED: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        CACHE
            .read("k", Duration::ZERO, || async {
                RELEASE.notified().await;
                LANDED.notify_one();
                Ok(1)
            })
            .await;
        CACHE.remove("k");
        RELEASE.notify_one();
        LANDED.notified().await;
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(CACHE.peek("k").is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refresh_from_before_removal_does_not_land_in_the_recreated_key() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        static LANDED: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        CACHE
            .read("k", Duration::ZERO, || async {
                RELEASE.notified().await;
                LANDED.notify_one();
                Ok(1)
            })
            .await;
        CACHE.remove("k");
        CACHE.refresh("k", || async { Ok(2) }).await;
        RELEASE.notify_one();
        LANDED.notified().await;
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(CACHE.peek("k").unwrap().value.as_deref(), Some(&2));
    }

    #[tokio::test(start_paused = true)]
    async fn retain_systems_prunes_keys_of_systems_no_longer_in_the_roster() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let live = format!("live{KEY_SEPARATOR}scope{KEY_SEPARATOR}v");
        let retired = format!("retired{KEY_SEPARATOR}scope{KEY_SEPARATOR}v");
        CACHE.refresh(&live, || async { Ok(1) }).await;
        CACHE.refresh(&retired, || async { Ok(2) }).await;
        CACHE.retain_systems(&HashSet::from(["live".to_owned()]));
        assert!(CACHE.peek(&live).is_some());
        assert!(CACHE.peek(&retired).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn revalidate_waits_for_a_stale_key_to_refresh() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_secs(10)));
        CACHE.refresh("k", || async { Ok(1) }).await;
        let fresh = CACHE.revalidate("k", || async { Ok(2) }).await;
        assert_eq!(fresh.value.as_deref(), Some(&1));
        tokio::time::advance(Duration::from_secs(11)).await;
        let revalidated = CACHE.revalidate("k", || async { Ok(3) }).await;
        assert_eq!(revalidated.value.as_deref(), Some(&3));
        assert!(!revalidated.stale);
    }
}

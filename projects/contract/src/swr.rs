use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

const KEY_SEPARATOR: char = '\u{1f}';

const IDLE_TTLS_BEFORE_EVICTION: u32 = 4;

pub const MAX_KEYS_PER_CACHE: usize = 1024;

pub const WARMING: &str = "warming";

pub const WARMING_CODE: &str = "cache.warming";

pub const MIN_RETRY_AFTER: Duration = Duration::from_millis(250);

type InRoster<'a> = &'a dyn Fn(&str) -> bool;

trait Maintained: Send + Sync {
    fn maintain(&'static self, in_roster: Option<InRoster<'_>>, refresh_ahead: Duration);
    fn forget_system(&self, system: &str);
    fn forget_if_lists_containers(&self);
}

static CACHES: Mutex<Vec<&'static dyn Maintained>> = Mutex::new(Vec::new());

fn registered_caches() -> Vec<&'static dyn Maintained> {
    CACHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

pub fn maintain_all<S: std::hash::BuildHasher>(
    live_systems: Option<&HashSet<String, S>>,
    refresh_ahead: Duration,
) {
    let contains = live_systems.map(|live| move |system: &str| live.contains(system));
    let in_roster = contains.as_ref().map(|f| -> InRoster<'_> { f });
    for cache in registered_caches() {
        cache.maintain(in_roster, refresh_ahead);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RosterWarmer(pub fn(&crate::ToolCtx));

inventory::collect!(RosterWarmer);

pub fn warm_roster(ctx: &crate::ToolCtx) {
    for warmer in inventory::iter::<RosterWarmer> {
        (warmer.0)(ctx);
    }
}

#[must_use]
pub fn warming(what: &str) -> anyhow::Error {
    Cached::<()>::empty().missing(what)
}

pub fn forget_container_listings() {
    for cache in registered_caches() {
        cache.forget_if_lists_containers();
    }
}

pub fn forget_system_everywhere(system: &str) {
    for cache in registered_caches() {
        cache.forget_system(system);
    }
}

#[must_use]
pub fn caller_scoped_key(system: &str, ctx: &crate::ToolCtx, view: &str) -> String {
    format!(
        "{system}{KEY_SEPARATOR}{}{KEY_SEPARATOR}{view}",
        ctx.cache_scope()
    )
}

#[must_use]
pub fn system_key(system: &str, view: &str) -> String {
    format!("{system}{KEY_SEPARATOR}{view}")
}

#[must_use]
pub fn first_fill_budget(ctx: &crate::ToolCtx) -> Duration {
    if ctx.waits_for_first_fill() {
        crate::fanout::SYSTEM_DEADLINE
    } else {
        Duration::ZERO
    }
}

fn system_of(key: &str) -> &str {
    key.split(KEY_SEPARATOR).next().unwrap_or(key)
}

type Fetch<T> = Arc<dyn Fn() -> crate::BoxFuture<'static, anyhow::Result<T>> + Send + Sync>;

fn boxed<T, F, Fut>(fetch: F) -> Fetch<T>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
{
    Arc::new(move || Box::pin(fetch()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claim {
    Read,
    Refresh,
    Warm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnContainerChange {
    Ignore,
    Expire,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhenIdle {
    Evict,
    Keep,
    KeepWarm,
}

pub struct Swr<T> {
    ttl: Duration,
    keyed_by_system: bool,
    on_container_change: OnContainerChange,
    when_idle: WhenIdle,
    registered: AtomicBool,
    slots: Mutex<Slots<T>>,
    #[cfg(test)]
    settled: tokio::sync::watch::Sender<u64>,
}

impl<T> std::fmt::Debug for Swr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Swr")
            .field("ttl", &self.ttl)
            .field("keyed_by_system", &self.keyed_by_system)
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

    fn make_room_for_one_more(&mut self) {
        if self.by_key.len() < MAX_KEYS_PER_CACHE {
            return;
        }
        let least_recently_read = self
            .by_key
            .iter()
            .filter(|(_, slot)| slot.refreshes_in_flight == 0)
            .min_by_key(|(_, slot)| slot.read_at)
            .map(|(key, _)| key.clone());
        if let Some(key) = least_recently_read {
            self.by_key.remove(&key);
        }
    }
}

struct Slot<T> {
    value: Option<Arc<T>>,
    value_at: Option<Instant>,
    error: Option<String>,
    attempted_at: Option<Instant>,
    read_at: Option<Instant>,
    fetch: Option<Fetch<T>>,
    tickets_before_creation: u64,
    newest_applied_ticket: u64,
    fresh_after_ticket: u64,
    marked_stale: bool,
    refreshes_in_flight: usize,
    refresh_started_at: Option<Instant>,
    last_fill_took: Option<Duration>,
    filled: tokio::sync::watch::Sender<u64>,
}

impl<T> Slot<T> {
    fn new(tickets_before_creation: u64) -> Self {
        Self {
            value: None,
            value_at: None,
            error: None,
            attempted_at: None,
            read_at: None,
            fetch: None,
            tickets_before_creation,
            newest_applied_ticket: tickets_before_creation,
            fresh_after_ticket: tickets_before_creation,
            marked_stale: false,
            refreshes_in_flight: 0,
            refresh_started_at: None,
            last_fill_took: None,
            filled: tokio::sync::watch::Sender::new(0),
        }
    }

    fn begin_refresh(&mut self) {
        if self.refreshes_in_flight == 0 {
            self.refresh_started_at = Some(Instant::now());
        }
        self.refreshes_in_flight += 1;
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
    pub retry_after: Option<Duration>,
}

impl<T> Clone for Cached<T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            error: self.error.clone(),
            age: self.age,
            stale: self.stale,
            retry_after: self.retry_after,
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
            retry_after: None,
        }
    }

    const fn is_warming(&self) -> bool {
        self.error.is_none() || self.retry_after.is_some()
    }

    #[must_use]
    pub fn missing_reason(&self) -> String {
        match (&self.error, self.retry_after) {
            (None, _) => WARMING.to_owned(),
            (Some(e), None) => e.clone(),
            (Some(e), Some(_)) => format!("{WARMING} (last fill failed: {e})"),
        }
    }

    #[must_use]
    pub fn missing(&self, what: &str) -> anyhow::Error {
        let warming = self.is_warming();
        let retry_after = self.retry_after.unwrap_or(MIN_RETRY_AFTER);
        crate::OrcaError {
            kind: crate::ErrorKind::Unavailable,
            message: format!("{what}: {}", self.missing_reason()),
            code: warming.then(|| WARMING_CODE.to_owned()),
            context: None,
            field: None,
            remediation: None,
            retry_after_ms: warming
                .then(|| u64::try_from(retry_after.as_millis()).unwrap_or(u64::MAX)),
        }
        .into()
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
    fn start(mut self, fetch: Fetch<T>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let outcome = match tokio::spawn(async move { fetch().await }).await {
                Ok(outcome) => outcome,
                Err(e) if e.is_panic() => Err(anyhow::anyhow!("refresh panicked")),
                Err(_) => return,
            };
            self.settled = true;
            self.cache.store(&self.key, self.ticket, outcome);
        })
    }
}

impl<T: Send + Sync + 'static> Drop for Refreshing<T> {
    fn drop(&mut self) {
        if !self.settled {
            self.cache.release(&self.key, self.ticket);
        }
    }
}

impl<T: Send + Sync + 'static> Swr<T> {
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self::build(ttl, false)
    }

    #[must_use]
    pub fn per_system(ttl: Duration) -> Self {
        Self::build(ttl, true)
    }

    #[must_use]
    pub const fn listing_containers(mut self) -> Self {
        self.on_container_change = OnContainerChange::Expire;
        self
    }

    #[must_use]
    pub const fn kept_while_idle(mut self) -> Self {
        self.when_idle = WhenIdle::Keep;
        self
    }

    #[must_use]
    pub const fn kept_warm(mut self) -> Self {
        self.when_idle = WhenIdle::KeepWarm;
        self
    }

    fn build(ttl: Duration, keyed_by_system: bool) -> Self {
        Self {
            ttl,
            keyed_by_system,
            on_container_change: OnContainerChange::Ignore,
            when_idle: WhenIdle::Evict,
            registered: AtomicBool::new(false),
            slots: Mutex::new(Slots {
                by_key: HashMap::new(),
                last_ticket: 0,
            }),
            #[cfg(test)]
            settled: tokio::sync::watch::Sender::new(0),
        }
    }

    pub async fn read<F, Fut>(&'static self, key: &str, fetch: F) -> Cached<T>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        self.read_within(key, Some(Duration::ZERO), boxed(fetch))
            .await
    }

    pub async fn read_filling<F, Fut>(&'static self, key: &str, fetch: F) -> Cached<T>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        self.read_within(key, None, boxed(fetch)).await
    }

    pub async fn read_waiting<F, Fut>(
        &'static self,
        key: &str,
        budget: Duration,
        fetch: F,
    ) -> Cached<T>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        self.read_within(key, Some(budget), boxed(fetch)).await
    }

    pub async fn read_for<F, Fut>(
        &'static self,
        ctx: &crate::ToolCtx,
        key: &str,
        fetch: F,
    ) -> Cached<T>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        self.read_within(key, Some(first_fill_budget(ctx)), boxed(fetch))
            .await
    }

    async fn read_within(
        &'static self,
        key: &str,
        first_fill: Option<Duration>,
        fetch: Fetch<T>,
    ) -> Cached<T> {
        let (mut filled, refresh) = self.claim(key, Claim::Read, &fetch);
        if let Some(refresh) = refresh {
            refresh.start(fetch);
        }
        if self.never_attempted(key) || self.kept_too_long(key) {
            match first_fill {
                None => {
                    filled.changed().await.ok();
                }
                Some(budget) if !budget.is_zero() => {
                    tokio::time::timeout(budget, filled.changed()).await.ok();
                }
                Some(_) => {}
            }
        }
        self.peek(key).unwrap_or_else(Cached::empty)
    }

    pub async fn refresh<F, Fut>(&'static self, key: &str, fetch: F) -> Cached<T>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let fetch = boxed(fetch);
        let (_, refresh) = self.claim(key, Claim::Refresh, &fetch);
        if let Some(refresh) = refresh {
            refresh.start(fetch).await.ok();
        }
        self.peek(key).unwrap_or_else(Cached::empty)
    }

    pub async fn warm<F, Fut>(&'static self, key: &str, fetch: F) -> Cached<T>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let fetch = boxed(fetch);
        let (_, refresh) = self.claim(key, Claim::Warm, &fetch);
        if let Some(refresh) = refresh {
            refresh.start(fetch).await.ok();
        }
        self.peek(key).unwrap_or_else(Cached::empty)
    }

    pub fn prefill<F, Fut>(&'static self, key: &str, fetch: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        if self.lock().by_key.contains_key(key) {
            return;
        }
        let fetch = boxed(fetch);
        if let (_, Some(refresh)) = self.claim(key, Claim::Warm, &fetch) {
            refresh.start(fetch);
        }
    }

    pub async fn revalidate<F, Fut>(&'static self, key: &str, fetch: F) -> Cached<T>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let fetch = boxed(fetch);
        let (mut filled, refresh) = self.claim(key, Claim::Read, &fetch);
        match refresh {
            Some(refresh) => {
                refresh.start(fetch).await.ok();
            }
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
            retry_after: (slot.refreshes_in_flight > 0).then(|| self.remaining_fill(slot)),
        });
        drop(slots);
        cached
    }

    pub fn remove(&self, key: &str) {
        self.lock().by_key.remove(key);
    }

    pub fn clear(&self) {
        self.lock().by_key.clear();
    }

    pub fn expire(&self) {
        let mut slots = self.lock();
        let issued = slots.last_ticket;
        for slot in slots.by_key.values_mut() {
            slot.fresh_after_ticket = issued;
            slot.marked_stale = true;
        }
    }

    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        self.lock().by_key.retain(|k, _| keep(k));
    }

    pub fn retain_systems(&self, live_systems: &HashSet<String>) {
        self.retain(|k| live_systems.contains(system_of(k)));
    }

    fn never_attempted(&self, key: &str) -> bool {
        self.lock()
            .by_key
            .get(key)
            .is_none_or(|slot| slot.attempted_at.is_none())
    }

    fn kept_too_long(&self, key: &str) -> bool {
        let idle_after = self.idle_after();
        self.lock()
            .by_key
            .get(key)
            .and_then(|slot| slot.value_at)
            .is_some_and(|t| t.elapsed() >= idle_after)
    }

    fn register(&'static self) {
        if !self.registered.swap(true, Ordering::AcqRel) {
            CACHES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(self);
        }
    }

    fn claim(
        &'static self,
        key: &str,
        claim: Claim,
        fetch: &Fetch<T>,
    ) -> (tokio::sync::watch::Receiver<u64>, Option<Refreshing<T>>) {
        self.register();
        let mut slots = self.lock();
        let tickets_so_far = slots.last_ticket;
        if !slots.by_key.contains_key(key) {
            slots.make_room_for_one_more();
        }
        let slot = slots
            .by_key
            .entry(key.to_owned())
            .or_insert_with(|| Slot::new(tickets_so_far));
        if claim != Claim::Warm {
            slot.read_at = Some(Instant::now());
        }
        slot.fetch = Some(Arc::clone(fetch));
        let filled = slot.filled.subscribe();
        let start = claim != Claim::Read || (slot.refreshes_in_flight == 0 && !self.is_fresh(slot));
        if !start {
            return (filled, None);
        }
        slot.begin_refresh();
        let ticket = slots.next_ticket();
        drop(slots);
        (filled, Some(self.refreshing(key, ticket)))
    }

    fn refreshing(&'static self, key: &str, ticket: u64) -> Refreshing<T> {
        Refreshing {
            cache: self,
            key: key.to_owned(),
            ticket,
            settled: false,
        }
    }

    fn rewarm_stale(&'static self, kept_warm: &dyn Fn(&str) -> bool, refresh_ahead: Duration) {
        let idle_after = self.idle_after();
        let mut slots = self.lock();
        let stale: Vec<(String, Fetch<T>)> = slots
            .by_key
            .iter()
            .filter(|(_, slot)| slot.refreshes_in_flight == 0)
            .filter(|(key, slot)| {
                if kept_warm(key.as_str()) {
                    !self.fresh_for(slot, refresh_ahead)
                } else {
                    !self.is_fresh(slot) && slot.read_at.is_some_and(|t| t.elapsed() < idle_after)
                }
            })
            .filter_map(|(key, slot)| slot.fetch.clone().map(|f| (key.clone(), f)))
            .collect();
        let mut due = Vec::with_capacity(stale.len());
        for (key, fetch) in stale {
            let ticket = slots.next_ticket();
            if let Some(slot) = slots.by_key.get_mut(&key) {
                slot.begin_refresh();
                due.push((self.refreshing(&key, ticket), fetch));
            }
        }
        drop(slots);
        for (refresh, fetch) in due {
            refresh.start(fetch);
        }
    }

    const fn idle_after(&self) -> Duration {
        self.ttl.saturating_mul(IDLE_TTLS_BEFORE_EVICTION)
    }

    fn remaining_fill(&self, slot: &Slot<T>) -> Duration {
        let expected = slot
            .last_fill_took
            .unwrap_or(crate::fanout::SYSTEM_DEADLINE);
        let in_flight_for = slot
            .refresh_started_at
            .map_or(Duration::ZERO, |t| t.elapsed());
        expected.saturating_sub(in_flight_for).max(MIN_RETRY_AFTER)
    }

    fn is_fresh(&self, slot: &Slot<T>) -> bool {
        self.fresh_for(slot, Duration::ZERO)
    }

    fn fresh_for(&self, slot: &Slot<T>, ahead: Duration) -> bool {
        !slot.marked_stale
            && slot
                .attempted_at
                .is_some_and(|t| t.elapsed().saturating_add(ahead) < self.ttl)
    }

    fn store(&self, key: &str, ticket: u64, outcome: anyhow::Result<T>) {
        let mut slots = self.lock();
        if let Some(slot) = slots.by_key.get_mut(key)
            && slot.issued_this_incarnation(ticket)
        {
            slot.refreshes_in_flight = slot.refreshes_in_flight.saturating_sub(1);
            if ticket >= slot.newest_applied_ticket {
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
                slot.last_fill_took = slot.refresh_started_at.map(|t| t.elapsed());
                if ticket > slot.fresh_after_ticket {
                    slot.marked_stale = false;
                }
                slot.newest_applied_ticket = ticket;
                slot.filled.send_modify(|g| *g += 1);
            }
        }
        drop(slots);
        #[cfg(test)]
        self.note_settled();
    }

    fn release(&self, key: &str, ticket: u64) {
        let mut slots = self.lock();
        if let Some(slot) = slots.by_key.get_mut(key)
            && slot.issued_this_incarnation(ticket)
        {
            slot.refreshes_in_flight = slot.refreshes_in_flight.saturating_sub(1);
            slot.filled.send_modify(|g| *g += 1);
        }
        drop(slots);
        #[cfg(test)]
        self.note_settled();
    }

    #[cfg(test)]
    fn note_settled(&self) {
        self.settled.send_modify(|n| *n += 1);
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

    #[cfg(test)]
    pub(crate) async fn until_settled(&self, count: u64) {
        self.settled
            .subscribe()
            .wait_for(|settled| *settled >= count)
            .await
            .ok();
    }
}

impl<T: Send + Sync + 'static> Maintained for Swr<T> {
    fn maintain(&'static self, in_roster: Option<InRoster<'_>>, refresh_ahead: Duration) {
        let idle_after = self.idle_after();
        let member =
            |key: &str| self.keyed_by_system && in_roster.is_some_and(|f| f(system_of(key)));
        let kept_warm = |key: &str| self.when_idle == WhenIdle::KeepWarm || member(key);
        self.lock().by_key.retain(|key, slot| {
            let in_use = self.when_idle != WhenIdle::Evict
                || member(key.as_str())
                || slot.refreshes_in_flight > 0
                || slot.read_at.is_some_and(|t| t.elapsed() < idle_after);
            let listed = !self.keyed_by_system || in_roster.is_none_or(|f| f(system_of(key)));
            in_use && listed
        });
        self.rewarm_stale(&kept_warm, refresh_ahead);
    }

    fn forget_system(&self, system: &str) {
        if self.keyed_by_system {
            self.retain(|key| system_of(key) != system);
        }
    }

    fn forget_if_lists_containers(&self) {
        if self.on_container_change == OnContainerChange::Expire {
            self.expire();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test(start_paused = true)]
    async fn stale_read_answers_from_cache_without_waiting_on_the_source() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        CACHE.refresh("k", || async { Ok(1) }).await;
        let started = Instant::now();
        let got = CACHE
            .read("k", || async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok(2)
            })
            .await;
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(got.value.as_deref(), Some(&1));
        assert!(got.stale);
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_is_single_flight_per_key() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        for _ in 0..20 {
            CACHE
                .read("k", || async {
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    RELEASE.notified().await;
                    Ok(1)
                })
                .await;
        }
        assert_eq!(CACHE.refreshes_in_flight("k"), 1);
        RELEASE.notify_one();
        CACHE.until_settled(1).await;
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(CACHE.peek("k").unwrap().value.as_deref(), Some(&1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_cold_read_answers_warming_without_waiting() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let started = Instant::now();
        let cold = CACHE
            .read("k", || async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok(8)
            })
            .await;
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert!(cold.value.is_none());
        let err = cold.missing("probe");
        let warming = typed(&err);
        assert_eq!(warming.code.as_deref(), Some(WARMING_CODE));
        assert_eq!(warming.retry_after_ms, Some(10_000));
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiting_read_takes_a_fill_that_lands_within_its_budget() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let started = Instant::now();
        let cold = CACHE
            .read_waiting("k", crate::fanout::SYSTEM_DEADLINE, || async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok(8)
            })
            .await;
        assert_eq!(started.elapsed(), Duration::from_secs(3));
        assert_eq!(cold.value.as_deref(), Some(&8));
    }

    fn typed(err: &anyhow::Error) -> &crate::OrcaError {
        err.downcast_ref::<crate::OrcaError>().unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiting_read_past_its_budget_is_warming_with_a_retry_hint() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let started = Instant::now();
        let cold = CACHE
            .read_waiting("k", crate::fanout::SYSTEM_DEADLINE, || async {
                tokio::time::sleep(crate::fanout::SYSTEM_DEADLINE * 3).await;
                Ok(8)
            })
            .await;
        assert_eq!(started.elapsed(), crate::fanout::SYSTEM_DEADLINE);
        assert!(cold.value.is_none());
        let err = cold.missing("probe");
        let warming = typed(&err);
        assert_eq!(warming.kind, crate::ErrorKind::Unavailable);
        assert_eq!(warming.code.as_deref(), Some(WARMING_CODE));
        assert_eq!(warming.message, "probe: warming");
        assert_eq!(warming.retry_after_ms, Some(250));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refill_after_a_failed_fill_is_warming_and_names_the_failure() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        CACHE
            .refresh("k", || async { Err(anyhow::anyhow!("refused")) })
            .await;
        let refilling = CACHE
            .read("k", || async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok(8)
            })
            .await;
        let err = refilling.missing("probe");
        let warming = typed(&err);
        assert_eq!(warming.code.as_deref(), Some(WARMING_CODE));
        assert_eq!(
            warming.message,
            "probe: warming (last fill failed: refused)"
        );
        assert_eq!(warming.retry_after_ms, Some(250));
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiting_read_of_an_evicted_slot_waits_for_its_fill_again() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_secs(10)));
        CACHE.refresh("k", || async { Ok(1) }).await;
        tokio::time::advance(Duration::from_secs(45)).await;
        CACHE.maintain(None, Duration::ZERO);
        assert!(CACHE.peek("k").is_none());
        let again = CACHE
            .read_waiting("k", crate::fanout::SYSTEM_DEADLINE, || async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Ok(2)
            })
            .await;
        assert_eq!(again.value.as_deref(), Some(&2));
    }

    #[tokio::test(start_paused = true)]
    async fn first_fill_waits_only_up_to_its_budget() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let quick = CACHE
            .read_within(
                "fast",
                Some(Duration::from_secs(5)),
                boxed(|| async { Ok(7) }),
            )
            .await;
        assert_eq!(quick.value.as_deref(), Some(&7));
        let started = Instant::now();
        let slow = CACHE
            .read_within(
                "slow",
                Some(Duration::from_millis(30)),
                boxed(|| async {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    Ok(8)
                }),
            )
            .await;
        assert_eq!(started.elapsed(), Duration::from_millis(30));
        assert!(slow.value.is_none());
        assert_eq!(slow.missing_reason(), WARMING);
    }

    #[tokio::test(start_paused = true)]
    async fn a_filling_read_waits_for_the_first_answer() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let got = CACHE
            .read_filling("k", || async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok(4)
            })
            .await;
        assert_eq!(got.value.as_deref(), Some(&4));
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
            .read("k", || async {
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

    #[tokio::test(start_paused = true)]
    async fn a_panicking_fetch_records_an_error_and_does_not_wedge_the_key() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        let first = CACHE
            .refresh("k", || async { panic!("fetch blew up") })
            .await;
        assert!(first.value.is_none());
        assert_eq!(first.error.as_deref(), Some("refresh panicked"));
        assert_eq!(CACHE.refreshes_in_flight("k"), 0);
        CACHE.read("k", || async { Ok(5) }).await;
        CACHE.until_settled(2).await;
        let recovered = CACHE.peek("k").unwrap();
        assert_eq!(recovered.value.as_deref(), Some(&5));
        assert!(recovered.error.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_stops_waiting_does_not_cancel_or_fail_the_refresh() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        let gave_up = tokio::time::timeout(
            Duration::from_millis(10),
            CACHE.refresh("k", || async {
                RELEASE.notified().await;
                Ok(9)
            }),
        )
        .await;
        assert!(gave_up.is_err());
        assert!(CACHE.peek("k").unwrap().error.is_none());
        assert_eq!(CACHE.refreshes_in_flight("k"), 1);
        RELEASE.notify_one();
        CACHE.until_settled(1).await;
        assert_eq!(CACHE.peek("k").unwrap().value.as_deref(), Some(&9));
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_revalidate_records_no_failure() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_secs(10)));
        CACHE.refresh("k", || async { Ok(1) }).await;
        tokio::time::advance(Duration::from_secs(11)).await;
        let gave_up = tokio::time::timeout(
            Duration::from_secs(2),
            CACHE.revalidate("k", std::future::pending),
        )
        .await;
        assert!(gave_up.is_err());
        let cached = CACHE.peek("k").unwrap();
        assert!(cached.error.is_none());
        assert_eq!(cached.value.as_deref(), Some(&1));
    }

    #[test]
    fn a_refresh_cancelled_by_runtime_shutdown_releases_the_key_without_an_error() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            CACHE
                .read_waiting("k", Duration::ZERO, std::future::pending)
                .await;
            tokio::task::yield_now().await;
        });
        drop(runtime);
        assert!(CACHE.peek("k").unwrap().error.is_none());
        assert_eq!(CACHE.refreshes_in_flight("k"), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_older_background_result_never_overwrites_a_newer_forced_one() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static BACKGROUND_CALLS: AtomicUsize = AtomicUsize::new(0);
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        CACHE
            .read("k", || async {
                BACKGROUND_CALLS.fetch_add(1, Ordering::SeqCst);
                RELEASE.notified().await;
                Ok(1)
            })
            .await;
        let forced = CACHE.refresh("k", || async { Ok(2) }).await;
        assert_eq!(forced.value.as_deref(), Some(&2));
        CACHE
            .read("k", || async {
                BACKGROUND_CALLS.fetch_add(1, Ordering::SeqCst);
                Ok(3)
            })
            .await;
        RELEASE.notify_one();
        CACHE.until_settled(2).await;
        assert_eq!(BACKGROUND_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(CACHE.peek("k").unwrap().value.as_deref(), Some(&2));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refresh_that_lands_after_its_key_was_removed_does_not_bring_it_back() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::ZERO));
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        CACHE
            .read("k", || async {
                RELEASE.notified().await;
                Ok(1)
            })
            .await;
        CACHE.remove("k");
        RELEASE.notify_one();
        CACHE.until_settled(1).await;
        assert!(CACHE.peek("k").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_refresh_from_before_removal_does_not_land_in_the_recreated_key() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        static RELEASE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
        CACHE
            .read("k", || async {
                RELEASE.notified().await;
                Ok(1)
            })
            .await;
        CACHE.remove("k");
        CACHE.refresh("k", || async { Ok(2) }).await;
        RELEASE.notify_one();
        CACHE.until_settled(2).await;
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
    async fn maintenance_prunes_only_caches_keyed_by_system() {
        static PER_SYSTEM: LazyLock<Swr<u32>> =
            LazyLock::new(|| Swr::per_system(Duration::from_mins(1)));
        static PLAIN: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let retired = format!("retired{KEY_SEPARATOR}scope{KEY_SEPARATOR}v");
        PER_SYSTEM.refresh(&retired, || async { Ok(1) }).await;
        PLAIN.refresh("all", || async { Ok(1) }).await;
        let roster = HashSet::from(["live".to_owned()]);
        let in_roster = |system: &str| roster.contains(system);
        PER_SYSTEM.maintain(Some(&in_roster), Duration::ZERO);
        PLAIN.maintain(Some(&in_roster), Duration::ZERO);
        assert!(PER_SYSTEM.peek(&retired).is_none());
        assert!(PLAIN.peek("all").is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_roster_member_slot_is_refreshed_ahead_of_going_stale_and_never_evicted() {
        static CACHE: LazyLock<Swr<usize>> =
            LazyLock::new(|| Swr::per_system(Duration::from_secs(15)));
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let member = format!("member{KEY_SEPARATOR}scope{KEY_SEPARATOR}v");
        let departed = format!("departed{KEY_SEPARATOR}scope{KEY_SEPARATOR}v");
        CACHE.prefill(&member, || async {
            Ok(CALLS.fetch_add(1, Ordering::SeqCst))
        });
        CACHE.refresh(&departed, || async { Ok(9) }).await;
        CACHE.until_settled(2).await;
        let roster = HashSet::from(["member".to_owned()]);
        let in_roster = |system: &str| roster.contains(system);
        tokio::time::advance(Duration::from_secs(5)).await;
        CACHE.maintain(Some(&in_roster), Duration::from_secs(15));
        CACHE.until_settled(3).await;
        assert!(CACHE.peek(&departed).is_none());
        tokio::time::advance(Duration::from_mins(10)).await;
        CACHE.maintain(Some(&in_roster), Duration::from_secs(15));
        CACHE.until_settled(4).await;
        let warm = CACHE.peek(&member).unwrap();
        assert_eq!(warm.value.as_deref(), Some(&2));
        assert!(!warm.stale);
    }

    #[tokio::test(start_paused = true)]
    async fn a_prefilled_slot_answers_the_first_read_from_cache() {
        static CACHE: LazyLock<Swr<u32>> =
            LazyLock::new(|| Swr::per_system(Duration::from_mins(1)));
        CACHE.prefill("member", || async { Ok(4) });
        CACHE.prefill("member", || async { Ok(5) });
        CACHE.until_settled(1).await;
        let started = Instant::now();
        let first = CACHE.read("member", || async { Ok(6) }).await;
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(first.value.as_deref(), Some(&4));
        assert!(!first.stale);
    }

    #[tokio::test(start_paused = true)]
    async fn maintenance_evicts_keys_nobody_read_for_four_ttls() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_secs(10)));
        CACHE.refresh("idle", || async { Ok(1) }).await;
        tokio::time::advance(Duration::from_secs(30)).await;
        CACHE.refresh("recent", || async { Ok(2) }).await;
        tokio::time::advance(Duration::from_secs(15)).await;
        CACHE.maintain(None, Duration::ZERO);
        assert!(CACHE.peek("idle").is_none());
        assert!(CACHE.peek("recent").is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn the_cache_never_holds_more_than_its_cap_evicting_the_least_recently_read() {
        static CACHE: LazyLock<Swr<usize>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        for n in 0..=MAX_KEYS_PER_CACHE {
            CACHE
                .refresh(&n.to_string(), move || async move { Ok(n) })
                .await;
            tokio::time::advance(Duration::from_millis(1)).await;
        }
        assert_eq!(CACHE.lock().by_key.len(), MAX_KEYS_PER_CACHE);
        assert!(CACHE.peek("0").is_none());
        assert!(CACHE.peek(&MAX_KEYS_PER_CACHE.to_string()).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn maintenance_rewarms_a_stale_key_that_is_still_being_read() {
        static CACHE: LazyLock<Swr<usize>> = LazyLock::new(|| Swr::new(Duration::from_secs(10)));
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        CACHE
            .refresh("k", || async { Ok(CALLS.fetch_add(1, Ordering::SeqCst)) })
            .await;
        tokio::time::advance(Duration::from_secs(11)).await;
        CACHE.maintain(None, Duration::ZERO);
        CACHE.until_settled(2).await;
        let rewarmed = CACHE.peek("k").unwrap();
        assert_eq!(rewarmed.value.as_deref(), Some(&1));
        assert!(!rewarmed.stale);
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

    #[tokio::test(start_paused = true)]
    async fn a_container_change_expires_only_container_listings() {
        static LISTING: LazyLock<Swr<u32>> =
            LazyLock::new(|| Swr::new(Duration::from_mins(1)).listing_containers());
        static OTHER: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        LISTING.refresh("k", || async { Ok(1) }).await;
        OTHER.refresh("k", || async { Ok(1) }).await;
        forget_container_listings();
        assert!(
            LISTING
                .peek("k")
                .is_some_and(|c| c.stale && c.value.is_some())
        );
        assert!(OTHER.peek("k").is_some_and(|c| !c.stale));
    }

    #[tokio::test(start_paused = true)]
    async fn a_container_change_expires_a_fleet_listing_but_keeps_its_rows() {
        static FLEET: LazyLock<Swr<u32>> =
            LazyLock::new(|| Swr::per_system(Duration::from_mins(1)).listing_containers());
        tokio::time::advance(Duration::from_mins(2)).await;
        FLEET.refresh("node-1", || async { Ok(1) }).await;
        forget_container_listings();
        let expired = FLEET.peek("node-1").unwrap();
        assert_eq!(expired.value.as_deref(), Some(&1));
        assert!(expired.stale);
    }

    #[tokio::test(start_paused = true)]
    async fn a_fetch_started_before_expiry_stores_as_stale() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        static RELEASE: tokio::sync::Notify = tokio::sync::Notify::const_new();
        tokio::time::advance(Duration::from_mins(2)).await;
        let slow = tokio::spawn(CACHE.refresh("k", || async {
            RELEASE.notified().await;
            Ok(1)
        }));
        tokio::task::yield_now().await;
        CACHE.expire();
        RELEASE.notify_one();
        slow.await.unwrap();
        let stored = CACHE.peek("k").unwrap();
        assert_eq!(stored.value.as_deref(), Some(&1));
        assert!(stored.stale);
    }

    #[tokio::test(start_paused = true)]
    async fn a_value_kept_past_its_idle_bound_is_refilled_before_it_is_served() {
        static CACHE: LazyLock<Swr<u32>> =
            LazyLock::new(|| Swr::new(Duration::from_secs(10)).kept_while_idle());
        CACHE.refresh("k", || async { Ok(1) }).await;
        tokio::time::advance(Duration::from_secs(39)).await;
        let recent = CACHE
            .read_waiting("k", Duration::from_secs(5), || async { Ok(2) })
            .await;
        assert_eq!(recent.value.as_deref(), Some(&1));
        CACHE.until_settled(2).await;
        tokio::time::advance(Duration::from_secs(41)).await;
        let refilled = CACHE
            .read_waiting("k", Duration::from_secs(5), || async { Ok(3) })
            .await;
        assert_eq!(refilled.value.as_deref(), Some(&3));
        assert!(!refilled.stale);
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_kept_key_is_neither_evicted_nor_recomputed() {
        static CACHE: LazyLock<Swr<usize>> =
            LazyLock::new(|| Swr::new(Duration::from_secs(10)).kept_while_idle());
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        CACHE
            .refresh("k", || async { Ok(CALLS.fetch_add(1, Ordering::SeqCst)) })
            .await;
        tokio::time::advance(Duration::from_mins(10)).await;
        CACHE.maintain(None, Duration::ZERO);
        tokio::task::yield_now().await;
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        let idle = CACHE.peek("k").unwrap();
        assert_eq!(idle.value.as_deref(), Some(&0));
        assert!(idle.stale);
    }

    #[tokio::test(start_paused = true)]
    async fn an_expired_slot_still_counts_as_attempted() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        CACHE.refresh("k", || async { Ok(1) }).await;
        CACHE.expire();
        assert!(!CACHE.never_attempted("k"));
        let got = CACHE.read("k", || async { Ok(2) }).await;
        assert_eq!(got.value.as_deref(), Some(&1));
        assert!(got.stale);
    }

    #[tokio::test(start_paused = true)]
    async fn a_warm_is_not_a_read() {
        static CACHE: LazyLock<Swr<usize>> = LazyLock::new(|| Swr::new(Duration::from_secs(10)));
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        CACHE
            .warm("k", || async { Ok(CALLS.fetch_add(1, Ordering::SeqCst)) })
            .await;
        tokio::time::advance(Duration::from_secs(11)).await;
        CACHE.maintain(None, Duration::ZERO);
        tokio::task::yield_now().await;
        assert!(CACHE.peek("k").is_none());
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }
}

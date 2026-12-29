use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_swap::ArcSwapOption;

static GENERATION: AtomicU64 = AtomicU64::new(0);

#[must_use]
pub fn current() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

pub fn bump() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

#[must_use]
pub fn epoch() -> u64 {
    static EPOCH: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        u64::try_from(nanos & u128::from(u64::MAX)).unwrap_or(0) ^ u64::from(std::process::id())
    })
}

struct Stamped<T> {
    generation: u64,
    value: Arc<T>,
}

pub struct GenerationCache<T> {
    slot: ArcSwapOption<Stamped<T>>,
    builds: AtomicU64,
}

impl<T> GenerationCache<T> {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slot: ArcSwapOption::const_empty(),
            builds: AtomicU64::new(0),
        }
    }

    pub fn get_or_build(&self, build: impl FnOnce() -> T) -> Arc<T> {
        let generation = current();
        if let Some(stamped) = self.slot.load().as_ref()
            && stamped.generation == generation
        {
            return Arc::clone(&stamped.value);
        }
        self.builds.fetch_add(1, Ordering::Relaxed);
        let value = Arc::new(build());
        self.slot.store(Some(Arc::new(Stamped {
            generation,
            value: Arc::clone(&value),
        })));
        value
    }

    #[must_use]
    pub fn builds(&self) -> u64 {
        self.builds.load(Ordering::Relaxed)
    }
}

impl<T> std::fmt::Debug for GenerationCache<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerationCache")
            .field("builds", &self.builds())
            .finish_non_exhaustive()
    }
}

impl<T> Default for GenerationCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebuilds_only_after_a_bump() {
        let cache: GenerationCache<u64> = GenerationCache::new();
        let first = cache.get_or_build(current);
        let builds = cache.builds();
        assert_eq!(*cache.get_or_build(|| u64::MAX), *first);
        assert_eq!(cache.builds(), builds);
        bump();
        assert_ne!(*cache.get_or_build(|| u64::MAX), *first);
        assert!(cache.builds() > builds);
    }
}

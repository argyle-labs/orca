use std::sync::atomic::{AtomicU64, Ordering};

static EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn current() -> u64 {
    EPOCH.load(Ordering::Acquire)
}

pub fn advance() {
    EPOCH.fetch_add(1, Ordering::AcqRel);
}

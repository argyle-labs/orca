use std::sync::atomic::{AtomicBool, Ordering};

static LISTENING: AtomicBool = AtomicBool::new(false);

pub fn set_listening(on: bool) {
    LISTENING.store(on, Ordering::Relaxed);
}

pub fn is_listening() -> bool {
    LISTENING.load(Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub struct RosterMember {
    pub id: String,
    pub hostname: String,
    pub addresses: Vec<String>,
    pub last_seen_at: i64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Roster {
    pub members: Vec<RosterMember>,
    pub secure: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct RosterSource(pub fn() -> anyhow::Result<Roster>);

inventory::collect!(RosterSource);

#[must_use]
pub fn roster() -> Option<anyhow::Result<Roster>> {
    inventory::iter::<RosterSource>()
        .next()
        .map(|source| (source.0)())
}

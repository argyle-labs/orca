use std::sync::atomic::{AtomicBool, Ordering};

static LISTENING: AtomicBool = AtomicBool::new(false);

pub fn set_listening(on: bool) {
    LISTENING.store(on, Ordering::Relaxed);
}

pub fn is_listening() -> bool {
    LISTENING.load(Ordering::Relaxed)
}

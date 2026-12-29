use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Default)]
pub struct SingleFlight(AtomicBool);

impl SingleFlight {
    #[must_use]
    pub const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    #[must_use]
    pub fn claim(&self) -> Option<InFlight<'_>> {
        (!self.0.swap(true, Ordering::AcqRel)).then(|| InFlight(&self.0))
    }

    #[must_use]
    pub fn in_flight(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
#[must_use = "the flight ends when this guard drops"]
pub struct InFlight<'a>(&'a AtomicBool);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_claim_holds_until_its_guard_drops() {
        let flight = SingleFlight::new();
        let held = flight.claim();
        assert!(held.is_some());
        assert!(flight.in_flight());
        assert!(flight.claim().is_none());
        assert!(flight.in_flight());
        drop(held);
        assert!(!flight.in_flight());
        assert!(flight.claim().is_some());
    }

    #[test]
    fn a_panicking_holder_releases_the_flight() {
        static FLIGHT: SingleFlight = SingleFlight::new();
        let held = FLIGHT.claim();
        let outcome = std::thread::spawn(move || {
            let _held = held;
            panic!("refresh failed");
        })
        .join();
        assert!(outcome.is_err());
        assert!(!FLIGHT.in_flight());
    }
}

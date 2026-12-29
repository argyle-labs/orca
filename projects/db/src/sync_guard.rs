use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use utils::time::{Backoff, BackoffMap};

const RETRY_FIRST: Duration = Duration::from_secs(30);
const RETRY_CAP: Duration = Duration::from_mins(30);
pub const CATCH_UP_WINDOW: Duration = Duration::from_mins(5);

const DETERMINISTIC_MARKERS: &[&str] = &[
    "no such column",
    "has no column named",
    "no such table",
    "authorization refused",
    "permission denied",
    "unknown noun",
    "noun is local-only",
    "unknown tool",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stream {
    CatchUp,
    Roster,
}

impl Stream {
    const fn label(self) -> &'static str {
        match self {
            Self::CatchUp => "catch-up sync",
            Self::Roster => "roster sync",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Transient,
    Deterministic,
}

#[must_use]
pub fn classify(error: &str) -> Failure {
    let lower = error.to_ascii_lowercase();
    if DETERMINISTIC_MARKERS.iter().any(|m| lower.contains(m)) {
        Failure::Deterministic
    } else {
        Failure::Transient
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncFailureVerdict {
    pub failure: Failure,
    pub retry_in: Duration,
    pub first: bool,
}

type SyncKey = (Stream, String);

#[derive(Debug)]
pub struct SyncGuard {
    backoff: BackoffMap<SyncKey>,
    catch_ups: HashMap<String, Instant>,
}

impl Default for SyncGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncGuard {
    #[must_use]
    pub fn new() -> Self {
        Self {
            backoff: BackoffMap::jittered(Backoff::new(RETRY_FIRST, RETRY_CAP)),
            catch_ups: HashMap::new(),
        }
    }

    #[must_use]
    pub fn ready(&self, stream: Stream, peer: &str, now: Instant) -> bool {
        self.backoff
            .remaining(&(stream, peer.to_owned()), now)
            .is_none()
    }

    pub fn admit_catch_up(&mut self, peer: &str, now: Instant) -> bool {
        self.catch_ups
            .retain(|_, at| now.saturating_duration_since(*at) < CATCH_UP_WINDOW);
        if !self.ready(Stream::CatchUp, peer, now) || self.catch_ups.contains_key(peer) {
            return false;
        }
        self.catch_ups.insert(peer.to_owned(), now);
        true
    }

    pub fn succeeded(&mut self, stream: Stream, peer: &str) {
        self.backoff.forget(&(stream, peer.to_owned()));
    }

    pub fn failed(
        &mut self,
        stream: Stream,
        peer: &str,
        error: &str,
        now: Instant,
    ) -> SyncFailureVerdict {
        let failure = classify(error);
        let key = (stream, peer.to_owned());
        let (retry_in, first) = match failure {
            Failure::Deterministic => self.backoff.fail_deterministic(key, now),
            Failure::Transient => self.backoff.fail(key, now),
        };
        SyncFailureVerdict {
            failure,
            retry_in,
            first,
        }
    }
}

static GUARD: LazyLock<Mutex<SyncGuard>> = LazyLock::new(|| Mutex::new(SyncGuard::new()));

fn with_guard<T>(f: impl FnOnce(&mut SyncGuard) -> T) -> T {
    f(&mut GUARD.lock().unwrap_or_else(PoisonError::into_inner))
}

#[must_use]
pub fn ready(stream: Stream, peer: &str) -> bool {
    with_guard(|g| g.ready(stream, peer, Instant::now()))
}

#[must_use]
pub fn admit_catch_up(peer: &str) -> bool {
    with_guard(|g| g.admit_catch_up(peer, Instant::now()))
}

pub fn succeeded(stream: Stream, peer: &str) {
    with_guard(|g| g.succeeded(stream, peer));
}

pub fn failed(stream: Stream, peer: &str, error: &str) -> SyncFailureVerdict {
    let verdict = with_guard(|g| g.failed(stream, peer, error, Instant::now()));
    match (verdict.failure, verdict.first) {
        (Failure::Deterministic, true) => {
            tracing::warn!(
                peer,
                stream = stream.label(),
                error,
                retry_in_secs = verdict.retry_in.as_secs(),
                "sync with peer fails the same way every time; stopped retrying"
            );
            raise_finding(stream, peer, error);
        }
        (Failure::Transient, true) => {
            tracing::warn!(
                peer,
                stream = stream.label(),
                error,
                retry_in_secs = verdict.retry_in.as_secs(),
                "sync with peer failed; backing off"
            );
        }
        (_, false) => {
            tracing::debug!(
                peer,
                stream = stream.label(),
                error,
                retry_in_secs = verdict.retry_in.as_secs(),
                "sync with peer still failing"
            );
        }
    }
    verdict
}

pub const FINDING_CODE: &str = "mesh.sync.deterministic";

fn finding_steps(stream: Stream, peer: &str, error: &str) -> contract::ManualSteps {
    contract::ManualSteps::new(format!(
        "{} with {peer} fails the same way on every attempt: {error}",
        stream.label()
    ))
    .step(
        "Run the same orca release on both systems",
        "A missing column or table means the two systems are on different database schemas; update the older one.",
    )
    .step(
        "Check the pairing",
        "An authorization refusal means this system is not allowed to sync with the peer; re-pair it or grant the role it needs.",
    )
    .command(format!("orca system health --id {peer}"))
    .verify(format!(
        "orca retries {} with {peer} at most every {} minutes and clears this once it succeeds",
        stream.label(),
        RETRY_CAP.as_secs() / 60
    ))
}

fn raise_finding(stream: Stream, peer: &str, error: &str) {
    let dedup_key = format!("{FINDING_CODE}:{}:{peer}", stream.label());
    let steps = finding_steps(stream, peer, error);
    let detail = format!(
        "{} with {peer} is failing deterministically: {error}",
        stream.label()
    );
    let raised = crate::open_default().and_then(|conn| {
        crate::action_items::raise(
            &conn,
            crate::action_items::Raise {
                dedup_key: &dedup_key,
                tool: "system.health",
                code: Some(FINDING_CODE),
                detail: &detail,
                steps: &steps,
                caller: None,
            },
        )
    });
    if let Err(e) = raised {
        tracing::warn!(peer, error = %format!("{e:#}"), "could not raise the sync finding");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "0190f5a2-0000-7000-8000-000000000001";

    #[test]
    fn schema_auth_and_noun_errors_are_deterministic() {
        for e in [
            "merge: table config_rows has no column named uuidv7",
            "fetch: SQLite: no such column: lww",
            "system.list: authorization refused",
            "Permission denied (ref 0190)",
            "noun is local-only",
        ] {
            assert_eq!(classify(e), Failure::Deterministic, "{e}");
        }
        for e in [
            "peer closed connection without sending TLS close_notify",
            "connection refused",
            "timed out",
        ] {
            assert_eq!(classify(e), Failure::Transient, "{e}");
        }
    }

    #[test]
    fn a_deterministic_failure_backs_off_to_the_cap_and_reports_first_once() {
        let mut g = SyncGuard::new();
        let now = Instant::now();
        let v = g.failed(Stream::CatchUp, PEER, "no such column: lww", now);
        assert_eq!(v.failure, Failure::Deterministic);
        assert!(v.first);
        assert!(v.retry_in >= RETRY_CAP);
        assert!(!g.ready(Stream::CatchUp, PEER, now + Duration::from_mins(29)));
        let again = g.failed(Stream::CatchUp, PEER, "no such column: lww", now);
        assert!(!again.first);
    }

    #[test]
    fn transient_failures_grow_from_the_base_with_jitter() {
        let mut g = SyncGuard::new();
        let now = Instant::now();
        let first = g.failed(Stream::Roster, PEER, "close_notify", now);
        assert_eq!(first.failure, Failure::Transient);
        assert!(first.retry_in >= RETRY_FIRST && first.retry_in < RETRY_FIRST * 2);
        assert!(!g.ready(Stream::Roster, PEER, now));
        assert!(g.ready(Stream::CatchUp, PEER, now));
        let second = g.failed(Stream::Roster, PEER, "close_notify", now);
        assert!(second.retry_in >= RETRY_FIRST * 2);
        g.succeeded(Stream::Roster, PEER);
        assert!(g.ready(Stream::Roster, PEER, now));
    }

    #[test]
    fn a_peer_coming_back_triggers_at_most_one_catch_up_per_window() {
        let mut g = SyncGuard::new();
        let now = Instant::now();
        assert!(g.admit_catch_up(PEER, now));
        for n in 1..=820 {
            assert!(!g.admit_catch_up(PEER, now + Duration::from_millis(n)));
        }
        assert!(g.admit_catch_up(PEER, now + CATCH_UP_WINDOW));
    }

    #[test]
    fn a_backed_off_peer_gets_no_catch_up() {
        let mut g = SyncGuard::new();
        let now = Instant::now();
        g.failed(Stream::CatchUp, PEER, "authorization refused", now);
        assert!(!g.admit_catch_up(PEER, now + CATCH_UP_WINDOW));
    }
}

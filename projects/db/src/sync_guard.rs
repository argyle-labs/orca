use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use utils::time::{Backoff, BackoffMap};

const RETRY_FIRST: Duration = Duration::from_secs(30);
const RETRY_CAP: Duration = Duration::from_mins(30);
const ESCALATE_AT_CAP: u32 = 3;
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
    pub at_cap: u32,
}

impl SyncFailureVerdict {
    #[must_use]
    pub const fn reached_cap(&self) -> bool {
        self.at_cap == 1
    }

    #[must_use]
    pub const fn escalates(&self) -> bool {
        match self.failure {
            Failure::Deterministic => self.first,
            Failure::Transient => self.at_cap == ESCALATE_AT_CAP,
        }
    }
}

type SyncKey = (Stream, String);

#[derive(Debug)]
pub struct SyncGuard {
    backoff: BackoffMap<SyncKey>,
    catch_ups: HashMap<String, Instant>,
    at_cap: HashMap<SyncKey, u32>,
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
            at_cap: HashMap::new(),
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
        let key = (stream, peer.to_owned());
        self.backoff.forget(&key);
        self.at_cap.remove(&key);
    }

    pub fn retain_peers<S: std::hash::BuildHasher>(&mut self, roster: &HashSet<String, S>) {
        self.at_cap.retain(|(_, peer), _| roster.contains(peer));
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
            Failure::Deterministic => self.backoff.fail_deterministic(key.clone(), now),
            Failure::Transient => self.backoff.fail(key.clone(), now),
        };
        let at_cap = if retry_in >= RETRY_CAP {
            let n = self.at_cap.entry(key).or_default();
            *n = n.saturating_add(1);
            *n
        } else {
            self.at_cap.remove(&key);
            0
        };
        SyncFailureVerdict {
            failure,
            retry_in,
            first,
            at_cap,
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
    resolve_finding(stream, peer);
}

pub fn retain_peers<S: std::hash::BuildHasher>(roster: &HashSet<String, S>) {
    with_guard(|g| g.retain_peers(roster));
}

pub fn failed(stream: Stream, peer: &str, error: &str) -> SyncFailureVerdict {
    let verdict = with_guard(|g| g.failed(stream, peer, error, Instant::now()));
    let retry_in_secs = verdict.retry_in.as_secs();
    let label = stream.label();
    match (verdict.failure, verdict.first) {
        (Failure::Deterministic, true) => {
            tracing::warn!(
                peer,
                stream = label,
                error,
                retry_in_secs,
                "sync with peer fails the same way every time; stopped retrying"
            );
        }
        (Failure::Transient, true) => {
            tracing::warn!(
                peer,
                stream = label,
                error,
                retry_in_secs,
                "sync with peer failed; backing off"
            );
        }
        (_, false) if verdict.reached_cap() => {
            tracing::warn!(
                peer,
                stream = label,
                error,
                retry_in_secs,
                "sync with peer still failing; backoff at its cap"
            );
        }
        (_, false) => {
            tracing::debug!(
                peer,
                stream = label,
                error,
                retry_in_secs,
                "sync with peer still failing"
            );
        }
    }
    if verdict.escalates() {
        raise_finding(stream, peer, error);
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

fn finding_key(stream: Stream, peer: &str) -> String {
    format!("{FINDING_CODE}:{}:{peer}", stream.label())
}

fn raise_finding(stream: Stream, peer: &str, error: &str) {
    let dedup_key = finding_key(stream, peer);
    let steps = finding_steps(stream, peer, error);
    let detail = format!("{} with {peer} keeps failing: {error}", stream.label());
    let raised = crate::pool::with_pooled_or_open(|conn| {
        crate::action_items::raise(
            conn,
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

fn resolve_open_finding(conn: &rusqlite::Connection, dedup_key: &str) -> anyhow::Result<()> {
    if let Some(item) = crate::action_items::find(conn, dedup_key, contract::ActionState::Pending)?
    {
        crate::action_items::transition(
            conn,
            &item.id,
            contract::ActionState::Pending,
            contract::ActionState::Completed,
            Some("sync with the peer succeeded"),
        )?;
    }
    Ok(())
}

fn resolve_finding(stream: Stream, peer: &str) {
    let dedup_key = finding_key(stream, peer);
    if let Err(e) = crate::pool::with_pooled_or_open(|conn| resolve_open_finding(conn, &dedup_key))
    {
        tracing::warn!(peer, error = %format!("{e:#}"), "could not resolve the sync finding");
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
    fn a_transient_failure_warns_at_the_cap_and_escalates_after_three_capped_attempts() {
        let mut g = SyncGuard::new();
        let now = Instant::now();
        let verdicts: Vec<SyncFailureVerdict> = (0..12)
            .map(|_| g.failed(Stream::Roster, PEER, "timed out", now))
            .collect();
        let first_capped = verdicts.iter().position(|v| v.at_cap > 0).unwrap();
        assert!(verdicts[first_capped].reached_cap());
        assert!(!verdicts[first_capped].escalates());
        assert!(verdicts[first_capped + 2].escalates());
        assert_eq!(verdicts.iter().filter(|v| v.escalates()).count(), 1);
        g.succeeded(Stream::Roster, PEER);
        assert_eq!(g.failed(Stream::Roster, PEER, "timed out", now).at_cap, 0);
    }

    #[test]
    fn a_reachable_peer_is_dialed_on_the_next_roster_tick() {
        let mut g = SyncGuard::new();
        let now = Instant::now();
        g.failed(Stream::Roster, PEER, "connection refused", now);
        assert!(!g.ready(Stream::Roster, PEER, now));
        g.succeeded(Stream::Roster, PEER);
        assert!(g.ready(Stream::Roster, PEER, now));
    }

    #[test]
    fn a_departed_peer_loses_its_capped_count() {
        let mut g = SyncGuard::new();
        let now = Instant::now();
        for _ in 0..12 {
            g.failed(Stream::Roster, PEER, "timed out", now);
        }
        g.retain_peers(&HashSet::new());
        assert!(g.at_cap.is_empty());
    }

    #[test]
    fn succeeding_completes_a_finding_raised_before_a_restart() {
        let conn = crate::testing::test_conn().unwrap();
        let key = finding_key(Stream::Roster, PEER);
        let steps = finding_steps(Stream::Roster, PEER, "timed out");
        let item = crate::action_items::raise(
            &conn,
            crate::action_items::Raise {
                dedup_key: &key,
                tool: "system.health",
                code: Some(FINDING_CODE),
                detail: "d",
                steps: &steps,
                caller: None,
            },
        )
        .unwrap();
        let mut restarted = SyncGuard::new();
        restarted.succeeded(Stream::Roster, PEER);
        resolve_open_finding(&conn, &key).unwrap();
        let after = crate::action_items::get(&conn, &item.id).unwrap().unwrap();
        assert_eq!(after.state, contract::ActionState::Completed);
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

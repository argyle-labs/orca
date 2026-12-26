use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use utils::time::Timestamp;

use crate::{AdapterError, Container, Liveness, RuntimeAdapter, RuntimeKind};

pub const WEDGE_ARM_THRESHOLD: u32 = 2;

pub const MAX_RECOVERY_ATTEMPTS: u32 = 3;

pub const MIN_BACKOFF_BETWEEN_ATTEMPTS_SECS: i64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecoveryOutcome {
    Succeeded,
    Failed { error: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WedgeRecord {
    pub host: String,
    pub runtime: RuntimeKind,
    pub container_id: String,

    pub consecutive_wedged_ticks: u32,

    pub first_wedged_at: Option<Timestamp>,

    pub recovery_attempts: u32,
    pub last_attempt_at: Option<Timestamp>,
    pub last_attempt_outcome: Option<RecoveryOutcome>,

    pub escalated: bool,

    pub notified_detected: bool,
}

impl WedgeRecord {
    #[must_use]
    pub fn new(host: &str, runtime: RuntimeKind, container_id: &str, now: Timestamp) -> Self {
        Self {
            host: host.to_owned(),
            runtime,
            container_id: container_id.to_owned(),
            consecutive_wedged_ticks: 1,
            first_wedged_at: Some(now),
            recovery_attempts: 0,
            last_attempt_at: None,
            last_attempt_outcome: None,
            escalated: false,
            notified_detected: false,
        }
    }

    #[must_use]
    pub const fn backoff_satisfied(&self, now: Timestamp) -> bool {
        match self.last_attempt_at {
            None => true,
            Some(t) => (now.unix_seconds() - t.unix_seconds()) >= MIN_BACKOFF_BETWEEN_ATTEMPTS_SECS,
        }
    }

    #[must_use]
    pub fn wedged_duration_secs(&self, now: Timestamp) -> f64 {
        self.first_wedged_at
            .map_or(0.0, |t| millis_as_secs(now.unix_millis() - t.unix_millis()))
    }
}

fn millis_as_secs(millis: i64) -> f64 {
    let whole = i32::try_from(millis / 1_000).unwrap_or(i32::MAX);
    let fraction = i32::try_from(millis % 1_000).unwrap_or(0);
    f64::from(whole) + f64::from(fraction) / 1_000.0
}

pub trait WedgeStore: Send + Sync {
    fn load(
        &self,
        host: &str,
        runtime: RuntimeKind,
        container_id: &str,
    ) -> Result<Option<WedgeRecord>, WedgeError>;

    fn save(&self, record: &WedgeRecord) -> Result<(), WedgeError>;

    fn delete(
        &self,
        host: &str,
        runtime: RuntimeKind,
        container_id: &str,
    ) -> Result<(), WedgeError>;

    fn list(&self) -> Result<Vec<WedgeRecord>, WedgeError>;

    fn retain_active(
        &self,
        live_keys: &std::collections::HashSet<(String, RuntimeKind, String)>,
    ) -> Result<(), WedgeError>;
}

const fn wedge_record_is_actionable(record: &WedgeRecord) -> bool {
    record.escalated
}

#[derive(Debug, thiserror::Error)]
pub enum WedgeError {
    #[error("wedge store I/O: {0}")]
    Io(String),
    #[error("wedge store decode: {0}")]
    Decode(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RecordKey {
    host: String,
    runtime: RuntimeKind,
    container_id: String,
}

impl RecordKey {
    fn from_record(r: &WedgeRecord) -> Self {
        Self {
            host: r.host.clone(),
            runtime: r.runtime,
            container_id: r.container_id.clone(),
        }
    }

    fn make(host: &str, runtime: RuntimeKind, container_id: &str) -> Self {
        Self {
            host: host.to_owned(),
            runtime,
            container_id: container_id.to_owned(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct FileLayout {
    records: Vec<WedgeRecord>,
}

#[derive(Debug)]
pub struct FileStore {
    path: PathBuf,
    inner: Mutex<HashMap<RecordKey, WedgeRecord>>,
    loaded: Mutex<bool>,
}

impl FileStore {
    #[must_use]
    pub fn new(dir: &Path) -> Self {
        let path = dir.join("wedge_state.json");
        Self {
            path,
            inner: Mutex::new(HashMap::new()),
            loaded: Mutex::new(false),
        }
    }

    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        crate::breaker::FileStore::default_path()
    }

    fn ensure_loaded(
        &self,
        guard: &mut MutexGuard<'_, HashMap<RecordKey, WedgeRecord>>,
    ) -> Result<(), WedgeError> {
        let mut loaded_g = self
            .loaded
            .lock()
            .map_err(|e| WedgeError::Io(format!("loaded mutex poisoned: {e}")))?;
        if *loaded_g {
            return Ok(());
        }
        if self.path.exists() {
            let bytes = fs::read(&self.path)
                .map_err(|e| WedgeError::Io(format!("read {}: {e}", self.path.display())))?;
            if !bytes.is_empty() {
                let layout: FileLayout = serde_json::from_slice(&bytes)
                    .map_err(|e| WedgeError::Decode(format!("{}: {e}", self.path.display())))?;
                for r in layout.records {
                    guard.insert(RecordKey::from_record(&r), r);
                }
            }
        }
        *loaded_g = true;
        drop(loaded_g);
        Ok(())
    }

    fn flush(
        &self,
        guard: &MutexGuard<'_, HashMap<RecordKey, WedgeRecord>>,
    ) -> Result<(), WedgeError> {
        let layout = FileLayout {
            records: guard.values().cloned().collect(),
        };
        let body = serde_json::to_vec_pretty(&layout)
            .map_err(|e| WedgeError::Decode(format!("encode: {e}")))?;
        utils::atomic::write_mkdir(&self.path, &body)
            .map_err(|e| WedgeError::Io(format!("persist {}: {e}", self.path.display())))?;
        Ok(())
    }
}

impl WedgeStore for FileStore {
    fn load(
        &self,
        host: &str,
        runtime: RuntimeKind,
        container_id: &str,
    ) -> Result<Option<WedgeRecord>, WedgeError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("inner mutex poisoned: {e}")))?;
        self.ensure_loaded(&mut guard)?;
        Ok(guard
            .get(&RecordKey::make(host, runtime, container_id))
            .cloned())
    }

    fn save(&self, record: &WedgeRecord) -> Result<(), WedgeError> {
        let key = RecordKey::from_record(record);
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("inner mutex poisoned: {e}")))?;
        self.ensure_loaded(&mut guard)?;
        guard.insert(key, record.clone());
        let flushed = self.flush(&guard);
        drop(guard);
        flushed
    }

    fn delete(
        &self,
        host: &str,
        runtime: RuntimeKind,
        container_id: &str,
    ) -> Result<(), WedgeError> {
        let key = RecordKey::make(host, runtime, container_id);
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("inner mutex poisoned: {e}")))?;
        self.ensure_loaded(&mut guard)?;
        let flushed = if guard.remove(&key).is_some() {
            self.flush(&guard)
        } else {
            Ok(())
        };
        drop(guard);
        flushed
    }

    fn list(&self) -> Result<Vec<WedgeRecord>, WedgeError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("inner mutex poisoned: {e}")))?;
        self.ensure_loaded(&mut guard)?;
        Ok(guard.values().cloned().collect())
    }

    fn retain_active(
        &self,
        live_keys: &std::collections::HashSet<(String, RuntimeKind, String)>,
    ) -> Result<(), WedgeError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("inner mutex poisoned: {e}")))?;
        self.ensure_loaded(&mut guard)?;
        let before = guard.len();
        guard.retain(|key, record| {
            let live =
                live_keys.contains(&(key.host.clone(), key.runtime, key.container_id.clone()));
            live || wedge_record_is_actionable(record)
        });
        let flushed = if guard.len() == before {
            Ok(())
        } else {
            self.flush(&guard)
        };
        drop(guard);
        flushed
    }
}

#[derive(Debug)]
pub struct MemoryStore {
    inner: Mutex<HashMap<RecordKey, WedgeRecord>>,
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryStore {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }
}

impl WedgeStore for MemoryStore {
    fn load(
        &self,
        host: &str,
        runtime: RuntimeKind,
        container_id: &str,
    ) -> Result<Option<WedgeRecord>, WedgeError> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("memory mutex poisoned: {e}")))?;
        Ok(guard
            .get(&RecordKey::make(host, runtime, container_id))
            .cloned())
    }

    fn save(&self, record: &WedgeRecord) -> Result<(), WedgeError> {
        let key = RecordKey::from_record(record);
        self.inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("memory mutex poisoned: {e}")))?
            .insert(key, record.clone());
        Ok(())
    }

    fn delete(
        &self,
        host: &str,
        runtime: RuntimeKind,
        container_id: &str,
    ) -> Result<(), WedgeError> {
        let key = RecordKey::make(host, runtime, container_id);
        self.inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("memory mutex poisoned: {e}")))?
            .remove(&key);
        Ok(())
    }

    fn list(&self) -> Result<Vec<WedgeRecord>, WedgeError> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("memory mutex poisoned: {e}")))?;
        Ok(guard.values().cloned().collect())
    }

    fn retain_active(
        &self,
        live_keys: &std::collections::HashSet<(String, RuntimeKind, String)>,
    ) -> Result<(), WedgeError> {
        self.inner
            .lock()
            .map_err(|e| WedgeError::Io(format!("memory mutex poisoned: {e}")))?
            .retain(|key, record| {
                let live =
                    live_keys.contains(&(key.host.clone(), key.runtime, key.container_id.clone()));
                live || wedge_record_is_actionable(record)
            });
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnwedgeOutcome {
    pub recovered: bool,
    pub attempt_duration_secs: f64,
    pub post_probe: Liveness,
    pub error: Option<String>,
}

pub async fn attempt_unwedge(
    adapter: &dyn RuntimeAdapter,
    container: &Container,
) -> Result<UnwedgeOutcome, AdapterError> {
    let recoverer = adapter.wedge_recoverer().ok_or_else(|| {
        AdapterError::Refused(format!(
            "runtime {} does not support unwedge",
            adapter.kind().as_str()
        ))
    })?;

    let started = std::time::Instant::now();
    let call_result = recoverer.attempt_unwedge(container).await;
    contract::swr::forget_container_listings();
    let post_probe = adapter.probe_liveness(container).await;
    let elapsed = started.elapsed().as_secs_f64();

    let (live_again, error) = match call_result {
        Ok(()) => (matches!(post_probe, Liveness::Live), None),
        Err(e) => (false, Some(e.to_string())),
    };

    Ok(UnwedgeOutcome {
        recovered: live_again,
        attempt_duration_secs: elapsed,
        post_probe,
        error,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum WedgeEvent {
    Detected {
        host: String,
        runtime: RuntimeKind,
        container_id: String,
        container_name: String,
        first_wedged_at: Timestamp,
    },
    RecoveryAttempted {
        host: String,
        runtime: RuntimeKind,
        container_id: String,
        container_name: String,
        attempt_number: u32,
    },
    RecoverySucceeded {
        host: String,
        runtime: RuntimeKind,
        container_id: String,
        container_name: String,
        attempts_taken: u32,
        total_wedged_duration_secs: f64,
    },
    RecoveryFailed {
        host: String,
        runtime: RuntimeKind,
        container_id: String,
        container_name: String,
        attempt_number: u32,
        error: String,
    },
    Unrecoverable {
        host: String,
        runtime: RuntimeKind,
        container_id: String,
        container_name: String,
        attempts: u32,
        first_wedged_at: Timestamp,
    },
    Recovered {
        host: String,
        runtime: RuntimeKind,
        container_id: String,
        container_name: String,
        attempts: u32,
        total_wedged_duration_secs: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextAction {
    Save(WedgeRecord),
    Delete,
    AttemptRecovery(WedgeRecord),
    Noop,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ObservationResult {
    pub next_action: NextAction,
    pub events: Vec<WedgeEvent>,
}

#[must_use]
pub fn is_unwedge_manual(container: &Container) -> bool {
    container.has_label("orca.unwedge", "manual")
}

#[must_use]
pub fn process_liveness_observation(
    prior: Option<WedgeRecord>,
    observed: Liveness,
    container: &Container,
    has_recoverer: bool,
    now: Timestamp,
) -> ObservationResult {
    match observed {
        Liveness::Live => observation_live(prior, container, now),
        Liveness::Wedged => observation_wedged(prior, container, has_recoverer, now),
        Liveness::NotApplicable | Liveness::Unknown => prior.map_or_else(
            || ObservationResult {
                next_action: NextAction::Noop,
                events: Vec::new(),
            },
            |r| ObservationResult {
                next_action: NextAction::Save(r),
                events: Vec::new(),
            },
        ),
    }
}

fn observation_live(
    prior: Option<WedgeRecord>,
    container: &Container,
    now: Timestamp,
) -> ObservationResult {
    match prior {
        None => ObservationResult {
            next_action: NextAction::Noop,
            events: Vec::new(),
        },
        Some(r) if r.recovery_attempts == 0 => ObservationResult {
            next_action: NextAction::Delete,
            events: Vec::new(),
        },
        Some(r) => {
            let duration = r.wedged_duration_secs(now);
            ObservationResult {
                next_action: NextAction::Delete,
                events: vec![WedgeEvent::Recovered {
                    host: r.host.clone(),
                    runtime: r.runtime,
                    container_id: r.container_id.clone(),
                    container_name: container.name.clone(),
                    attempts: r.recovery_attempts,
                    total_wedged_duration_secs: duration,
                }],
            }
        }
    }
}

fn observation_wedged(
    prior: Option<WedgeRecord>,
    container: &Container,
    has_recoverer: bool,
    now: Timestamp,
) -> ObservationResult {
    let manual = is_unwedge_manual(container);
    let mut events = Vec::new();

    let mut record = match prior {
        Some(mut r) => {
            r.consecutive_wedged_ticks = r.consecutive_wedged_ticks.saturating_add(1);
            r
        }
        None => WedgeRecord::new(&container.host, container.runtime, &container.id, now),
    };

    if !record.notified_detected {
        events.push(WedgeEvent::Detected {
            host: record.host.clone(),
            runtime: record.runtime,
            container_id: record.container_id.clone(),
            container_name: container.name.clone(),
            first_wedged_at: record.first_wedged_at.unwrap_or(now),
        });
        record.notified_detected = true;
    }

    if record.escalated {
        return ObservationResult {
            next_action: NextAction::Save(record),
            events,
        };
    }

    let arm_reached = record.consecutive_wedged_ticks >= WEDGE_ARM_THRESHOLD;

    if arm_reached && (manual || !has_recoverer) {
        record.escalated = true;
        events.push(WedgeEvent::Unrecoverable {
            host: record.host.clone(),
            runtime: record.runtime,
            container_id: record.container_id.clone(),
            container_name: container.name.clone(),
            attempts: record.recovery_attempts,
            first_wedged_at: record.first_wedged_at.unwrap_or(now),
        });
        return ObservationResult {
            next_action: NextAction::Save(record),
            events,
        };
    }

    if record.recovery_attempts >= MAX_RECOVERY_ATTEMPTS {
        record.escalated = true;
        events.push(WedgeEvent::Unrecoverable {
            host: record.host.clone(),
            runtime: record.runtime,
            container_id: record.container_id.clone(),
            container_name: container.name.clone(),
            attempts: record.recovery_attempts,
            first_wedged_at: record.first_wedged_at.unwrap_or(now),
        });
        return ObservationResult {
            next_action: NextAction::Save(record),
            events,
        };
    }

    if arm_reached && record.backoff_satisfied(now) {
        events.push(WedgeEvent::RecoveryAttempted {
            host: record.host.clone(),
            runtime: record.runtime,
            container_id: record.container_id.clone(),
            container_name: container.name.clone(),
            attempt_number: record.recovery_attempts + 1,
        });
        return ObservationResult {
            next_action: NextAction::AttemptRecovery(record),
            events,
        };
    }

    ObservationResult {
        next_action: NextAction::Save(record),
        events,
    }
}

#[must_use]
pub fn process_recovery_outcome(
    mut record: WedgeRecord,
    outcome: &UnwedgeOutcome,
    container: &Container,
    now: Timestamp,
) -> ObservationResult {
    record.recovery_attempts = record.recovery_attempts.saturating_add(1);
    record.last_attempt_at = Some(now);

    if outcome.recovered {
        record.last_attempt_outcome = Some(RecoveryOutcome::Succeeded);
        let duration = record.wedged_duration_secs(now);
        return ObservationResult {
            next_action: NextAction::Delete,
            events: vec![WedgeEvent::RecoverySucceeded {
                host: record.host.clone(),
                runtime: record.runtime,
                container_id: record.container_id.clone(),
                container_name: container.name.clone(),
                attempts_taken: record.recovery_attempts,
                total_wedged_duration_secs: duration,
            }],
        };
    }

    let error = outcome
        .error
        .clone()
        .unwrap_or_else(|| "post-attempt still wedged".to_owned());
    record.last_attempt_outcome = Some(RecoveryOutcome::Failed {
        error: error.clone(),
    });

    let mut events = vec![WedgeEvent::RecoveryFailed {
        host: record.host.clone(),
        runtime: record.runtime,
        container_id: record.container_id.clone(),
        container_name: container.name.clone(),
        attempt_number: record.recovery_attempts,
        error,
    }];

    if record.recovery_attempts >= MAX_RECOVERY_ATTEMPTS && !record.escalated {
        record.escalated = true;
        events.push(WedgeEvent::Unrecoverable {
            host: record.host.clone(),
            runtime: record.runtime,
            container_id: record.container_id.clone(),
            container_name: container.name.clone(),
            attempts: record.recovery_attempts,
            first_wedged_at: record.first_wedged_at.unwrap_or(now),
        });
    }

    ObservationResult {
        next_action: NextAction::Save(record),
        events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_runtime::{FakeRuntime, ScriptedRecoverer};
    use container_runtime::{ContainerState, RestartPolicy, RuntimeKind};

    fn sample_container() -> Container {
        Container {
            id: "113".to_owned(),
            name: "jellyfin".to_owned(),
            runtime: RuntimeKind::Lxc,
            host: "operator-pve-a".to_owned(),
            state: ContainerState::Running,
            health: contract::health::Health::Unknown,
            restart_policy: RestartPolicy::UnlessStopped,
            image: None,
            labels: Vec::new(),
            mounts: Vec::new(),
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
        }
    }

    fn scripted_adapter(recoverer: ScriptedRecoverer, post_probe: Liveness) -> FakeRuntime {
        FakeRuntime::empty(RuntimeKind::Lxc)
            .with_liveness(vec![post_probe])
            .with_recoverer(recoverer)
    }

    #[tokio::test]
    async fn attempt_unwedge_succeeds_when_recovery_and_probe_agree() {
        let adapter = scripted_adapter(ScriptedRecoverer::succeeding(), Liveness::Live);
        let outcome = attempt_unwedge(&adapter, &sample_container())
            .await
            .unwrap();
        assert!(outcome.recovered);
        assert_eq!(outcome.post_probe, Liveness::Live);
        assert!(outcome.error.is_none());
        assert_eq!(adapter.recover_calls(), 1);
    }

    #[tokio::test]
    async fn attempt_unwedge_returns_not_recovered_when_probe_still_wedged() {
        let adapter = scripted_adapter(ScriptedRecoverer::succeeding(), Liveness::Wedged);
        let outcome = attempt_unwedge(&adapter, &sample_container())
            .await
            .unwrap();
        assert!(!outcome.recovered);
        assert_eq!(outcome.post_probe, Liveness::Wedged);
        assert!(outcome.error.is_none());
    }

    #[tokio::test]
    async fn attempt_unwedge_reports_adapter_error() {
        let adapter = scripted_adapter(
            ScriptedRecoverer::refusing("forceStop timed out"),
            Liveness::Wedged,
        );
        let outcome = attempt_unwedge(&adapter, &sample_container())
            .await
            .unwrap();
        assert!(!outcome.recovered);
        assert!(outcome.error.as_deref().unwrap().contains("forceStop"));
    }

    #[tokio::test]
    async fn attempt_unwedge_errors_when_adapter_has_no_recoverer() {
        let adapter = FakeRuntime::empty(RuntimeKind::Lxc).with_liveness(vec![Liveness::Wedged]);
        let err = attempt_unwedge(&adapter, &sample_container())
            .await
            .unwrap_err();
        match err {
            AdapterError::Refused(msg) => assert!(msg.contains("does not support unwedge")),
            other @ (AdapterError::NotFound(_)
            | AdapterError::Unavailable(_)
            | AdapterError::Malformed(_)
            | AdapterError::Transport(_)) => panic!("expected Refused, got {other:?}"),
        }
    }

    #[test]
    fn wedge_record_backoff_respects_min_gap() {
        let now = utils::time::now();
        let mut rec = WedgeRecord::new("h", RuntimeKind::Lxc, "1", now);
        assert!(rec.backoff_satisfied(now));
        rec.last_attempt_at = Some(now);
        assert!(!rec.backoff_satisfied(now.plus(std::time::Duration::from_secs(5))));
        assert!(
            rec.backoff_satisfied(now.plus(std::time::Duration::from_secs(
                u64::try_from(MIN_BACKOFF_BETWEEN_ATTEMPTS_SECS).unwrap()
            )))
        );
    }

    #[test]
    fn wedge_record_duration_is_now_minus_first_wedged() {
        let now = utils::time::now();
        let mut rec = WedgeRecord::new("h", RuntimeKind::Lxc, "1", now);
        let later = now.plus(std::time::Duration::from_secs(42));
        assert!((rec.wedged_duration_secs(later) - 42.0).abs() < 0.001);
        rec.first_wedged_at = None;
        assert_eq!(rec.wedged_duration_secs(later).to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn memory_store_round_trips_a_record() {
        let store = MemoryStore::new();
        let rec = WedgeRecord::new("h", RuntimeKind::Lxc, "113", utils::time::now());
        store.save(&rec).unwrap();
        let loaded = store.load("h", RuntimeKind::Lxc, "113").unwrap().unwrap();
        assert_eq!(loaded, rec);
        store.delete("h", RuntimeKind::Lxc, "113").unwrap();
        assert!(store.load("h", RuntimeKind::Lxc, "113").unwrap().is_none());
    }

    fn manual_container() -> Container {
        let mut c = sample_container();
        c.labels
            .push(("orca.unwedge".to_owned(), "manual".to_owned()));
        c
    }

    fn assert_record(action: &NextAction) -> &WedgeRecord {
        match action {
            NextAction::Save(r) | NextAction::AttemptRecovery(r) => r,
            other @ (NextAction::Delete | NextAction::Noop) => {
                panic!("expected Save/AttemptRecovery, got {other:?}")
            }
        }
    }

    #[test]
    fn first_wedged_creates_record_and_detected_event_no_attempt() {
        let now = utils::time::now();
        let c = sample_container();
        let r = process_liveness_observation(None, Liveness::Wedged, &c, true, now);
        assert!(matches!(r.next_action, NextAction::Save(_)));
        assert_eq!(r.events.len(), 1);
        assert!(matches!(r.events[0], WedgeEvent::Detected { .. }));
        let rec = assert_record(&r.next_action);
        assert_eq!(rec.consecutive_wedged_ticks, 1);
        assert!(rec.notified_detected);
    }

    #[test]
    fn second_wedged_tick_emits_recovery_attempted() {
        let now = utils::time::now();
        let c = sample_container();
        let r1 = process_liveness_observation(None, Liveness::Wedged, &c, true, now);
        let rec1 = assert_record(&r1.next_action).clone();
        let r2 = process_liveness_observation(
            Some(rec1),
            Liveness::Wedged,
            &c,
            true,
            now.plus(std::time::Duration::from_secs(1)),
        );
        assert!(matches!(r2.next_action, NextAction::AttemptRecovery(_)));
        assert_eq!(r2.events.len(), 1);
        let actual = &r2.events[0];
        let WedgeEvent::RecoveryAttempted { attempt_number, .. } = actual else {
            panic!("expected RecoveryAttempted, got {actual:?}")
        };
        assert_eq!(*attempt_number, 1);
    }

    #[test]
    fn recovery_outcome_success_emits_succeeded_and_deletes() {
        let now = utils::time::now();
        let rec = WedgeRecord::new("h", RuntimeKind::Lxc, "113", now);
        let outcome = UnwedgeOutcome {
            recovered: true,
            attempt_duration_secs: 1.2,
            post_probe: Liveness::Live,
            error: None,
        };
        let r = process_recovery_outcome(
            rec,
            &outcome,
            &sample_container(),
            now.plus(std::time::Duration::from_secs(5)),
        );
        assert_eq!(r.next_action, NextAction::Delete);
        assert_eq!(r.events.len(), 1);
        assert!(matches!(
            r.events[0],
            WedgeEvent::RecoverySucceeded {
                attempts_taken: 1,
                ..
            }
        ));
    }

    #[test]
    fn recovery_outcome_failure_three_times_escalates() {
        let now = utils::time::now();
        let c = sample_container();
        let mut rec = WedgeRecord::new(&c.host, c.runtime, &c.id, now);
        rec.consecutive_wedged_ticks = WEDGE_ARM_THRESHOLD;
        rec.notified_detected = true;

        let outcome = UnwedgeOutcome {
            recovered: false,
            attempt_duration_secs: 0.5,
            post_probe: Liveness::Wedged,
            error: Some("forceStop timed out".to_owned()),
        };

        let mut current = rec;
        let mut last_events: Vec<WedgeEvent> = Vec::new();
        for i in 1..=MAX_RECOVERY_ATTEMPTS {
            let r = process_recovery_outcome(
                current,
                &outcome,
                &c,
                now.plus(std::time::Duration::from_secs(u64::from(i) * 60)),
            );
            last_events = r.events.clone();
            match r.next_action {
                NextAction::Save(rec) => current = rec,
                other
                @ (NextAction::Delete | NextAction::AttemptRecovery(_) | NextAction::Noop) => {
                    panic!("expected Save during attempts, got {other:?}")
                }
            }
        }
        assert!(current.escalated);
        assert_eq!(current.recovery_attempts, MAX_RECOVERY_ATTEMPTS);
        assert!(
            last_events
                .iter()
                .any(|e| matches!(e, WedgeEvent::RecoveryFailed { .. }))
        );
        assert!(
            last_events
                .iter()
                .any(|e| matches!(e, WedgeEvent::Unrecoverable { .. }))
        );

        let later = process_liveness_observation(
            Some(current),
            Liveness::Wedged,
            &c,
            true,
            now.plus(std::time::Duration::from_mins(10)),
        );
        assert!(matches!(later.next_action, NextAction::Save(_)));
        assert!(
            !later
                .events
                .iter()
                .any(|e| matches!(e, WedgeEvent::Unrecoverable { .. }))
        );
    }

    #[test]
    fn manual_label_skips_attempts_and_escalates_at_arm() {
        let now = utils::time::now();
        let c = manual_container();
        let r1 = process_liveness_observation(None, Liveness::Wedged, &c, true, now);
        let rec1 = assert_record(&r1.next_action).clone();
        let r2 = process_liveness_observation(
            Some(rec1),
            Liveness::Wedged,
            &c,
            true,
            now.plus(std::time::Duration::from_secs(1)),
        );
        match r2.next_action {
            NextAction::Save(rec) => assert!(rec.escalated),
            other @ (NextAction::Delete | NextAction::AttemptRecovery(_) | NextAction::Noop) => {
                panic!("expected Save with escalated=true, got {other:?}")
            }
        }
        assert!(
            r2.events
                .iter()
                .any(|e| matches!(e, WedgeEvent::Unrecoverable { .. }))
        );
        assert!(
            !r2.events
                .iter()
                .any(|e| matches!(e, WedgeEvent::RecoveryAttempted { .. }))
        );
    }

    #[test]
    fn live_after_zero_attempts_deletes_silently() {
        let now = utils::time::now();
        let c = sample_container();
        let rec = WedgeRecord::new(&c.host, c.runtime, &c.id, now);
        let r = process_liveness_observation(
            Some(rec),
            Liveness::Live,
            &c,
            true,
            now.plus(std::time::Duration::from_secs(2)),
        );
        assert_eq!(r.next_action, NextAction::Delete);
        assert!(r.events.is_empty());
    }

    #[test]
    fn live_after_attempts_emits_recovered() {
        let now = utils::time::now();
        let c = sample_container();
        let mut rec = WedgeRecord::new(&c.host, c.runtime, &c.id, now);
        rec.recovery_attempts = 1;
        let r = process_liveness_observation(
            Some(rec),
            Liveness::Live,
            &c,
            true,
            now.plus(std::time::Duration::from_secs(30)),
        );
        assert_eq!(r.next_action, NextAction::Delete);
        assert_eq!(r.events.len(), 1);
        let actual = &r.events[0];
        let WedgeEvent::Recovered {
            attempts,
            total_wedged_duration_secs,
            ..
        } = actual
        else {
            panic!("expected Recovered, got {actual:?}")
        };
        assert_eq!(*attempts, 1);
        assert!((*total_wedged_duration_secs - 30.0).abs() < 0.1);
    }

    #[test]
    fn backoff_skips_second_attempt_within_window() {
        let now = utils::time::now();
        let c = sample_container();
        let mut rec = WedgeRecord::new(&c.host, c.runtime, &c.id, now);
        rec.consecutive_wedged_ticks = WEDGE_ARM_THRESHOLD;
        rec.recovery_attempts = 1;
        rec.last_attempt_at = Some(now);
        rec.notified_detected = true;
        let r = process_liveness_observation(
            Some(rec),
            Liveness::Wedged,
            &c,
            true,
            now.plus(std::time::Duration::from_secs(5)),
        );
        assert!(matches!(r.next_action, NextAction::Save(_)));
        assert!(
            !r.events
                .iter()
                .any(|e| matches!(e, WedgeEvent::RecoveryAttempted { .. }))
        );
    }

    #[test]
    fn detected_only_emits_once_across_repeated_wedged_ticks() {
        let now = utils::time::now();
        let c = sample_container();
        let r1 = process_liveness_observation(None, Liveness::Wedged, &c, false, now);
        assert!(
            r1.events
                .iter()
                .any(|e| matches!(e, WedgeEvent::Detected { .. }))
        );
        let rec = assert_record(&r1.next_action).clone();
        let r2 = process_liveness_observation(
            Some(rec),
            Liveness::Wedged,
            &c,
            false,
            now.plus(std::time::Duration::from_secs(1)),
        );
        assert!(
            !r2.events
                .iter()
                .any(|e| matches!(e, WedgeEvent::Detected { .. }))
        );
    }

    #[test]
    fn unknown_or_not_applicable_leaves_record_intact() {
        let now = utils::time::now();
        let c = sample_container();
        let rec = WedgeRecord::new(&c.host, c.runtime, &c.id, now);
        let r = process_liveness_observation(
            Some(rec.clone()),
            Liveness::Unknown,
            &c,
            true,
            now.plus(std::time::Duration::from_secs(1)),
        );
        match r.next_action {
            NextAction::Save(saved) => assert_eq!(saved, rec),
            other @ (NextAction::Delete | NextAction::AttemptRecovery(_) | NextAction::Noop) => {
                panic!("expected Save(unchanged), got {other:?}")
            }
        }
        assert!(r.events.is_empty());
    }

    #[test]
    fn file_store_persists_across_instances() {
        let dir = tempfile::tempdir().unwrap();
        let anchor = Timestamp::parse_rfc3339("2026-06-12T18:30:00Z").unwrap();
        let rec = WedgeRecord::new("h", RuntimeKind::Lxc, "113", anchor);
        {
            let s = FileStore::new(dir.path());
            s.save(&rec).unwrap();
        }
        let s2 = FileStore::new(dir.path());
        let loaded = s2.load("h", RuntimeKind::Lxc, "113").unwrap().unwrap();
        assert_eq!(loaded, rec);
    }

    fn live_set(
        keys: &[(&str, RuntimeKind, &str)],
    ) -> std::collections::HashSet<(String, RuntimeKind, String)> {
        keys.iter()
            .map(|(h, rt, id)| (h.to_string(), *rt, id.to_string()))
            .collect()
    }

    #[test]
    fn retain_active_evicts_absent_non_escalated_record() {
        let store = MemoryStore::new();
        let now = utils::time::now();
        store
            .save(&WedgeRecord::new("h", RuntimeKind::Lxc, "gone", now))
            .unwrap();
        store
            .save(&WedgeRecord::new("h", RuntimeKind::Lxc, "alive", now))
            .unwrap();

        store
            .retain_active(&live_set(&[("h", RuntimeKind::Lxc, "alive")]))
            .unwrap();

        assert!(
            store
                .load("h", RuntimeKind::Lxc, "alive")
                .unwrap()
                .is_some()
        );
        assert!(store.load("h", RuntimeKind::Lxc, "gone").unwrap().is_none());
    }

    #[test]
    fn retain_active_preserves_escalated_record_even_when_absent() {
        let store = MemoryStore::new();
        let now = utils::time::now();
        let mut rec = WedgeRecord::new("h", RuntimeKind::Lxc, "unrecoverable", now);
        rec.escalated = true;
        store.save(&rec).unwrap();

        store.retain_active(&live_set(&[])).unwrap();

        let all = store.list().unwrap();
        assert_eq!(all.len(), 1, "escalated record must survive eviction");
        assert!(all[0].escalated);
    }

    #[test]
    fn retain_active_persists_eviction_in_file_store() {
        let dir = tempfile::tempdir().unwrap();
        {
            let s = FileStore::new(dir.path());
            s.save(&WedgeRecord::new(
                "h",
                RuntimeKind::Lxc,
                "gone",
                utils::time::now(),
            ))
            .unwrap();
            s.retain_active(&live_set(&[])).unwrap();
        }
        let s2 = FileStore::new(dir.path());
        assert!(s2.list().unwrap().is_empty());
    }
}

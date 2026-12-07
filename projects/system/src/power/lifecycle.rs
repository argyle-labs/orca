//! Each member's power lifecycle: what it is doing now, recorded before the OS
//! acts and pushed to the mesh, so peers can say a member is off after a clean
//! shutdown, or asleep since a time, rather than that it timed out.

#[cfg(not(test))]
use std::sync::Mutex;

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::provider::{PowerEvent, ShutdownView};

const PEER_PREFIX: &str = "mesh.power.lifecycle.";
const MAX_HOLDERS: usize = 16;
const MAX_HOLDER_TEXT: usize = 256;

/// Something holding a shutdown or sleep off: an app or a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Holder {
    pub who: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Lifecycle {
    Running,
    /// A shutdown is scheduled for `at` (Unix seconds).
    ShutdownScheduled {
        at: i64,
    },
    /// A shutdown or sleep is held off by these inhibitors.
    Blocked {
        inhibitors: Vec<Holder>,
    },
    ShuttingDown,
    Sleeping,
    /// Sent a wake; not yet answering.
    Waking,
    /// Gone. `clean` when it said it was shutting down first.
    Off {
        clean: bool,
    },
    Unreachable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleReport {
    #[serde(flatten)]
    pub state: Lifecycle,
    /// Unix seconds the system entered this state.
    pub since: i64,
}

fn at(unix: i64) -> String {
    utils::time::Timestamp::from_unix_seconds(unix)
        .map(|t| t.to_rfc3339())
        .unwrap_or_else(|| unix.to_string())
}

impl LifecycleReport {
    pub fn describe(&self) -> String {
        match &self.state {
            Lifecycle::Running => format!("running since {}", at(self.since)),
            Lifecycle::ShutdownScheduled { at: when } => {
                format!("shutdown scheduled for {}", at(*when))
            }
            Lifecycle::Blocked { inhibitors } => {
                let who: Vec<String> = inhibitors
                    .iter()
                    .map(|h| format!("{} ({})", h.who, h.why))
                    .collect();
                format!("shutdown blocked by {}", who.join(", "))
            }
            Lifecycle::ShuttingDown => format!("shutting down since {}", at(self.since)),
            Lifecycle::Sleeping => format!("sleeping since {}", at(self.since)),
            Lifecycle::Waking => format!("waking since {}", at(self.since)),
            Lifecycle::Off { clean: true } => format!("off (clean shutdown at {})", at(self.since)),
            Lifecycle::Off { clean: false } => format!("off since {}", at(self.since)),
            Lifecycle::Unreachable => format!("unreachable since {}", at(self.since)),
        }
    }
}

/// What the OS reports, as a state. Scheduled-but-held-off reads as blocked so
/// the holders are named.
pub fn from_view(view: &ShutdownView) -> Lifecycle {
    if view.preparing_for_shutdown {
        return Lifecycle::ShuttingDown;
    }
    if view.preparing_for_sleep {
        return Lifecycle::Sleeping;
    }
    match view.scheduled_at {
        Some(_) if !view.blockers.is_empty() => Lifecycle::Blocked {
            inhibitors: view
                .blockers
                .iter()
                .map(|(who, why)| Holder {
                    who: who.clone(),
                    why: why.clone(),
                })
                .collect(),
        },
        Some(at) => Lifecycle::ShutdownScheduled { at },
        None => Lifecycle::Running,
    }
}

pub fn after_event(event: PowerEvent) -> Lifecycle {
    match event {
        PowerEvent::Sleep(true) => Lifecycle::Sleeping,
        PowerEvent::Shutdown(true) => Lifecycle::ShuttingDown,
        PowerEvent::Sleep(false) | PowerEvent::Shutdown(false) => Lifecycle::Running,
    }
}

/// A member that cannot be reached, described by the last state it sent.
pub fn when_unreachable(last: Option<LifecycleReport>, now: i64) -> LifecycleReport {
    match last {
        Some(r) => match r.state {
            Lifecycle::ShuttingDown | Lifecycle::Off { .. } => LifecycleReport {
                state: Lifecycle::Off { clean: true },
                since: r.since,
            },
            Lifecycle::Sleeping | Lifecycle::Waking | Lifecycle::Unreachable => r,
            _ => LifecycleReport {
                state: Lifecycle::Unreachable,
                since: now,
            },
        },
        None => LifecycleReport {
            state: Lifecycle::Unreachable,
            since: now,
        },
    }
}

/// A peer controls its report, so its holder list is capped like any other
/// announced field.
pub fn sanitize(mut report: LifecycleReport) -> LifecycleReport {
    if let Lifecycle::Blocked { inhibitors } = &mut report.state {
        inhibitors.truncate(MAX_HOLDERS);
        for h in inhibitors.iter_mut() {
            h.who = h.who.chars().take(MAX_HOLDER_TEXT).collect();
            h.why = h.why.chars().take(MAX_HOLDER_TEXT).collect();
        }
    }
    report
}

#[cfg(not(test))]
static CURRENT: Mutex<Option<LifecycleReport>> = Mutex::new(None);

#[cfg(not(test))]
fn with_current<T>(f: impl FnOnce(&mut Option<LifecycleReport>) -> T) -> T {
    f(&mut CURRENT.lock().unwrap_or_else(|e| e.into_inner()))
}

// Per test thread, so one test's state never shows in another's.
#[cfg(test)]
thread_local! {
    static CURRENT: std::cell::RefCell<Option<LifecycleReport>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn with_current<T>(f: impl FnOnce(&mut Option<LifecycleReport>) -> T) -> T {
    CURRENT.with_borrow_mut(f)
}

pub fn current(now: i64) -> LifecycleReport {
    with_current(|c| c.clone()).unwrap_or(LifecycleReport {
        state: Lifecycle::Running,
        since: now,
    })
}

/// Moves this member to `state`; `Some` with the new report only when it
/// changed, keeping `since` while the state holds.
pub fn set(state: Lifecycle, now: i64) -> Option<LifecycleReport> {
    let report = with_current(|cur| {
        if cur.as_ref().is_some_and(|c| c.state == state) {
            return None;
        }
        let report = LifecycleReport { state, since: now };
        *cur = Some(report.clone());
        Some(report)
    })?;
    publish(
        crate::host_identity::try_machine_id().unwrap_or_default(),
        &report,
    );
    Some(report)
}

fn publish(peer_id: &str, report: &LifecycleReport) {
    let Ok(payload) = serde_json::to_string(report) else {
        return;
    };
    crate::mesh::subscribe::publish_power(crate::mesh::subscribe::PowerEvent {
        peer_id: peer_id.to_string(),
        payload,
    });
}

pub fn record_peer(peer_id: &str, report: LifecycleReport) -> Result<()> {
    let report = sanitize(report);
    let json = serde_json::to_string(&report)?;
    db::pool::with_pooled_or_open(|conn| {
        db::settings::set(conn, &format!("{PEER_PREFIX}{peer_id}"), &json)
    })?;
    publish(peer_id, &report);
    Ok(())
}

pub fn last_known(peer_id: &str) -> Result<Option<LifecycleReport>> {
    let raw = db::pool::with_pooled_or_open(|conn| {
        db::settings::get(conn, &format!("{PEER_PREFIX}{peer_id}"))
    })?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
}

/// How an unreachable peer is shown: from its last report, never a timeout.
pub fn unreachable_peer(peer_id: &str, now: i64) -> LifecycleReport {
    when_unreachable(last_known(peer_id).ok().flatten(), now)
}

/// A peer's state for a listing: what it last reported while it answers, and
/// what that report means once it does not.
pub fn of_peer(peer_id: &str, reachable: bool, now: i64) -> Option<LifecycleReport> {
    if reachable {
        last_known(peer_id).ok().flatten()
    } else {
        Some(unreachable_peer(peer_id, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(state: Lifecycle, since: i64) -> LifecycleReport {
        LifecycleReport { state, since }
    }

    #[test]
    fn a_scheduled_shutdown_held_off_names_what_holds_it() {
        let view = ShutdownView {
            scheduled_at: Some(1_700_000_000),
            blockers: vec![("firefox".into(), "downloading".into())],
            ..ShutdownView::default()
        };
        assert_eq!(
            from_view(&view),
            Lifecycle::Blocked {
                inhibitors: vec![Holder {
                    who: "firefox".into(),
                    why: "downloading".into()
                }]
            }
        );
    }

    #[test]
    fn the_view_reads_as_the_state_the_os_is_in() {
        assert_eq!(from_view(&ShutdownView::default()), Lifecycle::Running);
        let scheduled = ShutdownView {
            scheduled_at: Some(42),
            ..ShutdownView::default()
        };
        assert_eq!(
            from_view(&scheduled),
            Lifecycle::ShutdownScheduled { at: 42 }
        );
        let going = ShutdownView {
            preparing_for_shutdown: true,
            scheduled_at: Some(42),
            ..ShutdownView::default()
        };
        assert_eq!(from_view(&going), Lifecycle::ShuttingDown);
        let sleeping = ShutdownView {
            preparing_for_sleep: true,
            ..ShutdownView::default()
        };
        assert_eq!(from_view(&sleeping), Lifecycle::Sleeping);
    }

    #[test]
    fn events_map_to_states() {
        assert_eq!(after_event(PowerEvent::Sleep(true)), Lifecycle::Sleeping);
        assert_eq!(
            after_event(PowerEvent::Shutdown(true)),
            Lifecycle::ShuttingDown
        );
        assert_eq!(after_event(PowerEvent::Sleep(false)), Lifecycle::Running);
        assert_eq!(after_event(PowerEvent::Shutdown(false)), Lifecycle::Running);
    }

    #[test]
    fn a_peer_gone_after_saying_it_was_shutting_down_is_off_cleanly_at_that_time() {
        let seen = when_unreachable(Some(report(Lifecycle::ShuttingDown, 100)), 500);
        assert_eq!(seen, report(Lifecycle::Off { clean: true }, 100));
        assert!(seen.describe().starts_with("off (clean shutdown at "));
    }

    #[test]
    fn a_sleeping_peer_stays_sleeping_since_it_said_so() {
        let seen = when_unreachable(Some(report(Lifecycle::Sleeping, 100)), 500);
        assert_eq!(seen, report(Lifecycle::Sleeping, 100));
        assert!(seen.describe().starts_with("sleeping since "));
    }

    #[test]
    fn a_peer_that_vanished_while_running_is_unreachable_from_now() {
        assert_eq!(
            when_unreachable(Some(report(Lifecycle::Running, 100)), 500),
            report(Lifecycle::Unreachable, 500)
        );
        assert_eq!(
            when_unreachable(None, 500),
            report(Lifecycle::Unreachable, 500)
        );
    }

    #[test]
    fn the_wire_names_states_in_snake_case_with_typed_fields() {
        let json = serde_json::to_value(report(Lifecycle::ShutdownScheduled { at: 7 }, 1)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"state": "shutdown_scheduled", "at": 7, "since": 1})
        );
        let back: LifecycleReport = serde_json::from_value(json).unwrap();
        assert_eq!(back.state, Lifecycle::ShutdownScheduled { at: 7 });
    }

    #[test]
    fn an_announced_holder_list_is_capped() {
        let many = (0..40)
            .map(|i| Holder {
                who: "x".repeat(1000),
                why: i.to_string(),
            })
            .collect();
        let r = sanitize(report(Lifecycle::Blocked { inhibitors: many }, 1));
        let Lifecycle::Blocked { inhibitors } = r.state else {
            panic!("still blocked");
        };
        assert_eq!(inhibitors.len(), MAX_HOLDERS);
        assert_eq!(inhibitors[0].who.len(), MAX_HOLDER_TEXT);
    }

    #[test]
    fn a_received_state_survives_for_display_after_the_peer_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("l.db"), || {
            let peer = uuid::Uuid::now_v7().to_string();
            record_peer(&peer, report(Lifecycle::ShuttingDown, 100)).unwrap();
            assert_eq!(
                unreachable_peer(&peer, 900),
                report(Lifecycle::Off { clean: true }, 100)
            );
        });
    }
}

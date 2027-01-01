use db::sync_guard::{Stream, SyncSignal, SyncWatcher};
use std::time::Duration;

use crate::action_items::{self, Raise};

pub const FINDING_CODE: &str = "mesh.sync.deterministic";

fn finding_steps(
    stream: Stream,
    peer: &str,
    error: &str,
    retry_cap: Duration,
) -> contract::ManualSteps {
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
    .command("orca workloads list")
    .verify(format!(
        "orca retries {} with {peer} at most every {} minutes and clears this once it succeeds",
        stream.label(),
        retry_cap.as_secs() / 60
    ))
}

fn finding_key(stream: Stream, peer: &str) -> String {
    format!("{FINDING_CODE}:{}:{peer}", stream.label())
}

fn raise_finding(stream: Stream, peer: &str, error: &str, retry_cap: Duration) {
    let dedup_key = finding_key(stream, peer);
    let steps = finding_steps(stream, peer, error, retry_cap);
    let detail = format!("{} with {peer} keeps failing: {error}", stream.label());
    let raised = action_items::raise(Raise {
        dedup_key: &dedup_key,
        tool: "workloads.list",
        code: Some(FINDING_CODE),
        detail: &detail,
        steps: &steps,
        caller: None,
    });
    if let Err(e) = raised {
        tracing::warn!(peer, error = %format!("{e:#}"), "could not raise the sync finding");
    }
}

fn resolve_finding(stream: Stream, peer: &str) -> anyhow::Result<()> {
    let dedup_key = finding_key(stream, peer);
    if let Some(item) = action_items::find(&dedup_key, contract::ActionState::Pending)? {
        action_items::transition(
            &item.id,
            contract::ActionState::Pending,
            contract::ActionState::Completed,
            Some("sync with the peer succeeded"),
        )?;
    }
    Ok(())
}

fn on_sync(signal: SyncSignal<'_>) {
    match signal {
        SyncSignal::Escalated {
            stream,
            peer,
            error,
            retry_cap,
        } => raise_finding(stream, peer, error, retry_cap),
        SyncSignal::Recovered { stream, peer } => {
            if let Err(e) = resolve_finding(stream, peer) {
                tracing::warn!(peer, error = %format!("{e:#}"), "could not resolve the sync finding");
            }
        }
    }
}

inventory::submit! { SyncWatcher(on_sync) }

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "0190f5a2-0000-7000-8000-000000000001";

    #[test]
    fn a_recovered_sync_completes_a_finding_raised_before_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            on_sync(SyncSignal::Escalated {
                stream: Stream::Roster,
                peer: PEER,
                error: "timed out",
                retry_cap: Duration::from_mins(30),
            });
            let key = finding_key(Stream::Roster, PEER);
            let item = action_items::find(&key, contract::ActionState::Pending)
                .unwrap()
                .unwrap();
            db::sync_guard::succeeded(Stream::Roster, PEER);
            let after = action_items::get(&item.id).unwrap().unwrap();
            assert_eq!(after.state, contract::ActionState::Completed);
        });
    }
}

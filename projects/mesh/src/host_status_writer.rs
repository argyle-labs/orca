use anyhow::{Context, Result};
use std::sync::OnceLock;
use std::time::Duration;

// Cadence is adaptive — see `subscribe_demand::choose_cadence`. When any UI
// session is actively subscribed the writer runs at FAST_CADENCE (~2s) so
// version / mode / channel changes surface promptly; with nobody watching it
// drops to SLOW_CADENCE (~30s).

const PERSIST_HISTORY_POINTS: usize = 60;

pub fn spawn_local_writer() {
    static SPAWNED: OnceLock<()> = OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    tokio::spawn(async move {
        let shutdown = utils::shutdown::token();
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
            () = shutdown.cancelled() => return,
        }
        loop {
            if let Err(e) = persist_local_snapshot().await {
                tracing::warn!("host_status local writer: {e:#}");
            }
            let next = crate::subscribe_demand::choose_cadence(
                crate::subscribe_demand::is_live(),
                crate::subscribe_demand::FAST_CADENCE,
                crate::subscribe_demand::SLOW_CADENCE,
            );
            tokio::select! {
                () = tokio::time::sleep(next) => {}
                () = shutdown.cancelled() => return,
            }
        }
    });
}

/// Own-peer id used as the row key. `peer.<machine_id_short>` matches the
/// canonical mesh-mesh identity used everywhere else.
fn own_peer_id() -> String {
    system::host_identity::machine_id().to_owned()
}

async fn persist_local_snapshot() -> Result<()> {
    // Prefer the in-memory cache so cpu_usage_percent is a real delta (not the
    // first-call zero that collect_blocking() always returns). Fall back to a
    // fresh collect only when the background refresher hasn't run yet.
    let snap = if let Some(cached) = system::system_info::current() {
        (*cached).clone()
    } else {
        tokio::task::spawn_blocking(system::system_info::collect_blocking).await?
    };
    // Full payload for live subscribers (UI history graph keeps all 720 points).
    // Only build it when someone is actually subscribed — serialising the whole
    // SystemInfoReport (guest claims + up to 720 history points) every tick with
    // no listener was pure allocation churn, worst on guest-heavy Proxmox hosts.
    // Late subscribers backfill from the DB, so skipping it while idle is safe.
    let payload = if crate::subscribe::host_status_subscriber_count() > 0 {
        Some(serde_json::to_string(&snap).context("serialise SystemInfoReport")?)
    } else {
        None
    };
    // Slim payload for durable storage: cap the embedded history ring to the
    // most-recent `PERSIST_HISTORY_POINTS` so stored rows stay small. Reuse the
    // already-owned `snap` (it's a clone) by truncating in place — `payload`
    // above already captured the full ring for the live path.
    let db_payload = {
        let mut slim = snap;
        let len = slim.history.len();
        if len > PERSIST_HISTORY_POINTS {
            slim.history.drain(0..len - PERSIST_HISTORY_POINTS);
        }
        let snapshot_at = slim
            .snapshot_at_unix
            .unwrap_or_else(|| utils::time::now().unix_seconds());
        (
            serde_json::to_string(&slim).context("serialise slim SystemInfoReport")?,
            snapshot_at,
        )
    };
    let (payload_for_insert, snapshot_at) = db_payload;
    let now = utils::time::now().unix_seconds();
    let peer_id = own_peer_id();

    tokio::task::spawn_blocking(move || -> Result<()> {
        // Retention window is config (orca.db); the snapshot timeseries is data
        // (metrics.db). Resolve the former, write the latter.
        let age_secs =
            db::pool::with_pooled_or_open(|conn| Ok(hosts::host_status::retention_seconds(conn)))?;
        db::metrics::with_conn(|m| {
            hosts::host_status::insert_status(m, snapshot_at, &payload_for_insert, now, age_secs)?;
            Ok(())
        })
    })
    .await??;
    // Invalidate the host_status cache so the next system.list read sees the
    // fresh row instead of a stale entry from the previous tick.
    db::cache::invalidate_host_status(&peer_id);

    // Fan out to in-process subscribers (UI sessions, mesh forwarder).
    // Best-effort: failures here don't roll back the DB write. Only fires when
    // the payload was built (i.e. a subscriber was live at serialise time).
    if let Some(payload) = payload {
        crate::subscribe::publish_host_status(crate::subscribe::HostStatusEvent {
            peer_id,
            snapshot_at_unix: snapshot_at,
            payload,
        });
    }
    Ok(())
}

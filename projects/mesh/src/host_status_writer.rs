use anyhow::{Context, Result};
use std::sync::OnceLock;
use std::time::Duration;
use utils::shutdown::{ShutdownWake, sleep_or_shutdown};

const PERSIST_HISTORY_POINTS: usize = 60;

pub fn spawn_local_writer() {
    static SPAWNED: OnceLock<()> = OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    tokio::spawn(async move {
        if sleep_or_shutdown(Duration::from_secs(2)).await == ShutdownWake::Shutdown {
            return;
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
            if sleep_or_shutdown(next).await == ShutdownWake::Shutdown {
                return;
            }
        }
    });
}

fn own_peer_id() -> String {
    system::host_identity::machine_id().to_owned()
}

async fn persist_local_snapshot() -> Result<()> {
    let snap = if let Some(cached) = system::system_info::current() {
        (*cached).clone()
    } else {
        tokio::task::spawn_blocking(system::system_info::collect_blocking).await?
    };
    let payload = if crate::subscribe::host_status_subscriber_count() > 0 {
        Some(serde_json::to_string(&snap).context("serialise SystemInfoReport")?)
    } else {
        None
    };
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
        let row = hosts::host_status::HostStatusRow {
            snapshot_at_unix: snapshot_at,
            payload_json: payload_for_insert,
            received_at_unix: now,
        };
        hosts::host_status::insert_status(&row, hosts::host_status::retention_seconds())?;
        Ok(())
    })
    .await??;
    db::cache::invalidate_host_status(&peer_id);

    if let Some(payload) = payload {
        crate::subscribe::publish_host_status(crate::subscribe::HostStatusEvent {
            peer_id,
            snapshot_at_unix: snapshot_at,
            payload,
        });
    }
    Ok(())
}

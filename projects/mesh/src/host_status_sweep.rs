use std::sync::OnceLock;
use std::time::Duration;

const SWEEP_INTERVAL: Duration = Duration::from_mins(5);

const SWEEP_INITIAL_DELAY: Duration = Duration::from_secs(30);

pub fn spawn() {
    static SPAWNED: OnceLock<()> = OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    drop(system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "mesh.host_status.sweep",
            initial_delay: SWEEP_INITIAL_DELAY,
            interval: SWEEP_INTERVAL,
            record: system::periodic::Record::Every,
        },
        system::periodic::boxed(sweep_once),
    ));
}

async fn sweep_once() -> anyhow::Result<()> {
    let report =
        tokio::task::spawn_blocking(|| -> anyhow::Result<hosts::host_status::SweepReport> {
            let policy =
                db::pool::with_pooled_or_open(|conn| Ok(hosts::host_status::retention_for(conn)))?;
            let now = utils::time::now().unix_seconds();
            db::metrics::with_conn(|m| hosts::host_status::sweep(m, policy, now))
        })
        .await??;

    if report.total() > 0 {
        tracing::info!(
            deleted_by_age = report.deleted_by_age,
            deleted_by_size = report.deleted_by_size,
            deleted_by_count = report.deleted_by_count,
            "host_status sweep: deleted {} rows",
            report.total()
        );
    }
    Ok(())
}

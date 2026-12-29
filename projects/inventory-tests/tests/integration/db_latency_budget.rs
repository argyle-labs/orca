use crate::support::caller_ctx as ctx;
use nix::time::{ClockId, clock_gettime};
use std::time::Duration;

const BUDGET: Duration = Duration::from_millis(30);
const SAMPLES: usize = 40;
const SEEDED_ROWS: usize = 50;

async fn seed_populated_db() -> anyhow::Result<()> {
    let owner = ctx("super-admin", true);
    for i in 0..SEEDED_ROWS {
        dispatch::dispatch(
            "secrets.upsert",
            serde_json::json!({ "name": format!("latency-{i}"), "value": "v", "dryRun": false }),
            &owner,
        )
        .await?;
    }
    let conn = db::open_default()?;
    for i in 0..SEEDED_ROWS {
        db::mesh::upsert_peer(
            &conn,
            db::mesh::PeerEndpoint {
                peer_id: &utils::id::new(),
                hostname: &format!("latency-peer-{i}"),
                addr: "",
                port: 12002,
            },
            None,
            "",
        )?;
    }
    Ok(())
}

fn thread_cpu_time() -> Duration {
    clock_gettime(ClockId::CLOCK_THREAD_CPUTIME_ID)
        .map(Duration::from)
        .unwrap_or_default()
}

#[tokio::test]
async fn hot_read_handlers_answer_within_the_latency_budget() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    system::host_identity::init(home.path())?;
    db::with_db_path(home.path().join("orca.db"), measure_hot_reads()).await
}

async fn measure_hot_reads() -> anyhow::Result<()> {
    seed_populated_db().await?;
    let owner = ctx("super-admin", true);
    let mut over_budget = Vec::new();
    for (tool, args) in [
        ("system.list", serde_json::json!({})),
        ("plugin.list", serde_json::json!({})),
        ("secrets.detail", serde_json::json!({ "name": "latency-0" })),
        ("service.list", serde_json::json!({})),
    ] {
        dispatch::dispatch(tool, args.clone(), &owner).await?;
        let mut samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let started = thread_cpu_time();
            dispatch::dispatch(tool, args.clone(), &owner).await?;
            samples.push(thread_cpu_time().saturating_sub(started));
        }
        samples.sort_unstable();
        let p95 = samples
            .get(SAMPLES * 95 / 100)
            .copied()
            .unwrap_or(Duration::MAX);
        if p95 >= BUDGET {
            over_budget.push(format!("{tool}: p95 {p95:?}"));
        }
    }
    assert!(
        over_budget.is_empty(),
        "handlers over the {BUDGET:?} p95 budget: {over_budget:?}"
    );
    Ok(())
}

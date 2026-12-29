use crate::support::caller_ctx as ctx;
use anyhow::Context as _;
use contract::ToolCtx;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_millis(30);
const SAMPLES: usize = 40;
const P95_INDEX: usize = SAMPLES * 95 / 100;
const SEEDED_ROWS: u8 = 50;

async fn seed_populated_db(owner: &ToolCtx) -> anyhow::Result<()> {
    for i in 0..SEEDED_ROWS {
        dispatch::dispatch(
            "secrets.upsert",
            serde_json::json!({ "name": format!("latency-{i}"), "value": "v", "dryRun": false }),
            owner,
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
                addr: &format!("198.51.100.{}", i + 1),
                port: 12002,
            },
            None,
            "",
        )?;
    }
    drop(conn);
    Ok(())
}

async fn collect_over_budget(
    owner: &ToolCtx,
    phase: &str,
    over_budget: &mut Vec<String>,
) -> anyhow::Result<()> {
    for (tool, args) in [
        ("system.list", serde_json::json!({})),
        ("plugin.list", serde_json::json!({})),
        ("secrets.detail", serde_json::json!({ "name": "latency-0" })),
        ("service.list", serde_json::json!({})),
    ] {
        dispatch::dispatch(tool, args.clone(), owner).await?;
        let mut samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let started = Instant::now();
            dispatch::dispatch(tool, args.clone(), owner).await?;
            samples.push(started.elapsed());
        }
        samples.sort_unstable();
        let p95 = samples
            .get(P95_INDEX)
            .copied()
            .context("p95 sample missing")?;
        if p95 >= BUDGET {
            over_budget.push(format!("{phase} {tool}: p95 {p95:?}"));
        }
    }
    Ok(())
}

struct HeldWrite {
    release: mpsc::Sender<()>,
    holder: JoinHandle<anyhow::Result<()>>,
}

impl HeldWrite {
    fn start(path: PathBuf) -> anyhow::Result<Self> {
        let (held_tx, held_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            db::with_thread_db_path(&path, || hold_write(&held_tx, &release_rx))
        });
        let held = Self { release, holder };
        if held_rx.recv().is_err() {
            return Err(held
                .join()
                .err()
                .unwrap_or_else(|| anyhow::anyhow!("writer exited before holding its write")));
        }
        Ok(held)
    }

    fn finish(self) -> anyhow::Result<()> {
        self.release.send(())?;
        self.join()
    }

    fn join(self) -> anyhow::Result<()> {
        self.holder
            .join()
            .map_err(|_| anyhow::anyhow!("writer thread panicked"))?
    }
}

fn hold_write(held: &mpsc::Sender<()>, release: &mpsc::Receiver<()>) -> anyhow::Result<()> {
    let mut writer = db::open_default()?;
    let tx = writer.transaction()?;
    db::mesh::upsert_peer(
        &tx,
        db::mesh::PeerEndpoint {
            peer_id: &utils::id::new(),
            hostname: "latency-writer",
            addr: "203.0.113.7",
            port: 12002,
        },
        None,
        "",
    )?;
    held.send(())?;
    release.recv()?;
    drop(tx);
    drop(writer);
    Ok(())
}

#[tokio::test]
async fn hot_read_handlers_answer_within_the_latency_budget() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    system::host_identity::init(home.path())?;
    db::with_db_path(home.path().join("orca.db"), measure_hot_reads()).await
}

async fn measure_hot_reads() -> anyhow::Result<()> {
    let owner = ctx("super-admin", true);
    seed_populated_db(&owner).await?;
    let mut over_budget = Vec::new();
    collect_over_budget(&owner, "uncontended", &mut over_budget).await?;

    let path = db::db_path_override_snapshot().context("test db path")?;
    let held = HeldWrite::start(path)?;
    collect_over_budget(&owner, "under a held write", &mut over_budget).await?;
    held.finish()?;

    assert!(
        over_budget.is_empty(),
        "handlers over the {BUDGET:?} p95 budget: {over_budget:?}"
    );
    Ok(())
}

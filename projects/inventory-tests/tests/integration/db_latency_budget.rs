use crate::support::caller_ctx as ctx;
use anyhow::Context as _;
use contract::ToolCtx;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const BUDGET_30MS: Duration = Duration::from_millis(30);
const CONTENTION_FACTOR: u32 = 3;
const SAMPLES: usize = 200;
const P95_INDEX: usize = SAMPLES * 95 / 100;
const SEEDED_ROWS: u8 = 50;
const WRITE_INTERVAL: Duration = Duration::from_millis(2);

async fn seed_populated_db(owner: &ToolCtx) -> anyhow::Result<String> {
    let mut first = None;
    for i in 0..SEEDED_ROWS {
        let created = dispatch::dispatch(
            "secrets.create",
            serde_json::json!({ "name": format!("latency-{i}"), "value": "v" }),
            owner,
        )
        .await?;
        if let contract::api::Mutation::Applied { value } =
            serde_json::from_value::<contract::api::Mutation<auth::secrets::OrcaSecret>>(created)?
        {
            first.get_or_insert_with(|| value.id.into_string());
        }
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
    first.context("the first seeded secret has no id")
}

async fn p95_per_tool(
    owner: &ToolCtx,
    secret: &str,
) -> anyhow::Result<Vec<(&'static str, Duration)>> {
    let mut p95s = Vec::new();
    for (tool, args) in [
        ("systems.list", serde_json::json!({})),
        ("plugins.list", serde_json::json!({})),
        ("secrets.get", serde_json::json!({ "id": secret })),
        ("workloads.list", serde_json::json!({})),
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
        p95s.push((tool, p95));
    }
    Ok(p95s)
}

struct LoopingWriter {
    stop: mpsc::Sender<()>,
    writer: JoinHandle<anyhow::Result<u64>>,
}

impl LoopingWriter {
    fn start(path: PathBuf) -> Self {
        let (stop, stop_rx) = mpsc::channel();
        let writer =
            std::thread::spawn(move || db::with_thread_db_path(&path, || write_until(&stop_rx)));
        Self { stop, writer }
    }

    fn finish(self) -> anyhow::Result<u64> {
        self.stop.send(())?;
        self.writer
            .join()
            .map_err(|_| anyhow::anyhow!("writer thread panicked"))?
    }
}

fn write_until(stop: &mpsc::Receiver<()>) -> anyhow::Result<u64> {
    let mut commits = 0;
    while stop.recv_timeout(WRITE_INTERVAL) == Err(mpsc::RecvTimeoutError::Timeout) {
        let mut conn = db::open_default()?;
        let tx = conn.transaction()?;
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
        tx.commit()?;
        drop(conn);
        commits += 1;
    }
    Ok(commits)
}

#[tokio::test]
async fn hot_read_handlers_answer_within_the_latency_budget() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    system::host_identity::init(home.path())?;
    db::with_db_path(home.path().join("orca.db"), measure_hot_reads()).await
}

async fn measure_hot_reads() -> anyhow::Result<()> {
    let owner = ctx("super-admin", true);
    let secret = seed_populated_db(&owner).await?;
    mesh::exec::refresh_listed_roster().await?;
    let baseline = p95_per_tool(&owner, &secret).await?;

    let path = db::db_path_override_snapshot().context("test db path")?;
    let background = LoopingWriter::start(path);
    let contended = p95_per_tool(&owner, &secret).await;
    let commits = background.finish()?;
    let contended = contended?;
    assert!(
        commits > 0,
        "the writer never committed during the contended phase"
    );

    let over_budget: Vec<String> = baseline
        .iter()
        .zip(&contended)
        .filter_map(|(&(tool, base), &(_, busy))| {
            let budget = BUDGET_30MS.max(base * CONTENTION_FACTOR);
            (busy > budget).then(|| {
                format!("{tool}: contended p95 {busy:?} over {budget:?} (uncontended p95 {base:?})")
            })
        })
        .collect();
    assert!(
        over_budget.is_empty(),
        "hot reads over the latency budget under a looping writer: {over_budget:?}"
    );
    Ok(())
}

use anyhow::{Context, Result};
use db::consistent::{Cell, Consensus, RowOp, TableOp, WriteOutcome};
use raft_store::{
    ConsistentStore, InProcessRouter, Members, MeshNode, NodeConfig, NodeStatus, RaftTransport,
    node_id,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_mins(1);

fn node(system: &str) -> (u64, MeshNode) {
    (node_id(system), MeshNode::new(system, system))
}

fn members(voters: &[&str], learners: &[&str]) -> Members {
    Members {
        voters: voters.iter().map(|s| node(s)).collect(),
        learners: learners.iter().map(|s| node(s)).collect(),
    }
}

async fn start(
    router: &InProcessRouter,
    root: &std::path::Path,
    system: &str,
) -> Result<ConsistentStore> {
    let config = NodeConfig::new(node_id(system), system.to_owned(), root.join(system))
        .with_system(system)
        .with_probe();
    ConsistentStore::start(config, RaftTransport::InProcess(router.clone())).await
}

fn leads(status: &NodeStatus) -> bool {
    status.leader == Some(status.id)
}

async fn settle(
    stores: &BTreeMap<&str, ConsistentStore>,
    target: &Members,
    done: impl Fn(&NodeStatus) -> bool,
) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    loop {
        for store in stores.values() {
            drop(store.reconcile(target.clone()).await);
        }
        if stores.values().any(|s| {
            let status = s.status();
            leads(&status) && done(&status)
        }) {
            return Ok(());
        }
        anyhow::ensure!(Instant::now() < deadline, "membership did not settle");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn ids(systems: &[&str]) -> Vec<u64> {
    let mut ids: Vec<u64> = systems.iter().map(|s| node_id(s)).collect();
    ids.sort_unstable();
    ids
}

fn put(key: &str) -> TableOp {
    TableOp {
        table: "probe_entries".to_owned(),
        op: RowOp::Upsert {
            row: vec![Cell::Text(key.to_owned()), Cell::Text("v".to_owned())],
        },
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn membership_follows_the_roster_and_refuses_an_impostor() -> Result<()> {
    let root = tempfile::tempdir()?;
    let router = InProcessRouter::default();
    let mut stores = BTreeMap::new();
    for system in ["alpha", "bravo", "charlie"] {
        stores.insert(system, start(&router, root.path(), system).await?);
    }

    settle(&stores, &members(&["alpha"], &["bravo"]), |s| {
        s.voters == ids(&["alpha"]) && s.learners == ids(&["bravo"])
    })
    .await?;

    settle(&stores, &members(&["alpha", "bravo"], &["charlie"]), |s| {
        s.voters == ids(&["alpha", "bravo"]) && s.learners == ids(&["charlie"])
    })
    .await?;

    let mut impostor = members(&["alpha", "bravo"], &["charlie"]);
    impostor
        .learners
        .insert(node_id("mallory"), MeshNode::new("charlie", "mallory"));
    settle(&stores, &impostor, |s| s.learners == ids(&["charlie"])).await?;

    settle(&stores, &members(&["alpha", "bravo"], &[]), |s| {
        s.learners.is_empty()
    })
    .await?;

    let leader = stores
        .values()
        .find(|s| leads(&s.status()))
        .context("a leader")?;
    assert_eq!(
        leader
            .write(vec![put("joined")])
            .map_err(anyhow::Error::from)?,
        [WriteOutcome::Applied]
    );
    for store in stores.into_values() {
        store.shutdown().await?;
    }
    Ok(())
}

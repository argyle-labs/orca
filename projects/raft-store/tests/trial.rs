use anyhow::{Context, Result};
use db::consistent::{Cell, RowKey, RowOp, TableOp, WriteOutcome};
use db::table::TableRow;
use raft_store::probe::ProbeEntry;
use raft_store::{
    InProcessRouter, MeshNode, NodeConfig, RaftClient, RaftNode, RaftTls, RaftTransport,
    SessionEvicted, Unavailable, Written,
};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use utils::sync::LockExt;

const WAIT: Duration = Duration::from_mins(2);
const POLL: Duration = Duration::from_millis(5);
const CATCH_UP: Duration = Duration::from_secs(25);
const STALL: Duration = Duration::from_secs(8);
const NO_COMPACTION: (u64, u64) = (10_000, 1_000);
const COMPACTION: (u64, u64) = (200, 50);
const SYSTEM: &str = "raft-trial";
const MESH_SIZE: u64 = 4;
const EXPECTED_SYSTEMS: u64 = 5;

fn system(id: u64) -> String {
    format!("node-{id}")
}

fn expected_members() -> impl Iterator<Item = (u64, String)> {
    (1..=EXPECTED_SYSTEMS).map(|id| (id, system(id)))
}

fn report(line: &str) -> Result<()> {
    Ok(writeln!(std::io::stdout().lock(), "[raft-trial] {line}")?)
}

fn put(key: &str) -> TableOp {
    put_value(key, &"v".repeat(64))
}

fn cells(key: &str, value: &str) -> Vec<Cell> {
    vec![Cell::Text(key.to_owned()), Cell::Text(value.to_owned())]
}

fn probe(op: RowOp) -> TableOp {
    TableOp {
        table: ProbeEntry::TABLE.to_owned(),
        op,
    }
}

fn put_value(key: &str, value: &str) -> TableOp {
    probe(RowOp::Upsert {
        row: cells(key, value),
    })
}

fn claim(key: &str, owner: &str) -> TableOp {
    probe(RowOp::InsertUnique {
        row: cells(key, owner),
    })
}

fn key(key: &str) -> RowKey {
    RowKey {
        table: ProbeEntry::TABLE.to_owned(),
        key: vec![Cell::Text(key.to_owned())],
    }
}

fn stored(row: Option<Vec<Cell>>) -> Option<String> {
    match row?.pop()? {
        Cell::Text(value) => Some(value),
        Cell::Null | Cell::Integer(_) | Cell::Real(_) | Cell::Blob(_) => None,
    }
}

fn percentiles(mut samples: Vec<Duration>) -> String {
    samples.sort_unstable();
    let at = |pct: usize| {
        samples
            .get(samples.len().saturating_mul(pct) / 100)
            .or_else(|| samples.last())
            .copied()
            .unwrap_or_default()
    };
    format!("n={} p50={:?} p95={:?}", samples.len(), at(50), at(95))
}

async fn timed<F: Future<Output = Result<T>>, T>(work: F) -> Result<Duration> {
    let started = Instant::now();
    work.await?;
    Ok(started.elapsed())
}

fn mesh_pki(root: &Path) -> Result<PathBuf> {
    let dir = root.join("pki");
    pki::init_mesh_ca(&dir, SYSTEM)?;
    Ok(dir)
}

fn peer_pki(root: &Path, peer: &str) -> Result<PathBuf> {
    let dir = root.join(format!("pki-{peer}"));
    if !dir.exists() {
        copy_dir(&root.join("pki"), &dir)?;
        pki::reissue_mesh_client_cert(&dir, peer)?;
        pki::reissue_mesh_server_cert(&dir, peer)?;
    }
    Ok(dir)
}

fn peer_transport(root: &Path, peer: &str) -> Result<RaftTransport> {
    Ok(RaftTransport::Tls(RaftTls::from_mesh_pki(&peer_pki(
        root, peer,
    )?)?))
}

enum Wiring {
    InProcess(InProcessRouter),
    Tls,
}

struct Cluster {
    wiring: Wiring,
    root: TempDir,
    compaction: (u64, u64),
    max_sessions: Option<u32>,
    configs: BTreeMap<u64, NodeConfig>,
    nodes: BTreeMap<u64, RaftNode>,
}

impl Cluster {
    fn in_process(compaction: (u64, u64)) -> Result<Self> {
        Ok(Self::with(
            Wiring::InProcess(InProcessRouter::default()),
            tempfile::tempdir()?,
            compaction,
        ))
    }

    fn tls(compaction: (u64, u64)) -> Result<Self> {
        let root = tempfile::tempdir()?;
        mesh_pki(root.path())?;
        Ok(Self::with(Wiring::Tls, root, compaction))
    }

    const fn with(wiring: Wiring, root: TempDir, compaction: (u64, u64)) -> Self {
        Self {
            wiring,
            root,
            compaction,
            max_sessions: None,
            configs: BTreeMap::new(),
            nodes: BTreeMap::new(),
        }
    }

    fn transport(&self, id: u64) -> Result<RaftTransport> {
        match &self.wiring {
            Wiring::InProcess(router) => Ok(RaftTransport::InProcess(router.clone())),
            Wiring::Tls => peer_transport(self.root.path(), &system(id)),
        }
    }

    fn config(&mut self, id: u64) -> Result<NodeConfig> {
        if !self.configs.contains_key(&id) {
            let addr = match self.wiring {
                Wiring::InProcess(_) => system(id),
                Wiring::Tls => "127.0.0.1:0".to_owned(),
            };
            let dir = self.root.path().join(system(id));
            let (every, keep) = self.compaction;
            let mut config = NodeConfig::new(id, addr, dir)
                .with_system(system(id))
                .with_compaction(every, keep)
                .with_expected_members(expected_members())
                .with_probe();
            if let Some(max_sessions) = self.max_sessions {
                config.max_sessions = max_sessions;
            }
            self.configs.insert(id, config);
        }
        self.configs.get(&id).cloned().context("config")
    }

    async fn start(&mut self, id: u64) -> Result<()> {
        let config = self.config(id)?;
        let node = RaftNode::start(config, self.transport(id)?).await?;
        if let Some(config) = self.configs.get_mut(&id) {
            node.addr().clone_into(&mut config.addr);
        }
        self.nodes.insert(id, node);
        Ok(())
    }

    async fn stop(&mut self, id: u64) -> Result<()> {
        self.nodes
            .remove(&id)
            .context("node not running")?
            .shutdown()
            .await
    }

    fn node(&self, id: u64) -> Result<&RaftNode> {
        self.nodes.get(&id).context("node not running")
    }

    fn addr(&self, id: u64) -> Result<String> {
        Ok(self.configs.get(&id).context("unknown node")?.addr.clone())
    }

    fn mesh_node(&self, id: u64) -> Result<MeshNode> {
        Ok(MeshNode::new(self.addr(id)?, system(id)))
    }

    async fn bootstrap(voters: u64, learners: u64, cluster: &mut Self) -> Result<()> {
        for id in 1..=voters + learners {
            cluster.start(id).await?;
        }
        let members = (1..=voters)
            .map(|id| Ok((id, cluster.mesh_node(id)?)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        cluster.node(1)?.client().initialize(members).await?;
        let leader = cluster.leader().await?;
        for id in voters + 1..=voters + learners {
            cluster
                .node(leader)?
                .client()
                .add_learner(id, cluster.mesh_node(id)?)
                .await?;
        }
        Ok(())
    }

    async fn leader(&self) -> Result<u64> {
        let (_, observer) = self.nodes.iter().next().context("no node running")?;
        let running = |id| self.nodes.contains_key(&id);
        let leader = observer.wait_for_leader(WAIT, running).await?;
        self.node(leader)?
            .wait_for_leader(WAIT, |id| id == leader)
            .await
            .context("no leader elected")
    }

    fn follower(&self, leader: u64) -> Result<u64> {
        self.node(leader)?
            .status()
            .voters
            .into_iter()
            .find(|id| *id != leader && self.nodes.contains_key(id))
            .context("no follower")
    }

    async fn write_many(&self, via: u64, prefix: &str, count: usize) -> Result<Vec<Duration>> {
        let client = self.node(via)?.client();
        let mut samples = Vec::with_capacity(count);
        for i in 0..count {
            samples.push(timed(self.commit(&client, put(&format!("{prefix}-{i}")))).await?);
        }
        Ok(samples)
    }

    async fn commit(&self, client: &RaftClient, op: TableOp) -> Result<Written> {
        let deadline = Instant::now() + WAIT;
        loop {
            match client.write(op.clone()).await {
                Ok(written) => return Ok(written),
                Err(error) if Instant::now() >= deadline => return Err(error),
                Err(_) => {
                    self.leader().await?;
                }
            }
        }
    }

    async fn eviction(&self, client: &RaftClient, op: TableOp) -> Result<SessionEvicted> {
        let deadline = Instant::now() + WAIT;
        loop {
            let Err(error) = client.write(op.clone()).await else {
                anyhow::bail!("a write on an evicted session succeeded");
            };
            match error.downcast::<SessionEvicted>() {
                Ok(evicted) => return Ok(evicted),
                Err(unavailable) if Instant::now() >= deadline => return Err(unavailable),
                Err(_) => {
                    self.leader().await?;
                }
            }
        }
    }

    async fn catch_up(&self, id: u64, leader: u64) -> Result<()> {
        let target = self
            .node(leader)?
            .status()
            .applied
            .context("leader applied nothing")?;
        let node = self.node(id)?;
        let deadline = Instant::now() + CATCH_UP;
        let mut seen = node.status().applied;
        while node.wait_for_applied(target, STALL).await.is_err() {
            let applied = node.status().applied;
            anyhow::ensure!(
                applied > seen,
                "node {id} applied nothing new in {STALL:?} (at {applied:?}, target {target})"
            );
            anyhow::ensure!(
                Instant::now() < deadline,
                "node {id} did not catch up within {CATCH_UP:?} (at {applied:?}, target {target})"
            );
            seen = applied;
        }
        Ok(())
    }
}

async fn commit_after_failover(clients: &[RaftClient], key: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        for client in clients {
            if client.write(put(key)).await.is_ok() {
                return Ok(());
            }
        }
        tokio::time::sleep(POLL).await;
    }
    anyhow::bail!("no write committed after failover")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_process_cluster_forwards_writes_and_serves_local_reads() -> Result<()> {
    let mut cluster = Cluster::in_process(NO_COMPACTION)?;
    Cluster::bootstrap(3, 1, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let follower = cluster.follower(leader)?;
    let applied = cluster
        .node(follower)?
        .client()
        .write(put("forwarded"))
        .await?;
    cluster
        .node(4)?
        .wait_for_applied(applied.index(), WAIT)
        .await?;
    let learner = cluster.node(4)?.client();
    assert_eq!(
        stored(learner.read(&key("forwarded")).await?),
        Some("v".repeat(64))
    );
    assert_eq!(
        stored(learner.read_linearizable(&key("forwarded")).await?),
        Some("v".repeat(64))
    );
    assert_eq!(cluster.node(4)?.status().learners, vec![4]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn write_after_a_timed_out_write_resolves_it_first() -> Result<()> {
    let mut cluster = Cluster::in_process(NO_COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let client = cluster.node(leader)?.client();
    let followers: Vec<u64> = (1..=3).filter(|id| *id != leader).collect();
    for id in &followers {
        cluster.stop(*id).await?;
    }
    assert!(client.write(put_value("ordered", "first")).await.is_err());
    for id in &followers {
        cluster.start(*id).await?;
    }
    let deadline = Instant::now() + WAIT;
    let second = loop {
        match client.write(put_value("ordered", "second")).await {
            Ok(written) => break written,
            Err(error) if Instant::now() < deadline => {
                report(&format!("retrying after {error:#}"))?;
                tokio::time::sleep(POLL).await;
            }
            Err(error) => return Err(error),
        }
    };
    assert!(matches!(second, Written::Applied { .. }));
    let current = cluster.leader().await?;
    cluster
        .node(current)?
        .wait_for_applied(second.index(), WAIT)
        .await?;
    assert_eq!(
        stored(client.read_linearizable(&key("ordered")).await?),
        Some("second".to_owned())
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_unauthenticated_sockets_do_not_starve_a_peer() -> Result<()> {
    const IDLE_SOCKETS: usize = 160;
    let root = tempfile::tempdir()?;
    mesh_pki(root.path())?;
    let idle_ports = Arc::new(Mutex::new(HashSet::new()));
    let flooding = Arc::clone(&idle_ports);
    let tls = RaftTls::from_mesh_pki(&peer_pki(root.path(), &system(1))?)?.with_source_classifier(
        move |peer: SocketAddr| {
            let idle = flooding.locked().contains(&peer.port());
            IpAddr::V4(if idle {
                Ipv4Addr::new(10, 0, 0, 1)
            } else {
                Ipv4Addr::new(10, 0, 0, 2)
            })
        },
    );
    let config = NodeConfig::new(1, "127.0.0.1:0".to_owned(), root.path().join(system(1)))
        .with_system(system(1))
        .with_expected_members(expected_members())
        .with_probe();
    let node = RaftNode::start(config, RaftTransport::Tls(tls)).await?;
    let addr: SocketAddr = node.addr().parse()?;
    node.client()
        .initialize(BTreeMap::from([(
            1,
            MeshNode::new(addr.to_string(), system(1)),
        )]))
        .await?;
    node.wait_for_applied(1, WAIT).await?;
    let mut idle = Vec::with_capacity(IDLE_SOCKETS);
    for _ in 0..IDLE_SOCKETS {
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.bind("127.0.0.1:0".parse()?)?;
        idle_ports.locked().insert(socket.local_addr()?.port());
        idle.push(socket.connect(addr).await?);
    }
    let peer = RaftClient::remote(&peer_transport(root.path(), &system(1))?, &addr.to_string());
    tokio::time::timeout(Duration::from_secs(3), peer.write(put("past-idle"))).await??;
    drop(idle);
    node.shutdown().await
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mesh_peer_outside_the_membership_is_refused() -> Result<()> {
    let mut cluster = Cluster::tls(NO_COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let addr = cluster.addr(cluster.leader().await?)?;
    let intruder = RaftClient::remote(&peer_transport(cluster.root.path(), "intruder")?, &addr);
    let refused = intruder
        .write(put("intruder"))
        .await
        .err()
        .context("non-member write accepted")?;
    assert!(format!("{refused:#}").contains("lacks"));
    assert!(intruder.read(&key("intruder")).await.is_err());
    assert!(
        intruder
            .add_learner(9, MeshNode::new("127.0.0.1:1", "intruder"))
            .await
            .is_err()
    );
    let member = RaftClient::remote(&cluster.transport(1)?, &addr);
    assert!(matches!(
        member.write(put("member")).await?,
        Written::Applied { .. }
    ));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_read_and_write_latency() -> Result<()> {
    let mut cluster = Cluster::tls(NO_COMPACTION)?;
    Cluster::bootstrap(3, 1, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let follower = cluster.follower(leader)?;
    cluster.write_many(leader, "warmup", 50).await?;
    report(&format!(
        "write via leader: {}",
        percentiles(cluster.write_many(leader, "leader", 500).await?)
    ))?;
    report(&format!(
        "write via follower (forwarded): {}",
        percentiles(cluster.write_many(follower, "forwarded", 200).await?)
    ))?;
    cluster.catch_up(4, leader).await?;
    cluster.catch_up(follower, leader).await?;
    for (label, id) in [("learner", 4), ("voter", follower)] {
        let client = cluster.node(id)?.client();
        let mut local = Vec::with_capacity(2000);
        for i in 0..2000 {
            local.push(timed(client.read(&key(&format!("leader-{}", i % 500)))).await?);
        }
        report(&format!("local read on {label}: {}", percentiles(local)))?;
        let mut linear = Vec::with_capacity(200);
        for i in 0..200 {
            linear.push(timed(client.read_linearizable(&key(&format!("leader-{i}")))).await?);
        }
        report(&format!(
            "linearizable read on {label}: {}",
            percentiles(linear)
        ))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_failover_elects_a_leader_that_commits() -> Result<()> {
    let mut cluster = Cluster::tls(NO_COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let mut samples = Vec::new();
    for round in 0..3 {
        let leader = cluster.leader().await?;
        cluster
            .write_many(leader, &format!("before-{round}"), 20)
            .await?;
        cluster.stop(leader).await?;
        let survivors: Vec<RaftClient> = cluster.nodes.values().map(RaftNode::client).collect();
        samples.push(timed(commit_after_failover(&survivors, &format!("after-{round}"))).await?);
        cluster.start(leader).await?;
        let new_leader = cluster.leader().await?;
        cluster.catch_up(leader, new_leader).await?;
    }
    report(&format!(
        "failover, leader stopped -> new leader commits: {samples:?}"
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_voter_recovers_from_log_then_from_snapshot() -> Result<()> {
    let mut cluster = Cluster::tls(COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let follower = cluster.follower(leader)?;
    cluster.write_many(leader, "base", 50).await?;
    cluster.catch_up(follower, leader).await?;

    cluster.stop(follower).await?;
    cluster.write_many(leader, "missed-log", 100).await?;
    let restarted = Instant::now();
    cluster.start(follower).await?;
    cluster.catch_up(follower, leader).await?;
    report(&format!(
        "voter restart, catch-up from log (100 entries): {:?}",
        restarted.elapsed()
    ))?;
    assert_eq!(cluster.node(follower)?.status().snapshot, None);

    cluster.stop(follower).await?;
    cluster.write_many(leader, "missed-snapshot", 1000).await?;
    let purged = cluster
        .node(leader)?
        .status()
        .purged
        .context("leader purged nothing")?;
    let restarted = Instant::now();
    cluster.start(follower).await?;
    cluster.catch_up(follower, leader).await?;
    report(&format!(
        "voter restart, catch-up via snapshot (1000 entries, leader purged through {purged}): {:?}",
        restarted.elapsed()
    ))?;
    assert!(
        cluster
            .node(follower)?
            .status()
            .snapshot
            .is_some_and(|index| index >= purged)
    );
    let value = cluster
        .node(follower)?
        .client()
        .read(&key("missed-snapshot-999"))
        .await?;
    assert_eq!(stored(value), Some("v".repeat(64)));
    assert_eq!(
        cluster
            .node(follower)?
            .get::<ProbeEntry>(&key("missed-snapshot-999"))
            .await?,
        Some(ProbeEntry::new("missed-snapshot-999", "v".repeat(64)))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_learner_added_later_catches_up_by_snapshot() -> Result<()> {
    let mut cluster = Cluster::tls(COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    cluster.write_many(leader, "history", 2000).await?;
    cluster.node(leader)?.wait_for_snapshot(WAIT).await?;
    let started = Instant::now();
    cluster.start(4).await?;
    cluster
        .node(leader)?
        .client()
        .add_learner(4, cluster.mesh_node(4)?)
        .await?;
    cluster.catch_up(4, leader).await?;
    report(&format!(
        "late learner, 2000 entries, catch-up via snapshot: {:?}",
        started.elapsed()
    ))?;
    let learner = cluster.node(4)?;
    assert!(learner.status().snapshot.is_some());
    assert_eq!(
        stored(learner.client().read(&key("history-0")).await?),
        Some("v".repeat(64))
    );
    Ok(())
}

struct Usage {
    rss_kib: u64,
    threads: usize,
    fds: usize,
}

#[cfg(target_os = "linux")]
fn usage(pid: u32) -> Result<Usage> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let field = |name: &str| -> Result<u64> {
        let line = status
            .lines()
            .find(|line| line.starts_with(name))
            .context("status field")?;
        Ok(line
            .split_whitespace()
            .nth(1)
            .context("status value")?
            .parse()?)
    };
    Ok(Usage {
        rss_kib: field("VmRSS:")?,
        threads: usize::try_from(field("Threads:")?)?,
        fds: std::fs::read_dir(format!("/proc/{pid}/fd"))?.count(),
    })
}

#[cfg(not(target_os = "linux"))]
fn command_output(program: &str, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(
        utils::command::new(program).args(args).output()?.stdout,
    )?)
}

#[cfg(not(target_os = "linux"))]
fn usage(pid: u32) -> Result<Usage> {
    let pid = pid.to_string();
    Ok(Usage {
        rss_kib: command_output("ps", &["-o", "rss=", "-p", &pid])?
            .trim()
            .parse()?,
        threads: command_output("ps", &["-M", "-p", &pid])?
            .lines()
            .count()
            .saturating_sub(1),
        fds: command_output("lsof", &["-p", &pid])?
            .lines()
            .count()
            .saturating_sub(1),
    })
}

struct NodeProcess {
    id: u64,
    addr: String,
    child: tokio::process::Child,
    _stdout: tokio::io::BufReader<tokio::process::ChildStdout>,
}

impl NodeProcess {
    async fn spawn(id: u64, root: &Path) -> Result<Self> {
        let dir = root.join(system(id));
        let (every, keep) = COMPACTION;
        let mut command = tokio::process::Command::from(utils::command::new(contract::bin_exe!(
            nextest_bin_exe_raft_node,
            "raft-node"
        )?));
        command
            .env("HOME", root)
            .env("ORCA_HOME", root.join(".orca"))
            .env_remove("ORCA_DB_PATH")
            .arg(id.to_string())
            .arg("127.0.0.1:0")
            .arg(dir)
            .arg(peer_pki(root, &system(id))?)
            .arg(
                expected_members()
                    .map(|(id, system)| format!("{id}={system}"))
                    .collect::<Vec<_>>()
                    .join(","),
            )
            .arg(every.to_string())
            .arg(keep.to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let stdout = child.stdout.take().context("raft-node stdout")?;
        let mut stdout = tokio::io::BufReader::new(stdout);
        let mut addr = String::new();
        tokio::time::timeout(WAIT, stdout.read_line(&mut addr))
            .await
            .with_context(|| format!("raft-node {id} did not report its addr within {WAIT:?}"))??;
        anyhow::ensure!(
            !addr.trim().is_empty(),
            "raft-node {id} exited before binding"
        );
        Ok(Self {
            id,
            addr: addr.trim().to_owned(),
            child,
            _stdout: stdout,
        })
    }

    async fn initialize(&mut self, voters: &str) -> Result<()> {
        let mut stdin = self.child.stdin.take().context("raft-node stdin")?;
        stdin.write_all(format!("{voters}\n").as_bytes()).await?;
        Ok(())
    }

    async fn stop(mut self) -> Result<()> {
        self.child.kill().await?;
        Ok(())
    }

    fn usage(&self) -> Result<Usage> {
        usage(self.child.id().context("node exited")?)
    }
}

async fn remote_leader(clients: &BTreeMap<u64, RaftClient>) -> Result<u64> {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        for client in clients.values() {
            if let Ok(status) = client.status().await
                && status.leader == Some(status.id)
            {
                return Ok(status.id);
            }
        }
        tokio::time::sleep(POLL).await;
    }
    anyhow::bail!("no leader elected")
}

fn report_usage(phase: &str, nodes: &[NodeProcess]) -> Result<()> {
    for node in nodes {
        let usage = node.usage()?;
        report(&format!(
            "{phase} node {}: rss={} KiB threads={} fds={}",
            node.id, usage.rss_kib, usage.threads, usage.fds
        ))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn process_cluster_resource_use_and_sigkill_failover() -> Result<()> {
    let root = tempfile::tempdir()?;
    mesh_pki(root.path())?;
    let transport = peer_transport(root.path(), &system(1))?;
    let mut nodes = Vec::new();
    for id in 1..=MESH_SIZE {
        nodes.push(NodeProcess::spawn(id, root.path()).await?);
    }
    let voters = nodes
        .iter()
        .filter(|node| node.id <= 3)
        .map(|node| format!("{}={}@{}", node.id, system(node.id), node.addr))
        .collect::<Vec<_>>()
        .join(",");
    for node in &mut nodes {
        let initial = if node.id == 1 { voters.as_str() } else { "" };
        node.initialize(initial).await?;
    }
    let clients: BTreeMap<u64, RaftClient> = nodes
        .iter()
        .map(|node| (node.id, RaftClient::remote(&transport, &node.addr)))
        .collect();
    let leader = remote_leader(&clients).await?;
    let learner = nodes.iter().find(|node| node.id == 4).context("node 4")?;
    clients
        .get(&leader)
        .context("leader client")?
        .add_learner(4, MeshNode::new(learner.addr.clone(), system(4)))
        .await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    report_usage("idle", &nodes)?;

    let leader_addr = nodes
        .iter()
        .find(|node| node.id == leader)
        .context("leader")?
        .addr
        .clone();
    let writers: Vec<_> = (0..4)
        .map(|writer| {
            let client = RaftClient::remote(&transport, &leader_addr);
            tokio::spawn(async move {
                for i in 0..500 {
                    client.write(put(&format!("load-{writer}-{i}"))).await?;
                }
                anyhow::Ok(())
            })
        })
        .collect();
    let started = Instant::now();
    tokio::time::sleep(Duration::from_millis(500)).await;
    report_usage("under write load", &nodes)?;
    for writer in writers {
        writer.await??;
    }
    report(&format!(
        "2000 writes from 4 concurrent clients took {:?}",
        started.elapsed()
    ))?;
    report_usage("after load", &nodes)?;

    let position = nodes
        .iter()
        .position(|node| node.id == leader)
        .context("leader")?;
    let mut killed = nodes.remove(position);
    killed.child.start_kill()?;
    let killed_at = Instant::now();
    let survivors: Vec<RaftClient> = nodes
        .iter()
        .map(|node| RaftClient::remote(&transport, &node.addr))
        .collect();
    commit_after_failover(&survivors, "after-sigkill").await?;
    report(&format!(
        "failover, leader SIGKILL -> new leader commits: {:?}",
        killed_at.elapsed()
    ))?;
    let status = killed.child.wait().await?;
    for node in nodes {
        node.stop().await?;
    }
    report(&format!("killed leader exited with {status}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn uninitialized_node_refuses_peers_outside_the_expected_members() -> Result<()> {
    let mut cluster = Cluster::tls(NO_COMPACTION)?;
    cluster.start(1).await?;
    let addr = cluster.addr(1)?;
    let intruder = RaftClient::remote(&peer_transport(cluster.root.path(), "intruder")?, &addr);
    let refused = intruder
        .status()
        .await
        .err()
        .context("non-expected peer reached an uninitialized node")?;
    assert!(format!("{refused:#}").contains("lacks"));
    let expected = RaftClient::remote(&cluster.transport(2)?, &addr);
    assert_eq!(expected.status().await?.id, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn evicted_session_reports_outcome_unknown_then_rotates() -> Result<()> {
    let mut cluster = Cluster::in_process(NO_COMPACTION)?;
    cluster.max_sessions = Some(1);
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let evicted = cluster.node(leader)?.client();
    let other = cluster.node(leader)?.client();
    evicted.write(put("first")).await?;
    other.write(put("evictor")).await?;
    let lost = evicted
        .write(put_value("lost", "x"))
        .await
        .err()
        .context("write on an evicted session succeeded")?;
    let evicted_error = lost
        .downcast_ref::<SessionEvicted>()
        .context("untyped eviction error")?;
    assert!(matches!(
        evicted_error,
        SessionEvicted::OutcomeUnknown { ops, .. } if *ops == [put_value("lost", "x")]
    ));
    assert!(matches!(
        evicted.write(put("rotated")).await?,
        Written::Applied { .. }
    ));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lagging_voter_accepts_a_leader_promoted_while_it_was_down() -> Result<()> {
    let mut cluster = Cluster::tls(NO_COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let lagging = cluster.follower(leader)?;
    cluster.stop(lagging).await?;
    let client = cluster.node(leader)?.client();
    for id in [4, 5] {
        cluster.start(id).await?;
        client.add_learner(id, cluster.mesh_node(id)?).await?;
    }
    client.change_membership((1..=5).collect()).await?;
    client
        .change_membership([lagging, 4, 5].into_iter().collect())
        .await?;
    let deadline = Instant::now() + WAIT;
    let promoted = loop {
        let status = cluster.node(4)?.status();
        if let Some(id @ (4 | 5)) = status.leader {
            break id;
        }
        anyhow::ensure!(Instant::now() < deadline, "no promoted voter became leader");
        tokio::time::sleep(POLL).await;
    };
    cluster
        .node(promoted)?
        .client()
        .write(put("promoted"))
        .await?;
    cluster.start(lagging).await?;
    cluster.catch_up(lagging, promoted).await?;
    assert_eq!(
        stored(
            cluster
                .node(lagging)?
                .client()
                .read(&key("promoted"))
                .await?
        ),
        Some("v".repeat(64))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unresolved_write_on_an_evicted_session_reports_outcome_unknown() -> Result<()> {
    let mut cluster = Cluster::in_process(NO_COMPACTION)?;
    cluster.max_sessions = Some(1);
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let evicted = cluster.node(leader)?.client();
    evicted.write(put("first")).await?;
    let followers: Vec<u64> = (1..=3).filter(|id| *id != leader).collect();
    for id in &followers {
        cluster.stop(*id).await?;
    }
    assert!(evicted.write(put_value("pending", "x")).await.is_err());
    for id in &followers {
        cluster.start(*id).await?;
    }
    commit_after_failover(&[cluster.node(leader)?.client()], "evictor").await?;
    let evicted_error = cluster.eviction(&evicted, put("next")).await?;
    assert!(matches!(
        &evicted_error,
        SessionEvicted::EarlierWriteLost { lost, unsent, .. }
            if *lost == [put_value("pending", "x")] && *unsent == [put("next")]
    ));
    assert_eq!(stored(evicted.read_linearizable(&key("next")).await?), None);
    assert!(matches!(
        cluster.commit(&evicted, put("rotated")).await?,
        Written::Applied { .. }
    ));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_conditional_inserts_admit_exactly_one_winner() -> Result<()> {
    const PROPOSERS: usize = 8;
    let mut cluster = Cluster::in_process(NO_COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let mut proposals = Vec::with_capacity(PROPOSERS);
    for proposer in 0..PROPOSERS {
        let via = u64::try_from(proposer % 3)? + 1;
        let client = cluster.node(via)?.client();
        proposals.push(tokio::spawn(async move {
            let written = client
                .write(claim("credential", &format!("owner-{proposer}")))
                .await?;
            anyhow::Ok((proposer, written))
        }));
    }
    let mut winners = Vec::new();
    let mut last = 0;
    for proposal in proposals {
        let (proposer, written) = proposal.await??;
        last = last.max(written.index());
        match written.outcome() {
            WriteOutcome::Applied => winners.push(format!("owner-{proposer}")),
            WriteOutcome::Conflict => {}
            other @ (WriteOutcome::Missing | WriteOutcome::Rejected) => {
                anyhow::bail!("unexpected outcome {other:?}")
            }
        }
    }
    assert_eq!(winners.len(), 1);
    for id in 1..=3 {
        cluster.node(id)?.wait_for_applied(last, WAIT).await?;
        assert_eq!(
            stored(cluster.node(id)?.client().read(&key("credential")).await?),
            winners.first().cloned()
        );
    }
    assert_eq!(
        stored(
            cluster
                .node(leader)?
                .client()
                .read_linearizable(&key("credential"))
                .await?
        ),
        winners.first().cloned()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn write_without_quorum_fails_unavailable_with_remediation() -> Result<()> {
    let mut cluster = Cluster::in_process(NO_COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    for id in (1..=3).filter(|id| *id != leader) {
        cluster.stop(id).await?;
    }
    let refused = cluster
        .node(leader)?
        .client()
        .write(put("stranded"))
        .await
        .err()
        .context("write committed without a quorum")?;
    let unavailable = refused
        .downcast::<Unavailable>()
        .map_err(|error| anyhow::anyhow!("untyped no-quorum error: {error:#}"))?;
    let error = contract::OrcaError::from(unavailable);
    assert_eq!(error.kind, contract::ErrorKind::Unavailable);
    assert!(error.remediation.is_some());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn typed_rows_survive_leader_failover_and_snapshot_restore() -> Result<()> {
    let mut cluster = Cluster::in_process(COMPACTION)?;
    Cluster::bootstrap(3, 0, &mut cluster).await?;
    let leader = cluster.leader().await?;
    let client = cluster.node(leader)?.client();
    cluster.commit(&client, claim("kept", "first")).await?;
    cluster.write_many(leader, "filler", 400).await?;
    cluster.node(leader)?.wait_for_snapshot(WAIT).await?;
    cluster.stop(leader).await?;
    let successor = cluster.leader().await?;
    let relabel = probe(RowOp::Update {
        key: vec![Cell::Text("kept".to_owned())],
        set: BTreeMap::from([("value".to_owned(), Cell::Text("second".to_owned()))]),
    });
    let survivor = cluster.node(successor)?.client();
    assert_eq!(
        cluster.commit(&survivor, relabel).await?.outcome(),
        WriteOutcome::Applied
    );
    assert_eq!(
        cluster
            .commit(&survivor, claim("kept", "third"))
            .await?
            .outcome(),
        WriteOutcome::Conflict
    );
    cluster.start(leader).await?;
    cluster.catch_up(leader, successor).await?;
    assert_eq!(
        cluster
            .node(leader)?
            .get::<ProbeEntry>(&key("kept"))
            .await?,
        Some(ProbeEntry::new("kept", "second"))
    );
    Ok(())
}

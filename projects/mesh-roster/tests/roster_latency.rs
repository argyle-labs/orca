use db::{Column as _, Db, Entity, Exec, sql};
use mesh_roster::MeshPeerCol;
use mesh_roster::{self as roster, MeshPeer, MeshPeerAddress};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PEERS: usize = 50;
const ROUTES_PER_PEER: usize = 3;
const SAMPLES: usize = 200;
const P95_BOUND: Duration = Duration::from_millis(30);
const SINGLE_ROW_READ_GOAL: Duration = Duration::from_millis(1);
const RELATION_LOAD_GOAL: Duration = Duration::from_millis(5);
const SINGLE_WRITE_GOAL: Duration = Duration::from_millis(5);
const TEN_STATEMENT_TX_GOAL: Duration = Duration::from_millis(10);

fn peer_id(i: usize) -> String {
    format!("019f0000-0000-7000-8000-{i:012}")
}

fn seed(db: &db::BlockingDb) -> anyhow::Result<()> {
    db.tx(|tx| {
        for i in 0..PEERS {
            MeshPeer {
                peer_id: peer_id(i),
                peer_hostname: format!("peer-{i}"),
                peer_port: 12002,
                pubkey_fp: None,
                ca_cert_pem: String::new(),
                first_seen_at: 1,
                last_seen_at: i64::try_from(i)?,
                departed_at: None,
                identity_pinned_at: None,
                bound_envelopes: false,
            }
            .insert(tx)?;
            for r in 0..ROUTES_PER_PEER {
                MeshPeerAddress {
                    peer_id: peer_id(i),
                    kind: "lan_v4".to_owned(),
                    value: format!("10.{i}.0.{r}"),
                    source: "seed".to_owned(),
                    last_seen_at: 1,
                    uuidv7: None,
                }
                .insert(tx)?;
            }
        }
        Ok(())
    })
}

fn p95(mut samples: Vec<Duration>) -> Duration {
    samples.sort_unstable();
    samples
        .get(SAMPLES * 95 / 100)
        .copied()
        .unwrap_or(Duration::MAX)
}

fn sample(mut f: impl FnMut() -> anyhow::Result<()>) -> anyhow::Result<Duration> {
    f()?;
    let mut out = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let started = Instant::now();
        f()?;
        out.push(started.elapsed());
    }
    Ok(p95(out))
}

fn writer(path: &std::path::Path, stop: &mpsc::Receiver<()>) -> anyhow::Result<u64> {
    db::with_thread_db_path(path, || {
        let db = Db::process().blocking()?;
        db.write(
            sql!("CREATE TABLE IF NOT EXISTS latency_noise (n INTEGER NOT NULL)"),
            &[],
        )?;
        let mut writes = 0;
        while stop.try_recv().is_err() {
            db.write(
                sql!("INSERT INTO latency_noise (n) VALUES (?1)"),
                &db::params![1_i64],
            )?;
            writes += 1;
            std::thread::park_timeout(Duration::from_millis(2));
        }
        Ok(writes)
    })
}

#[test]
fn roster_queries_stay_inside_their_latency_budgets_under_a_concurrent_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::with_thread_db_path(&path, || {
        let db = Db::process().blocking().unwrap();
        seed(&db).unwrap();
        let (stop, stopped) = mpsc::channel();
        let noise = std::thread::spawn({
            let path = path.clone();
            move || writer(&path, &stopped)
        });
        let target = peer_id(7);
        let read = sample(|| {
            MeshPeer::find(&db, &target)?;
            Ok(())
        })
        .unwrap();
        let list = sample(|| {
            roster::peer_summaries(&db)?;
            Ok(())
        })
        .unwrap();
        let write = sample(|| Ok(roster::mark_bound_envelopes(&db, &target)?)).unwrap();
        let tx = sample(|| {
            db.tx(|tx| {
                for i in 0..10 {
                    roster::mark_bound_envelopes(tx, &peer_id(i))?;
                }
                Ok(())
            })
        })
        .unwrap();
        stop.send(()).unwrap();
        let writes = noise.join().unwrap().unwrap();
        eprintln!(
            "roster p95 (goal): read {read:?} ({SINGLE_ROW_READ_GOAL:?}), summaries {list:?} ({RELATION_LOAD_GOAL:?}), write {write:?} ({SINGLE_WRITE_GOAL:?}), tx10 {tx:?} ({TEN_STATEMENT_TX_GOAL:?}); {writes} concurrent writes"
        );
        assert!(writes > 0, "the concurrent writer never ran");
        for (name, p95) in [
            ("read", read),
            ("summaries", list),
            ("write", write),
            ("tx10", tx),
        ] {
            assert!(p95 < P95_BOUND, "{name} p95 {p95:?}");
        }
    });
}

#[test]
fn summaries_run_two_statements_regardless_of_roster_size() {
    let dir = tempfile::tempdir().unwrap();
    db::with_thread_db_path(&dir.path().join("orca.db"), || {
        let db = Db::process().blocking().unwrap();
        seed(&db).unwrap();
        let before = db::statements_on_this_thread();
        assert_eq!(roster::peer_summaries(&db).unwrap().len(), PEERS);
        assert_eq!(db::statements_on_this_thread() - before, 2);
    });
}

fn assert_index_backed(plan: &str) {
    assert!(!plan.contains("SCAN"), "{plan}");
}

#[test]
fn hot_roster_lookups_are_index_backed() {
    let dir = tempfile::tempdir().unwrap();
    db::with_thread_db_path(&dir.path().join("orca.db"), || {
        let db = Db::process().blocking().unwrap();
        assert_index_backed(&db.explain(MeshPeer::FIND, &db::params!["x"]).unwrap());
        assert_index_backed(
            &MeshPeerAddress::explain_in(
                &db,
                mesh_roster::MeshPeerAddressCol::PeerId,
                &db::params!["a", "b", "c"],
            )
            .unwrap(),
        );
        assert_index_backed(
            &db.explain(
                sql!("UPDATE mesh_peers SET bound_envelopes = 1 WHERE peer_id = ?1"),
                &db::params!["x"],
            )
            .unwrap(),
        );
    });
}

#[test]
fn members_without_bound_envelopes_is_index_backed() {
    let dir = tempfile::tempdir().unwrap();
    db::with_thread_db_path(&dir.path().join("orca.db"), || {
        let db = Db::process().blocking().unwrap();
        let plan = MeshPeer::filter(MeshPeerCol::DepartedAt.is_null())
            .filter(MeshPeerCol::BoundEnvelopes.eq(&false))
            .explain(&db)
            .unwrap();
        assert_index_backed(&plan);
        assert!(plan.contains("idx_mesh_peers_bound_envelopes"), "{plan}");
    });
}

#[test]
fn summaries_read_peers_in_index_order() {
    let dir = tempfile::tempdir().unwrap();
    db::with_thread_db_path(&dir.path().join("orca.db"), || {
        let db = Db::process().blocking().unwrap();
        let plan = roster::peer_summaries_plan(&db).unwrap();
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        assert!(plan.contains("idx_mesh_peers_last_seen"), "{plan}");
    });
}

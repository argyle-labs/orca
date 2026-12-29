use db::{Db, Entity, Exec, sql};
use mesh::roster::{self, MeshPeer, MeshPeerAddress};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PEERS: usize = 50;
const ROUTES_PER_PEER: usize = 3;
const SAMPLES: usize = 200;
const CI_HEADROOM: u32 = 5;
const SINGLE_ROW_READ: Duration = Duration::from_millis(1);
const RELATION_LOAD: Duration = Duration::from_millis(5);
const SINGLE_WRITE: Duration = Duration::from_millis(5);
const TEN_STATEMENT_TX: Duration = Duration::from_millis(10);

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

fn plan(db: &db::BlockingDb, query: &str, params: &[db::Value<'_>]) -> anyhow::Result<String> {
    let rows: Vec<(i64, i64, i64, String)> =
        db.query_text(&format!("EXPLAIN QUERY PLAN {query}"), params)?;
    Ok(rows.into_iter().map(|r| r.3).collect::<Vec<_>>().join("; "))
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
            "roster p95: read {read:?}, summaries {list:?}, write {write:?}, tx10 {tx:?}; {writes} concurrent writes"
        );
        assert!(writes > 0, "the concurrent writer never ran");
        assert!(
            read < SINGLE_ROW_READ * CI_HEADROOM,
            "single-row read p95 {read:?}"
        );
        assert!(list < RELATION_LOAD * CI_HEADROOM, "summaries p95 {list:?}");
        assert!(
            write < SINGLE_WRITE * CI_HEADROOM,
            "single write p95 {write:?}"
        );
        assert!(
            tx < TEN_STATEMENT_TX * CI_HEADROOM,
            "ten-statement tx p95 {tx:?}"
        );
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

#[test]
fn hot_roster_lookups_are_index_backed() {
    let dir = tempfile::tempdir().unwrap();
    db::with_thread_db_path(&dir.path().join("orca.db"), || {
        let db = Db::process().blocking().unwrap();
        let find = plan(&db, MeshPeer::FIND.as_str(), &db::params!["x"]).unwrap();
        assert!(!find.contains("SCAN"), "{find}");
        let batch = db::in_list_sql(MeshPeerAddress::SELECT.as_str(), "peer_id", 3);
        let batch = plan(&db, &batch, &db::params!["a", "b", "c"]).unwrap();
        assert!(!batch.contains("SCAN"), "{batch}");
        let mark = plan(
            &db,
            "UPDATE mesh_peers SET bound_envelopes = 1 WHERE peer_id = ?1",
            &db::params!["x"],
        )
        .unwrap();
        assert!(!mark.contains("SCAN"), "{mark}");
    });
}

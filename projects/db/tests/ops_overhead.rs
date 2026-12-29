use db::{Db, Exec, sql};
use std::time::{Duration, Instant};

#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

const CALLS: u32 = 2_000;
const WARM_UP: u32 = 1_100;
const STATEMENT_CACHE_KEY_BYTES: u64 = 64;
const SYNC_BUDGET: Duration = Duration::from_micros(500);
const ASYNC_BUDGET: Duration = Duration::from_millis(2);

fn allocated() -> anyhow::Result<u64> {
    Ok(tikv_jemalloc_ctl::thread::allocatedp::read()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .get())
}

fn seeded(path: &std::path::Path) -> anyhow::Result<db::BlockingDb> {
    db::with_thread_db_path(path, || {
        let db = Db::process().blocking()?;
        db.write(
            sql!("CREATE TABLE IF NOT EXISTS bench_kv (k INTEGER PRIMARY KEY, v INTEGER NOT NULL)"),
            &[],
        )?;
        db.write(sql!("INSERT OR REPLACE INTO bench_kv VALUES (1, 42)"), &[])?;
        Ok(db)
    })
}

#[test]
fn a_blocking_query_allocates_only_its_statement_cache_key() {
    let dir = tempfile::tempdir().unwrap();
    let db = seeded(&dir.path().join("orca.db")).unwrap();
    let key = 1_i64;
    for _ in 0..WARM_UP {
        db.query_one::<(i64,)>(
            sql!("SELECT v FROM bench_kv WHERE k = ?1"),
            &db::params![key],
        )
        .unwrap();
    }
    let before = allocated().unwrap();
    let started = Instant::now();
    for _ in 0..CALLS {
        let (v,) = db
            .query_one::<(i64,)>(
                sql!("SELECT v FROM bench_kv WHERE k = ?1"),
                &db::params![key],
            )
            .unwrap();
        assert_eq!(v, 42);
    }
    let per_call = started.elapsed() / CALLS;
    let bytes = allocated().unwrap() - before;
    eprintln!(
        "db sync query_one: {per_call:?} per call, {bytes} bytes allocated over {CALLS} calls"
    );
    assert!(
        bytes <= STATEMENT_CACHE_KEY_BYTES * u64::from(CALLS),
        "the sync path allocated {bytes} bytes over {CALLS} calls, beyond the statement cache key"
    );
    assert!(per_call < SYNC_BUDGET, "sync overhead {per_call:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_async_query_stays_inside_its_overhead_budget() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    drop(seeded(&path).unwrap());
    db::with_db_path(path, async {
        let db = Db::process();
        for _ in 0..WARM_UP {
            db.query_one::<(i64,)>(
                sql!("SELECT v FROM bench_kv WHERE k = ?1"),
                &db::params![1_i64],
            )
            .await
            .unwrap();
        }
        let started = Instant::now();
        for _ in 0..CALLS {
            db.query_one::<(i64,)>(
                sql!("SELECT v FROM bench_kv WHERE k = ?1"),
                &db::params![1_i64],
            )
            .await
            .unwrap();
        }
        let per_call = started.elapsed() / CALLS;
        eprintln!("db async query_one: {per_call:?} per call");
        assert!(per_call < ASYNC_BUDGET, "async overhead {per_call:?}");
    })
    .await;
}

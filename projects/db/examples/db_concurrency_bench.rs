use anyhow::{Result, anyhow};
use db::pool::Db;
use std::io::Write as _;
use std::time::{Duration, Instant};

const SEED_ROWS: i64 = 40_000;
const READS_PER_THREAD: usize = 40;

fn emit(line: &str) -> Result<()> {
    writeln!(std::io::stdout().lock(), "{line}")?;
    Ok(())
}

fn seed(db: &Db) -> Result<()> {
    db.write(|c| {
        c.execute_batch(
            "DROP TABLE IF EXISTS bench_scan;
             CREATE TABLE bench_scan (k INTEGER PRIMARY KEY, v INTEGER NOT NULL);
             BEGIN;",
        )?;
        {
            let mut stmt = c.prepare("INSERT INTO bench_scan (k, v) VALUES (?1, ?2)")?;
            for k in 0..SEED_ROWS {
                stmt.execute(rusqlite::params![k, k * 7 % 101])?;
            }
        }
        c.execute_batch("COMMIT;")?;
        Ok(())
    })
}

fn one_read(conn: &rusqlite::Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(v), 0) FROM bench_scan WHERE v > 0",
        [],
        |r| r.get(0),
    )?)
}

#[derive(Clone, Copy)]
enum Route {
    Writer,
    Readers,
}

struct RunStats {
    wall: Duration,
    p50: Duration,
    p95: Duration,
    max: Duration,
}

fn percentile(sorted: &[Duration], percent: usize) -> Duration {
    let last = sorted.len().saturating_sub(1);
    let idx = (sorted.len() * percent / 100).min(last);
    sorted.get(idx).copied().unwrap_or_default()
}

fn timed_reads(db: &Db, route: Route) -> Result<Vec<Duration>> {
    let mut lat = Vec::with_capacity(READS_PER_THREAD);
    for _ in 0..READS_PER_THREAD {
        let t = Instant::now();
        let n = match route {
            Route::Writer => db.write(one_read)?,
            Route::Readers => db.read(one_read)?,
        };
        std::hint::black_box(n);
        lat.push(t.elapsed());
    }
    Ok(lat)
}

fn run(db: &Db, threads: usize, route: Route) -> Result<RunStats> {
    let start = Instant::now();
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let db = db.clone();
            std::thread::spawn(move || timed_reads(&db, route))
        })
        .collect();
    let mut all = Vec::with_capacity(threads * READS_PER_THREAD);
    for h in handles {
        all.extend(h.join().map_err(|_| anyhow!("bench thread panicked"))??);
    }
    let wall = start.elapsed();
    all.sort_unstable();
    Ok(RunStats {
        wall,
        p50: percentile(&all, 50),
        p95: percentile(&all, 95),
        max: all.last().copied().unwrap_or_default(),
    })
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn main() -> Result<()> {
    let env = contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool)?;
    let db = Db::init_process()?;
    seed(&db)?;

    emit(&format!(
        "orca-db concurrency bench — {SEED_ROWS} rows, {READS_PER_THREAD} reads/thread\n\
         path={}\n",
        env.db_path
            .map_or_else(|| "<default>".into(), |p| p.display().to_string())
    ))?;
    emit(&format!(
        "{:>8} | {:<7} | {:>10} {:>9} {:>9} {:>9}",
        "threads", "route", "wall_ms", "p50_ms", "p95_ms", "max_ms"
    ))?;
    emit(&"-".repeat(64))?;

    for &n in &[1usize, 10, 50, 100, 200] {
        for (label, route) in [("writer", Route::Writer), ("readers", Route::Readers)] {
            let stats = run(&db, n, route)?;
            emit(&format!(
                "{n:>8} | {label:<7} | {:>10.1} {:>9.2} {:>9.2} {:>9.2}",
                ms(stats.wall),
                ms(stats.p50),
                ms(stats.p95),
                ms(stats.max)
            ))?;
        }
    }
    Ok(())
}

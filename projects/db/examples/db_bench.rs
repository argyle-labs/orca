use anyhow::{Result, ensure};
use rusqlite::Connection;
use std::io::Write as _;
use std::time::{Duration, Instant};

type Setup = fn(&Connection) -> Result<()>;

struct Bench {
    name: &'static str,
    iters: u32,
    setup: Option<Setup>,
    transactional: bool,
    work: fn(&Connection, u32) -> Result<()>,
}

fn emit(line: &str) -> Result<()> {
    writeln!(std::io::stdout().lock(), "{line}")?;
    Ok(())
}

fn open_fresh(_: &Connection, _: u32) -> Result<()> {
    let tmp = tempfile::NamedTempFile::new()?;
    drop(db::open_unencrypted(tmp.path())?);
    Ok(())
}

fn create_kv(c: &Connection) -> Result<()> {
    c.execute_batch(
        "DROP TABLE IF EXISTS bench_kv;
         CREATE TABLE bench_kv (k INTEGER PRIMARY KEY, v TEXT NOT NULL);",
    )?;
    Ok(())
}

fn insert_kv(c: &Connection, i: u32) -> Result<()> {
    c.execute(
        "INSERT INTO bench_kv (k, v) VALUES (?1, ?2)",
        rusqlite::params![i, format!("value-{i}")],
    )?;
    Ok(())
}

fn create_kv2(c: &Connection) -> Result<()> {
    c.execute_batch(
        "DROP TABLE IF EXISTS bench_kv2;
         CREATE TABLE bench_kv2 (k INTEGER PRIMARY KEY, v TEXT NOT NULL);",
    )?;
    Ok(())
}

fn insert_kv2(c: &Connection, i: u32) -> Result<()> {
    c.execute(
        "INSERT INTO bench_kv2 (k, v) VALUES (?1, ?2)",
        rusqlite::params![i, format!("value-{i}")],
    )?;
    Ok(())
}

fn seed_pk(c: &Connection) -> Result<()> {
    c.execute_batch(
        "DROP TABLE IF EXISTS bench_pk;
         CREATE TABLE bench_pk (k INTEGER PRIMARY KEY, v TEXT NOT NULL);
         BEGIN;",
    )?;
    for i in 0..10_000 {
        c.execute(
            "INSERT INTO bench_pk (k, v) VALUES (?1, ?2)",
            rusqlite::params![i, format!("value-{i}")],
        )?;
    }
    c.execute_batch("COMMIT;")?;
    Ok(())
}

fn select_pk(c: &Connection, i: u32) -> Result<()> {
    let k = i64::from(i) % 10_000;
    let _v: String = c.query_row("SELECT v FROM bench_pk WHERE k = ?1", [k], |r| r.get(0))?;
    Ok(())
}

fn scan_pk(c: &Connection, _: u32) -> Result<()> {
    let mut stmt = c.prepare_cached("SELECT k, v FROM bench_pk LIMIT 1000")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut n = 0;
    for r in rows {
        drop(r?);
        n += 1;
    }
    ensure!(n == 1000, "expected 1000 rows, scanned {n}");
    Ok(())
}

fn seed_json(c: &Connection) -> Result<()> {
    c.execute_batch(
        "DROP TABLE IF EXISTS bench_json;
         CREATE TABLE bench_json (k INTEGER PRIMARY KEY, j TEXT NOT NULL);
         BEGIN;",
    )?;
    for i in 0..1000 {
        let j = format!(r#"{{"id":{i},"name":"name-{i}","tags":[1,2,3]}}"#);
        c.execute(
            "INSERT INTO bench_json (k, j) VALUES (?1, ?2)",
            rusqlite::params![i, j],
        )?;
    }
    c.execute_batch("COMMIT;")?;
    Ok(())
}

fn extract_json(c: &Connection, _: u32) -> Result<()> {
    let mut stmt =
        c.prepare_cached("SELECT json_extract(j, '$.name') FROM bench_json LIMIT 1000")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut n = 0;
    for r in rows {
        drop(r?);
        n += 1;
    }
    ensure!(n == 1000, "expected 1000 rows, extracted {n}");
    Ok(())
}

const BENCHES: &[Bench] = &[
    Bench {
        name: "open + apply pragmas",
        iters: 50,
        transactional: false,
        setup: None,
        work: open_fresh,
    },
    Bench {
        name: "single insert (autocommit, fsync per row)",
        iters: 1_000,
        transactional: false,
        setup: Some(create_kv),
        work: insert_kv,
    },
    Bench {
        name: "single insert (batched in one tx)",
        iters: 50_000,
        transactional: true,
        setup: Some(create_kv2),
        work: insert_kv2,
    },
    Bench {
        name: "select by primary key",
        iters: 50_000,
        transactional: false,
        setup: Some(seed_pk),
        work: select_pk,
    },
    Bench {
        name: "scan 1000 rows",
        iters: 200,
        transactional: false,
        setup: None,
        work: scan_pk,
    },
    Bench {
        name: "json_extract on 1000 rows",
        iters: 200,
        transactional: false,
        setup: Some(seed_json),
        work: extract_json,
    },
];

fn measure(b: &Bench, shared: &Connection) -> Result<Vec<Duration>> {
    if let Some(setup) = b.setup {
        setup(shared)?;
    }
    if b.transactional {
        shared.execute_batch("BEGIN;")?;
    }
    let warmup = (b.iters / 20).max(1);
    for i in 0..warmup {
        (b.work)(shared, i)?;
    }
    let mut samples = Vec::with_capacity(usize::try_from(b.iters)?);
    for i in 0..b.iters {
        let t = Instant::now();
        (b.work)(shared, i + warmup)?;
        samples.push(t.elapsed());
    }
    if b.transactional {
        shared.execute_batch("COMMIT;")?;
    }
    Ok(samples)
}

fn main() -> Result<()> {
    let tmp = tempfile::NamedTempFile::new()?;
    let shared = db::open_unencrypted(tmp.path())?;

    emit("")?;
    emit("orca-db bench — release profile")?;
    emit(&format!(
        "{:42}  {:>8}  {:>10}  {:>10}  {:>10}  {:>10}",
        "workload", "iters", "p50 (µs)", "p95 (µs)", "p99 (µs)", "ops/sec"
    ))?;
    emit(&"─".repeat(99))?;

    for b in BENCHES {
        let mut samples = measure(b, &shared)?;
        report(b.name, b.iters, &mut samples)?;
    }
    drop(shared);
    Ok(())
}

fn percentile_micros(sorted: &[Duration], percent: usize) -> u128 {
    let last = sorted.len().saturating_sub(1);
    let idx = (sorted.len() * percent / 100).min(last);
    sorted.get(idx).map_or(0, Duration::as_micros)
}

fn report(name: &str, iters: u32, samples: &mut [Duration]) -> Result<()> {
    samples.sort_unstable();
    let total: Duration = samples.iter().sum();
    let ops_per_sec = f64::from(iters) / total.as_secs_f64();
    emit(&format!(
        "{:42}  {:>8}  {:>10}  {:>10}  {:>10}  {:>10.0}",
        name,
        iters,
        percentile_micros(samples, 50),
        percentile_micros(samples, 95),
        percentile_micros(samples, 99),
        ops_per_sec,
    ))
}

pub mod action_items;
pub mod approvals;
pub mod cache;
pub mod config_store;
// `docker` runtime registry now lives in the docker plugin via
// `plugin_toolkit::endpoint_resource!` (docker.{list,detail,create,update,
// delete}) — the daemon owns the table through the SchemaFragment inventory.
// `dockge` endpoint registry now lives in the dockge plugin via
// `plugin_toolkit::endpoint_resource!` — that macro emits the row
// struct, the CRUD module, and a SchemaFragment registration.
pub mod endpoints_replication;
pub mod feature_flags;
pub mod host_addressing;
// `home_assistant` endpoint registry now lives in the homeassistant plugin via
// `plugin_toolkit::endpoint_resource!` — that macro emits the row
// struct, the CRUD module, and a SchemaFragment registration.
pub mod maintenance;
pub mod metrics;
pub mod models;
// `ntfy` endpoint registry now lives in the ntfy plugin via
// `plugin_toolkit::endpoint_resource!`.
pub mod mesh;
pub mod openapi_specs;
#[cfg(feature = "http")]
pub mod openapi_specs_registry;
/// Resolves plugin credentials, including over HTTP. Gated by `http` for the
/// same reason as [`openapi_specs_registry`].
#[cfg(feature = "http")]
pub mod plugin_creds;
pub mod plugin_data;
pub mod plugin_db_policy;
pub mod plugin_installs;
#[cfg(feature = "config")]
pub mod plugin_manifest;
pub mod plugin_tables;
pub mod plugin_tools;
pub mod plugin_types;
pub mod plugins;
pub mod pool;
pub mod reachability;
pub mod replicate;
pub mod replicate_engine;
pub mod replication_ops;
pub mod schema_fragments;
pub mod service_endpoints;

mod cron_dow;
pub mod ports;
// `proxmox` endpoint registry now lives in the proxmox plugin via
// `plugin_toolkit::endpoint_resource!`.
pub mod schedule_owners;
pub mod scheduler_runs;
pub mod schema_databases;
pub mod settings;
#[cfg(feature = "config")]
pub mod startup;
pub mod tool_mappings;
pub mod user_two_factor;

use anyhow::{Context, Result};
use contract::config::APP_DB_FILE;
use rusqlite::Connection;

// Re-export so downstream native crates can name `db::Connection` without
// taking a direct rusqlite dep.
pub use rusqlite::Connection as Conn;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

/// Tracks which DB paths have already had `apply_schema` + `run_pending_migrations`
/// run in this process. Subsequent opens of the same path skip both — the schema
/// only needs to be ensured once per process lifetime, and re-running on every
/// open is a hot-path cost (CREATE TABLE IF NOT EXISTS × ~30 tables + a
/// `user_version` probe) that adds up fast in long-running services like
/// `mcp-serve`, where every tool dispatch opens a connection.
static SCHEMA_INITIALIZED: Mutex<Option<HashSet<std::path::PathBuf>>> = Mutex::new(None);

static SCHEMA_INIT_LOCK: Mutex<()> = Mutex::new(());

fn ensure_schema_once(conn: &Connection, path: &Path) -> Result<()> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let _init = SCHEMA_INIT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if SCHEMA_INITIALIZED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|done| done.contains(&canonical))
    {
        return Ok(());
    }
    apply_schema(conn)?;
    run_pending_migrations(conn)?;
    SCHEMA_INITIALIZED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(HashSet::new)
        .insert(canonical);
    Ok(())
}

/// Forget the process-wide schema-initialized cache. Used by tests that need to
/// re-run schema setup on a fresh DB path.
#[doc(hidden)]
pub fn reset_schema_init_cache() {
    if let Ok(mut guard) = SCHEMA_INITIALIZED.lock() {
        *guard = None;
    }
}

pub(crate) fn to_json_arr<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

pub(crate) fn to_json_obj<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "{}".into())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PluginSearchTool {
    pub tool: String,
    #[serde(default = "default_search_arg")]
    pub arg: String,
    pub root: String,
}

fn default_search_arg() -> String {
    "query".to_owned()
}

const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn apply_tuning_pragmas(conn: &Connection) -> Result<()> {
    // Durability (journal_mode + synchronous) is chosen by the test-speed switch:
    // production is durable FULL+DELETE; fast test builds drop to OFF+MEMORY so
    // the suite's many temp-DB opens skip the per-commit fsync barrier. Release
    // builds always get the durable pair (see `fast_test_mode`).
    let durability = durability_pragmas(fast_test_mode());
    conn.execute_batch(&format!(
        // journal_mode=DELETE (rollback journal), NOT WAL. SQLCipher + WAL +
        // multiple connections in ONE process reliably short-reads the shared
        // wal-index (-shm) and fails with SQLITE_IOERR_SHORT_READ (522): every
        // fresh `open_default()` connection opened while the long-lived
        // `db::pool` connection is active floods 522s seconds after boot
        // (observed: 244 host_status_writer + 49 replicate errors in a few
        // seconds), while an external single-connection process reads the same
        // file fine. A rollback journal removes the -wal/-shm coordination
        // entirely and eliminates the whole failure class for every open path
        // at once. The daemon's real concurrency is low and `db::pool` already
        // serializes access behind a Mutex, so WAL bought nothing here but the
        // race.
        //
        // synchronous=FULL is the safe pairing for a rollback journal (NORMAL's
        // no-corruption-on-power-loss guarantee is WAL-specific); the db is a
        // few MB so the extra fsync cost is negligible.
        //
        // cache_size negative => kibibytes; -65536 = 64 MiB per-conn page cache.
        // mmap_size=0: memory-mapped I/O is DISABLED. SQLCipher decrypts every
        // page into the pager cache and cannot serve pages through the memory
        // map, so a non-zero mmap_size on the encrypted connection is a no-op at
        // best and a footgun at worst. (This is the only db we open; the
        // unencrypted test path is in-memory and ignores mmap regardless.)
        // temp_store=MEMORY keeps temp tables/indices off disk.
        //
        // busy_timeout is deliberately NOT set here: it must be active BEFORE
        // the key-verification read and the journal_mode pragma, both of which
        // take a lock. It is set right after Connection::open — see open() /
        // open_unencrypted() and the BUSY_TIMEOUT const.
        "
        {durability}
        PRAGMA foreign_keys      = ON;
        PRAGMA cache_size        = -65536;
        PRAGMA mmap_size         = 0;
        PRAGMA temp_store        = MEMORY;
        PRAGMA auto_vacuum       = INCREMENTAL;
        ",
    ))
    .context("failed to apply tuning pragmas")?;
    register_sql_functions(conn)?;
    Ok(())
}

fn register_sql_functions(conn: &Connection) -> Result<()> {
    conn.create_scalar_function(
        "uuidv7",
        0,
        rusqlite::functions::FunctionFlags::empty(),
        |_ctx| Ok(utils::id::new()),
    )
    .context("failed to register uuidv7() SQL function")?;
    cron_dow::register(conn).context("failed to register cron day-of-week SQL functions")?;
    Ok(())
}

fn fast_test_mode() -> bool {
    cfg!(debug_assertions) && utils::env::var_os("ORCA_TEST_FAST_KDF").is_some()
}

const fn durability_pragmas(fast: bool) -> &'static str {
    if fast {
        "PRAGMA journal_mode = MEMORY; PRAGMA synchronous = OFF;"
    } else {
        "PRAGMA journal_mode = DELETE; PRAGMA synchronous = FULL;"
    }
}

#[cfg(test)]
fn expected_open_journal_mode() -> &'static str {
    if fast_test_mode() { "memory" } else { "delete" }
}

const fn kdf_iter_value(fast: bool) -> u32 {
    if fast { 4000 } else { 64000 }
}

fn apply_cipher_pragmas(conn: &Connection) -> Result<()> {
    // kdf_iter=64000: PBKDF2 iterations dropped from default 256000.
    //   Cuts db-open latency by ~150 ms. Safe with our 256-bit random key
    //   (loaded from OS keychain) — KDF iterations only matter against
    //   weak passwords, and our key has 256 bits of entropy.
    //
    // Under ORCA_TEST_FAST_KDF (debug/test builds only — `cfg!(debug_assertions)`
    //   is false in release, so a shipped binary ignores the env entirely) drop
    //   to 4000 so the many DB opens in the test suite (amplified by coverage
    //   instrumentation) stop paying full PBKDF2 each time. Cost-only: same key,
    //   cipher, and on-disk format; all opens within a test run use the same
    //   value, and test DBs are ephemeral tempdirs never read by production.
    let kdf_iter = kdf_iter_value(fast_test_mode());
    // cipher_memory_security=OFF: skip per-page zero-on-free.
    //   ~5-15% faster reads. Tradeoff: plaintext db pages can linger in
    //   process heap until overwritten naturally. Acceptable given that
    //   the host process is already trusted with the encryption key.
    conn.execute_batch(&format!(
        "
        PRAGMA cipher_default_kdf_iter      = {kdf_iter};
        PRAGMA kdf_iter                     = {kdf_iter};
        PRAGMA cipher_memory_security       = OFF;
        "
    ))
    .context("failed to apply SQLCipher tuning pragmas")?;
    Ok(())
}

/// Turn a failed post-`PRAGMA key` probe into an error whose message reflects
/// the ACTUAL cause. A wrong key or non-database file surfaces as
/// `SQLITE_NOTADB (26)`; anything else — most importantly the I/O errors like
/// `SQLITE_IOERR_SHORT_READ (522)` seen under connection contention — is passed
/// through verbatim so it is not misdiagnosed as a key mismatch.
fn classify_key_check_error(e: rusqlite::Error) -> anyhow::Error {
    if let rusqlite::Error::SqliteFailure(err, _) = &e
        && err.code == rusqlite::ErrorCode::NotADatabase
    {
        return anyhow::Error::new(e)
            .context("database key rejected — key mismatch or non-database file");
    }
    anyhow::Error::new(e).context("failed to read database after applying key")
}

#[cfg(any(test, feature = "test-util"))]
thread_local! {
    static OPENS_ON_THIS_THREAD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "test-util"))]
#[must_use]
pub fn opens_on_this_thread() -> usize {
    OPENS_ON_THIS_THREAD.with(std::cell::Cell::get)
}

fn count_open() {
    #[cfg(any(test, feature = "test-util"))]
    OPENS_ON_THIS_THREAD.with(|n| n.set(n.get() + 1));
}

pub fn open_encrypted(path: &Path) -> Result<Connection> {
    open_encrypted_keyed(path, legacy_key_path().as_deref())
}

fn legacy_key_path() -> Option<std::path::PathBuf> {
    contract::config::state_dir()
        .ok()
        .map(|dir| dir.join(DB_KEY_FILE))
}

fn open_encrypted_keyed(path: &Path, legacy_key: Option<&Path>) -> Result<Connection> {
    count_open();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut conn = Connection::open(path).context("failed to open database")?;
    mesh::watch_roster_writes(&mut conn);

    // Set the busy timeout FIRST, before any statement that can take a lock.
    // Both the key-verification read (`PRAGMA user_version`, below) and
    // `PRAGMA journal_mode = DELETE` (in apply_tuning_pragmas) acquire a
    // database lock; without an active busy timeout they fail *instantly* with
    // SQLITE_BUSY the moment another connection holds a write lock. On a
    // that surfaced as a storm of "failed to read database after applying key:
    // database is locked" and "failed to apply tuning pragmas: database is
    // locked". busy_timeout is a connection-local setting that takes no lock to
    // set and does not affect SQLCipher key derivation, so it is safe here.
    conn.busy_timeout(BUSY_TIMEOUT)
        .context("failed to set busy_timeout")?;

    // Cipher tuning MUST come before PRAGMA key — kdf_iter and
    // cipher_memory_security affect how the key is processed.
    apply_cipher_pragmas(&conn)?;

    // Load or generate the 32-byte encryption key
    let key_hex = load_or_create_key(&db_key_path(path), legacy_key)?;
    // SQLCipher hex key syntax: x'...' — bypasses PBKDF2 and uses the raw key directly
    conn.execute_batch(&format!("PRAGMA key = \"x'{key_hex}'\";"))
        .context("failed to apply SQLCipher key")?;

    // Verify the key works (SQLCipher returns an error on wrong key when first
    // accessing data). Distinguish a genuine key/format rejection from an I/O
    // error (e.g. SQLITE_IOERR_SHORT_READ 522): masking every failure as
    // "key rejected" sent live debugging down the wrong path for hours.
    if let Err(e) = conn.execute_batch("PRAGMA user_version;") {
        return Err(classify_key_check_error(e));
    }

    apply_tuning_pragmas(&conn)?;

    Ok(conn)
}

pub fn open(path: &Path) -> Result<Connection> {
    let conn = open_encrypted(path)?;
    ensure_schema_once(&conn, path)?;
    Ok(conn)
}

// Task-local DB path override — flows with the tokio task tree, surviving
// `.await` points, `tokio::spawn`, and worker-thread moves alike. This is
// the primary, robust override mechanism. Use `with_db_path(path, fut)` to
// scope a future.
//
// Why task_local and not thread_local: handlers in axum can await mid-request,
// and the multi-threaded runtime is free to resume them on a different worker.
// A thread_local set on the test thread is invisible there → silent fallback
// to `~/.orca/orca.db`, which on a clean machine doesn't exist → 500s.
tokio::task_local! {
    static TASK_DB_PATH: std::path::PathBuf;
}

// Legacy thread-local override — kept as a fallback for tests written before
// the task-local existed. New code should use `with_db_path`. Removal is
// blocked on migrating ~20 call sites in tests/plugin_host.rs.
thread_local! {
    static THREAD_DB_PATH: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

pub fn with_db_path<F>(
    path: std::path::PathBuf,
    fut: F,
) -> tokio::task::futures::TaskLocalFuture<std::path::PathBuf, F>
where
    F: Future,
{
    TASK_DB_PATH.scope(path, fut)
}

/// Snapshot the active task-local DB path override, if any.
///
/// `tokio::task_local!` does NOT propagate into `spawn_blocking` closures — they
/// run outside the task tree. The async DB wrappers (`Db::read_async` /
/// `write_async`) snapshot the override on the async side (where the task-local
/// is in scope) and re-establish it as a thread-local on the blocking thread, so
/// a per-call connection opened inside `spawn_blocking` still honors the override
/// instead of silently falling back to the production `~/.orca/orca.db`.
#[must_use]
pub fn task_db_path_snapshot() -> Option<std::path::PathBuf> {
    TASK_DB_PATH.try_with(Clone::clone).ok()
}

/// Snapshot the active DB-path override (task-local, else thread-local) so
/// work moved onto another thread can reopen the same database.
#[must_use]
pub fn db_path_override_snapshot() -> Option<std::path::PathBuf> {
    task_db_path_snapshot().or_else(|| {
        THREAD_DB_PATH
            .with(|p| p.borrow().clone())
            .map(std::path::PathBuf::from)
    })
}

/// Legacy: set a per-thread DB path override. Prefer `with_db_path` — this
/// breaks the moment a handler awaits and resumes on another worker thread.
pub fn set_thread_db_path(path: Option<&str>) {
    THREAD_DB_PATH.with(|p| *p.borrow_mut() = path.map(str::to_owned));
}

pub fn with_fragment_db<R>(path: &Path, f: impl FnOnce() -> R) -> Result<R> {
    with_thread_db_path(path, || {
        let conn = open_default()?;
        schema_fragments::apply_fragments(&conn)?;
        drop(conn);
        Ok(f())
    })
}

pub fn with_thread_db_path<F, R>(path: &Path, f: F) -> R
where
    F: FnOnce() -> R,
{
    struct Guard(Option<String>);
    impl Drop for Guard {
        fn drop(&mut self) {
            THREAD_DB_PATH.with(|p| *p.borrow_mut() = self.0.take());
        }
    }
    let prev = THREAD_DB_PATH.with(|p| p.borrow().clone());
    THREAD_DB_PATH.with(|p| *p.borrow_mut() = Some(path.to_string_lossy().into_owned()));
    let _guard = Guard(prev);
    f()
}

/// Open orca database using the default path (`~/.orca/orca.db`).
///
/// Resolution order:
///   1. Task-local override set by `with_db_path` (preferred — async-safe).
///   2. Thread-local override set by `set_thread_db_path` (legacy fallback).
///   3. `ORCA_DB_PATH` env var (CI / scripts).
///   4. `~/.orca/orca.db` (encrypted, production).
pub fn open_default() -> Result<Connection> {
    open_default_from(utils::env::var("ORCA_DB_PATH"))
}

pub fn open_default_from(env_db_path: Option<String>) -> Result<Connection> {
    if let Some(path) = unencrypted_override(env_db_path) {
        refuse_live_db(&path, live_db_allowed())?;
        return open_unencrypted(&path);
    }
    let path = contract::config::state_dir()?.join(APP_DB_FILE);
    refuse_live_db(&path, live_db_allowed())?;
    open(&path)
}

fn unencrypted_override(env_db_path: Option<String>) -> Option<std::path::PathBuf> {
    db_path_override_snapshot().or_else(|| env_db_path.map(std::path::PathBuf::from))
}

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

pub fn default_db_path() -> Result<std::path::PathBuf> {
    default_db_path_from(utils::env::var("ORCA_DB_PATH"))
}

pub fn default_db_path_from(env_db_path: Option<String>) -> Result<std::path::PathBuf> {
    if let Some(path) = unencrypted_override(env_db_path) {
        return Ok(path);
    }
    Ok(contract::config::state_dir()?.join(APP_DB_FILE))
}

static LIVE_DB_ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn allow_live_db() {
    LIVE_DB_ALLOWED.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn live_db_allowed() -> bool {
    LIVE_DB_ALLOWED.load(std::sync::atomic::Ordering::Relaxed)
}

fn refuse_live_db(path: &Path, live_allowed: bool) -> Result<()> {
    if !live_allowed && !is_under_temp_dir(path) {
        anyhow::bail!(
            "db::open_default resolved {} outside the temp dir in a process that never called \
             db::allow_live_db: refusing a live orca.db — a shipped binary that opens the db \
             must call db::allow_live_db at startup; tests use db::with_db_path / \
             with_thread_db_path, or a temp ORCA_HOME / ORCA_DB_PATH",
            path.display()
        );
    }
    Ok(())
}

fn is_under_temp_dir(path: &Path) -> bool {
    let temp = std::env::temp_dir();
    let canonical_temp = std::fs::canonicalize(&temp).unwrap_or(temp);
    canonicalize_existing_prefix(path).starts_with(&canonical_temp)
}

fn canonicalize_existing_prefix(path: &Path) -> std::path::PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let canonical = std::fs::canonicalize(ancestor).ok()?;
            let rest = path.strip_prefix(ancestor).ok()?;
            Some(canonical.join(rest))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

pub fn ensure_rollback_journal() -> Result<()> {
    let conn = open_default()?;
    // Flush any pending WAL into the main db, then convert. `query_row` reads the
    // mode the pragma returns so we can verify the conversion actually took.
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").ok();
    let mode: String = conn
        .query_row("PRAGMA journal_mode = DELETE;", [], |r| r.get(0))
        .context("convert journal_mode to DELETE")?;
    if !mode.eq_ignore_ascii_case("delete") {
        anyhow::bail!(
            "journal_mode is still {mode:?} after DELETE conversion — the db was \
             already open by another connection; ensure_rollback_journal must run \
             before the pool and any background task opens the db"
        );
    }
    Ok(())
}

pub fn open_unencrypted(path: &Path) -> Result<Connection> {
    count_open();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut conn = Connection::open(path).context("failed to open unencrypted database")?;
    mesh::watch_roster_writes(&mut conn);
    // Match open(): busy timeout before any lock-taking pragma. See open().
    conn.busy_timeout(BUSY_TIMEOUT)
        .context("failed to set busy_timeout")?;
    apply_tuning_pragmas(&conn)?;
    ensure_schema_once(&conn, path)?;
    Ok(conn)
}

// ── Migrations ───────────────────────────────────────────────────────────────

/// Direction to migrate: one step up or one step down.
#[derive(Debug, Clone, Copy)]
pub enum MigrateDirection {
    Up,
    Down,
}

/// One discovered migration on disk — a pair of `.up.sql` / `.down.sql` files
/// in `projects/db/migrations/`, embedded into the binary via `include_dir!`.
///
/// File naming: `<14-digit-YYYYMMDDHHMMSS>__<slug>.up.sql` (+ `.down.sql`).
/// Slugs are descriptive; the timestamp is the canonical ordering key and
/// the value stored in `schema_migrations.version`.
#[derive(Debug, Clone)]
struct Migration {
    version: i64,
    slug: String,
    up: String,
    down: Option<String>,
}

static MIGRATION_DIR: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/migrations");

/// Walk the embedded `migrations/` directory and produce sorted Migration
/// entries. Cheap — called once per process via `discover_migrations()`.
fn discover_migrations_inner() -> Vec<Migration> {
    use std::collections::HashMap;
    // Group files by `<version>__<slug>` stem; each may contribute .up.sql
    // and/or .down.sql.
    let mut groups: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    for f in MIGRATION_DIR.files() {
        let name = f.path().file_name().and_then(|s| s.to_str()).unwrap_or("");
        let (stem, kind) = if let Some(s) = name.strip_suffix(".up.sql") {
            (s.to_owned(), "up")
        } else if let Some(s) = name.strip_suffix(".down.sql") {
            (s.to_owned(), "down")
        } else {
            continue;
        };
        let body = f.contents_utf8().map(str::to_owned).unwrap_or_default();
        let entry = groups.entry(stem).or_insert((None, None));
        match kind {
            "up" => entry.0 = Some(body),
            "down" => entry.1 = Some(body),
            _ => {}
        }
    }

    let mut out: Vec<Migration> = groups
        .into_iter()
        .filter_map(|(stem, (up, down))| {
            // Stem format: `<14-digit-ts>__<slug>`. The version is the
            // numeric timestamp; the slug is everything after `__`.
            let (ts, slug) = stem.split_once("__")?;
            let version: i64 = ts.parse().ok()?;
            Some(Migration {
                version,
                slug: slug.to_owned(),
                up: up?,
                down,
            })
        })
        .collect();
    out.sort_by_key(|m| m.version);
    out
}

fn discover_migrations() -> &'static [Migration] {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Vec<Migration>> = OnceLock::new();
    CACHE.get_or_init(discover_migrations_inner)
}

fn ensure_migrations_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version    INTEGER PRIMARY KEY,
            slug       TEXT NOT NULL,
            applied_at INTEGER NOT NULL
        );",
    )?;
    // One-time bootstrap from legacy user_version. user_version=0 on fresh
    // DBs (no bootstrap row needed); >0 means we're upgrading from the
    // squash-baseline regime and have to stamp the table to skip v1..v26.
    let already_seeded: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 0)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    let legacy: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap_or(0);
    if !already_seeded && legacy > 0 {
        let now = utils::time::now().unix_seconds();
        conn.execute(
            "INSERT INTO schema_migrations (version, slug, applied_at) VALUES (0, ?1, ?2)",
            rusqlite::params![format!("baseline_user_version_{legacy}"), now],
        )?;
        // Zero out the legacy pragma so we don't re-bootstrap on next open.
        conn.execute_batch("PRAGMA user_version = 0;")?;
    }
    Ok(())
}

/// Highest applied migration version, or 0 if none have been applied.
pub fn schema_version(conn: &Connection) -> Result<i64> {
    ensure_migrations_table(conn)?;
    let v: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok(v)
}

/// Total number of migrations defined on disk (applied + pending combined).
#[must_use]
pub fn migration_count() -> usize {
    discover_migrations().len()
}

/// Number of migrations recorded as applied (excludes the synthetic
/// baseline row at version=0).
pub fn applied_count(conn: &Connection) -> Result<u32> {
    ensure_migrations_table(conn)?;
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version > 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok(u32::try_from(n.max(0)).unwrap_or(u32::MAX))
}

/// Run pending up-migrations automatically after `apply_schema`. Idempotent.
fn run_pending_migrations(conn: &Connection) -> Result<()> {
    migrate(conn, MigrateDirection::Up, usize::MAX)?;
    converge_mesh_self_tier(conn)?;
    Ok(())
}

const LEGACY_TIER_COLUMN: &str = "self_secure";

fn converge_mesh_self_tier(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("DROP TABLE IF EXISTS mesh_self_tier;")?;
    if schema_fragments::column_exists(&tx, "mesh_self", LEGACY_TIER_COLUMN)? {
        tx.execute_batch(&format!(
            "CREATE TABLE mesh_self_tier (
                 id                       INTEGER PRIMARY KEY CHECK (id = 1),
                 secure                   INTEGER NOT NULL DEFAULT 0,
                 mesh_id                  TEXT,
                 ca_previous_expires_at   INTEGER,
                 set_at                   INTEGER NOT NULL
             );
             INSERT INTO mesh_self_tier (id, secure, mesh_id, ca_previous_expires_at, set_at)
                 SELECT id, {LEGACY_TIER_COLUMN}, mesh_id, ca_previous_expires_at, set_at
                 FROM mesh_self;
             DROP TABLE mesh_self;
             ALTER TABLE mesh_self_tier RENAME TO mesh_self;"
        ))?;
    }
    tx.commit()?;
    Ok(())
}

/// Marker a migration puts on its first line to declare that a missing source
/// table means "already in the target state", not a failure.
const TOLERATE_MISSING_TABLE: &str = "orca:tolerate-missing-table";

/// Does this migration opt into tolerating `no such table`?
///
/// Needed by rename migrations once the BASELINE creates the target name: on a
/// fresh database `apply_schema` has already produced the final schema, so
/// there is nothing to rename and the rename must be a no-op — while on an
/// existing database the same statements do the real work.
///
/// Opt-in, never global: `no such table` is a genuine error in every other
/// migration, and silently swallowing it fleet-wide would turn a broken
/// migration into a silently skipped one.
fn tolerates_missing_table(sql: &str) -> bool {
    declares(sql, TOLERATE_MISSING_TABLE)
}

const TOLERATE_EXISTING: &str = "orca:tolerate-existing";

fn tolerates_existing(sql: &str) -> bool {
    declares(sql, TOLERATE_EXISTING)
}

fn declares(sql: &str, marker: &str) -> bool {
    sql.lines()
        .take_while(|l| l.trim_start().starts_with("--") || l.trim().is_empty())
        .any(|l| l.contains(marker))
}

/// Apply or revert migrations.
///
/// - `Up` with `steps = usize::MAX` runs all pending migrations (startup default).
/// - `Up` with `steps = 1` applies the next pending migration.
/// - `Down` with `steps = 1` reverts the most recently applied migration.
///
/// Returns the new schema version.
pub fn migrate(conn: &Connection, direction: MigrateDirection, steps: usize) -> Result<i64> {
    // `uuidv7()` (used by backfill migrations) is registered on every connection
    // in `apply_tuning_pragmas`. Re-register defensively in case a caller drove
    // `migrate` on a bare connection that skipped the standard open path.
    register_sql_functions(conn)?;
    ensure_migrations_table(conn)?;

    let applied: HashSet<i64> = {
        let mut stmt = conn.prepare("SELECT version FROM schema_migrations")?;
        let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
        rows.filter_map(std::result::Result::ok).collect()
    };

    let all = discover_migrations();

    match direction {
        MigrateDirection::Up => {
            let pending: Vec<&Migration> = all
                .iter()
                .filter(|m| !applied.contains(&m.version))
                .take(steps)
                .collect();

            if pending.is_empty() {
                tracing::trace!("nothing to migrate");
            }

            for m in pending {
                let record = |c: &Connection| {
                    c.execute(
                        "INSERT INTO schema_migrations (version, slug, applied_at) VALUES (?1, ?2, ?3)",
                        rusqlite::params![m.version, m.slug, utils::time::now().unix_seconds()],
                    )
                    .map(drop)
                };
                let tolerance = Tolerance::declared_by(&m.up).map_err(|refusal| {
                    anyhow::anyhow!("migration {} ({}) {refusal}", m.version, m.slug)
                })?;
                if let Err(e) = execute_atomically(conn, &m.up, tolerance, record) {
                    let nothing_to_rename = tolerates_missing_table(&m.up)
                        && e.to_string().to_lowercase().contains("no such table");
                    if !nothing_to_rename {
                        return Err(anyhow::anyhow!(
                            "migration {} ({}) failed: {e}",
                            m.version,
                            m.slug
                        ));
                    }
                    record(conn)?;
                }
                tracing::info!("migration applied: {} {}", m.version, m.slug);
            }
        }

        MigrateDirection::Down => {
            // Roll back the most-recently-applied versions first. Skip the
            // synthetic baseline row at version=0 — it represents the
            // pre-migration-system schema and isn't reversible.
            let mut applied_sorted: Vec<i64> = applied.iter().copied().filter(|v| *v > 0).collect();
            applied_sorted.sort_unstable();
            applied_sorted.reverse();

            for v in applied_sorted.into_iter().take(steps) {
                let Some(m) = all.iter().find(|m| m.version == v) else {
                    // Clearing the row here would leave the ledger claiming a
                    // schema this binary cannot produce: the tables keep whatever
                    // the newer binary did to them while `db.detail` reports the
                    // older version. Refuse, and name the binary that can revert it.
                    anyhow::bail!(
                        "migration {v} was applied by a newer orca than this one, which carries \
                         no down step for it. Revert it with a binary that has {v}, or upgrade \
                         this one — clearing the tracking row would make the reported schema \
                         version disagree with the tables."
                    );
                };
                let forget = |c: &Connection| {
                    c.execute(
                        "DELETE FROM schema_migrations WHERE version = ?1",
                        rusqlite::params![m.version],
                    )
                    .map(drop)
                };
                if let Some(sql) = &m.down {
                    execute_atomically(conn, sql, Tolerance::None, forget)?;
                    tracing::info!("migration reverted: {} {}", m.version, m.slug);
                } else {
                    tracing::warn!(
                        "{} {}: no down migration — clearing tracking row only",
                        m.version,
                        m.slug
                    );
                    forget(conn)?;
                }
            }
        }
    }

    schema_version(conn)
}

const TRANSACTION_CONTROL: &[&str] = &[
    "BEGIN",
    "BEGIN TRANSACTION",
    "BEGIN DEFERRED",
    "BEGIN DEFERRED TRANSACTION",
    "BEGIN IMMEDIATE",
    "BEGIN IMMEDIATE TRANSACTION",
    "BEGIN EXCLUSIVE",
    "BEGIN EXCLUSIVE TRANSACTION",
    "COMMIT",
    "COMMIT TRANSACTION",
    "END TRANSACTION",
];

fn manages_its_own_transaction(sql: &str) -> bool {
    sql.lines()
        .filter_map(|line| line.trim().strip_suffix(';'))
        .map(|statement| statement.trim().to_ascii_uppercase())
        .any(|statement| TRANSACTION_CONTROL.contains(&statement.as_str()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tolerance {
    None,
    ExistingObjects,
}

impl Tolerance {
    fn declared_by(sql: &str) -> std::result::Result<Self, &'static str> {
        if !tolerates_existing(sql) {
            return Ok(Self::None);
        }
        if manages_its_own_transaction(sql) || sql.to_ascii_uppercase().contains("TRIGGER") {
            return Err(
                "declares orca:tolerate-existing but runs its own transaction or a trigger, which cannot be applied statement by statement",
            );
        }
        if !statements(sql)
            .iter()
            .any(|statement| creates_one_object(statement))
        {
            return Err("declares orca:tolerate-existing but creates no table, index or column");
        }
        Ok(Self::ExistingObjects)
    }

    fn excuses(self, statement: &str, error: &rusqlite::Error) -> bool {
        let msg = error.to_string().to_lowercase();
        self == Self::ExistingObjects
            && creates_one_object(statement)
            && (msg.contains("duplicate column") || msg.contains("already exists"))
    }
}

fn statements(sql: &str) -> Vec<String> {
    sql.lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
        .split(';')
        .map(str::trim)
        .filter(|statement| !statement.is_empty())
        .map(str::to_owned)
        .collect()
}

fn creates_one_object(statement: &str) -> bool {
    let upper = statement.to_ascii_uppercase();
    (upper.starts_with("ALTER TABLE") && upper.contains(" ADD COLUMN "))
        || upper.starts_with("CREATE TABLE")
        || upper.starts_with("CREATE INDEX")
        || upper.starts_with("CREATE UNIQUE INDEX")
}

fn run_statements(conn: &Connection, sql: &str, tolerance: Tolerance) -> rusqlite::Result<()> {
    if tolerance == Tolerance::None {
        return conn.execute_batch(sql);
    }
    for statement in statements(sql) {
        match conn.execute_batch(&statement) {
            Err(e) if tolerance.excuses(&statement, &e) => {
                tracing::info!(statement = %statement, "migration statement already applied");
            }
            other => other?,
        }
    }
    Ok(())
}

fn execute_atomically(
    conn: &Connection,
    sql: &str,
    tolerance: Tolerance,
    ledger: impl Fn(&Connection) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    if manages_its_own_transaction(sql) {
        conn.execute_batch(sql)?;
        return ledger(conn);
    }
    conn.execute_batch("SAVEPOINT migration_step")?;
    match run_statements(conn, sql, tolerance).and_then(|()| ledger(conn)) {
        Ok(()) => conn.execute_batch("RELEASE migration_step"),
        Err(e) => {
            conn.execute_batch("ROLLBACK TO migration_step; RELEASE migration_step")?;
            Err(e)
        }
    }
}

// ── Schema ───────────────────────────────────────────────────────────────────

fn apply_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(include_str!("schema_baseline.sql"))?;
    // Toolkit-emitted tables (endpoint_resource! and friends) register
    // their CREATE TABLE statements through inventory. Apply them after
    // the hand-coded schema so any cross-table FKs upstream still resolve.
    schema_fragments::apply_fragments(conn)?;
    // db owns no production `Replicated` entity of its own (the domain tables
    // that carried one — e.g. `users` — now live in their domain crates). Its
    // replication-engine tests exercise the real merge path against a
    // self-contained `replica_fixture` entity, so its table must exist on every
    // connection the test binary opens (including `open_default`/`with_db_path`,
    // not just `test_conn`). Never created in production.
    #[cfg(test)]
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS replica_fixture (
            id         TEXT PRIMARY KEY,
            name       TEXT NOT NULL,
            name_lower TEXT NOT NULL UNIQUE,
            payload    TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

// ── Key management ───────────────────────────────────────────────────────────

fn load_or_create_key(key_path: &Path, legacy_key: Option<&Path>) -> Result<String> {
    static KEY_LOCK: Mutex<()> = Mutex::new(());
    let _guard = KEY_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let legacy_key = legacy_key.filter(|legacy| !same_file(legacy, key_path));

    if let Some(key) = read_key_file(key_path)? {
        if let Some(legacy) = legacy_key
            && legacy.exists()
        {
            tracing::warn!(
                "db keys exist at both {} and {}; using {} and leaving {} untouched",
                key_path.display(),
                legacy.display(),
                key_path.display(),
                legacy.display()
            );
        }
        return Ok(key);
    }

    if let Some(legacy) = legacy_key
        && let Some(key) = adopt_legacy_key(legacy, key_path)?
    {
        return Ok(key);
    }

    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| anyhow::anyhow!("OS RNG failure generating db key: {e}"))?;
    let hex = hex::encode(bytes);

    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if publish_key(key_path, &hex)? {
        tracing::info!(
            "generated new DB encryption key at {} — back this up alongside orca.db",
            key_path.display()
        );
        Ok(hex)
    } else {
        read_key_file(key_path)?.context(".db_key created by a racing process but is unreadable")
    }
}

const DB_KEY_FILE: &str = ".db_key";

fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(x), Ok(y)) if x == y
        )
}

fn adopt_legacy_key(legacy: &Path, key_path: &Path) -> Result<Option<String>> {
    let Some(key) = read_key_file(legacy)? else {
        return Ok(None);
    };
    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::hard_link(legacy, key_path) {
        Ok(()) => {
            tracing::info!(
                "migrated db key from {} to {} (the old name is kept for databases still in the state dir)",
                legacy.display(),
                key_path.display()
            );
            Ok(Some(key))
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_key_file(key_path),
        Err(e) => Err(e).context("failed to migrate .db_key"),
    }
}

fn db_key_path(db_path: &Path) -> std::path::PathBuf {
    db_path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join(DB_KEY_FILE)
}

fn publish_key(key_path: &Path, hex: &str) -> Result<bool> {
    let staged = key_path.with_file_name(format!("{DB_KEY_FILE}.{}.tmp", utils::id::new()));
    write_private(&staged, hex)?;
    let published = std::fs::hard_link(&staged, key_path);
    if let Err(e) = std::fs::remove_file(&staged) {
        tracing::warn!("could not remove staged key {}: {e}", staged.display());
    }
    match published {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e).context("failed to publish .db_key"),
    }
}

fn write_private(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write as _;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).context("failed to stage .db_key")?;
    file.write_all(contents.as_bytes())
        .context("failed to write .db_key")?;
    file.sync_all().context("failed to sync .db_key")?;
    Ok(())
}

/// Read + validate the on-disk DB key. `Ok(None)` when the file is absent;
/// `Err` when present but corrupt — never silently regenerate, that would orphan
/// an existing encrypted orca.db.
fn read_key_file(key_path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(key_path) {
        Ok(raw) => {
            let key = raw.trim().to_owned();
            anyhow::ensure!(
                key.len() == 64 && key.chars().all(|c| c.is_ascii_hexdigit()),
                "{} is corrupt (expected 64 hex chars) — restore from backup",
                key_path.display()
            );
            Ok(Some(key))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => {
            Err(e).context("failed to read .db_key — restore from backup or run `orca db reset`")
        }
    }
}

// ── Learning progress ─────────────────────────────────────────────────────────

/// Retrieve the last saved learning page, if any.
pub fn get_learning_progress(conn: &Connection) -> Result<Option<String>> {
    let page = conn
        .query_row(
            "SELECT value FROM learning_progress WHERE key = 'current_page'",
            [],
            |row| row.get(0),
        )
        .ok();
    Ok(page)
}

/// Save (upsert) the current learning page.
pub fn save_learning_progress(conn: &Connection, page: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO learning_progress(key, value) VALUES('current_page', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![page],
    )?;
    Ok(())
}

// ── Write helpers ─────────────────────────────────────────────────────────────

/// Insert a session event record. Tags should be a JSON array string or empty.
#[derive(Debug, Clone, Copy)]
pub struct SessionEvent<'a> {
    pub id: &'a str,
    pub session: &'a str,
    pub project: Option<&'a str>,
    pub timestamp: &'a str,
    pub role: Option<&'a str>,
    pub agent: Option<&'a str>,
    pub content: Option<&'a str>,
    pub important: bool,
    pub tags: Option<&'a str>,
}

pub fn insert_event(conn: &Connection, session_event: SessionEvent<'_>) -> Result<()> {
    let SessionEvent {
        id,
        session,
        project,
        timestamp,
        role,
        agent,
        content,
        important,
        tags,
    } = session_event;
    conn.execute(
        "INSERT OR IGNORE INTO session_events
            (id, session, project, timestamp, role, agent, content, important, tags)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            id, session, project, timestamp, role, agent, content, important, tags,
        ],
    )?;
    Ok(())
}

// ── Query helpers ─────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct EventRow {
    pub id: String,
    pub session: String,
    pub project: Option<String>,
    pub timestamp: String,
    pub role: Option<String>,
    pub agent: Option<String>,
    pub content: Option<String>,
    pub important: bool,
    pub tags: Option<String>,
}

/// Full-text search across session event content.
pub fn search_events(conn: &Connection, query: &str, limit: usize) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(
        "SELECT e.id, e.session, e.project, e.timestamp, e.role, e.agent, e.content, e.important, e.tags
         FROM session_events e
         JOIN session_events_fts f ON f.rowid = e.rowid
         WHERE session_events_fts MATCH ?1
         ORDER BY e.timestamp DESC
         LIMIT ?2",
    )?;

    let rows = stmt.query_map(
        rusqlite::params![query, i64::try_from(limit)?],
        EventRow::from_row,
    )?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

impl EventRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            session: row.get(1)?,
            project: row.get(2)?,
            timestamp: row.get(3)?,
            role: row.get(4)?,
            agent: row.get(5)?,
            content: row.get(6)?,
            important: row.get(7)?,
            tags: row.get(8)?,
        })
    }
}

/// Retrieve all important events for a project.
pub fn important_events(conn: &Connection, project: &str, limit: usize) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, session, project, timestamp, role, agent, content, important, tags
         FROM session_events
         WHERE project = ?1 AND important = 1
         ORDER BY timestamp DESC
         LIMIT ?2",
    )?;

    let rows = stmt.query_map(
        rusqlite::params![project, i64::try_from(limit)?],
        EventRow::from_row,
    )?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn fs_allow_unrestricted(conn: &Connection) -> bool {
    feature_flags::get(conn, "fs.allow_unrestricted")
        .ok()
        .flatten()
        .unwrap_or(false)
}

// Exposed behind the `test-util` feature (not just `#[cfg(test)]`) so domain
// crates that took ownership of query helpers moved out of `db` (auth, model,
// files, mcp) can drive the same in-memory schema in their OWN test binaries.
// A `#[cfg(test)]`-only module is invisible across crate boundaries; the
// feature makes `test_conn` a first-class, opt-in test dependency. Downstream
// crates enable it via `db = { path = "../db", features = ["test-util"] }`
// under `[dev-dependencies]`, so it never leaks into a production build.
#[cfg(any(test, feature = "test-util"))]
pub mod testing {
    use super::{Connection, Result, apply_schema, apply_tuning_pragmas, run_pending_migrations};
    #[cfg(test)]
    use super::{replicate, replication_ops};

    pub fn test_conn() -> Result<Connection> {
        let conn = Connection::open_in_memory()?;
        apply_tuning_pragmas(&conn)?;
        apply_schema(&conn)?;
        run_pending_migrations(&conn)?;
        #[cfg(test)]
        create_replica_fixture_table(&conn);
        Ok(conn)
    }

    /// Create the db-local replication fixture table. `#[cfg(test)]` only — it is
    /// absent from `test-util` consumers, which never touch the fixture entity.
    #[cfg(test)]
    fn create_replica_fixture_table(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS replica_fixture (
                id         TEXT PRIMARY KEY,
                name       TEXT NOT NULL,
                name_lower TEXT NOT NULL UNIQUE,
                payload    TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )
        .expect("create replica_fixture table");
    }

    /// Raw-SQL `users`-row seed for db's OWN `replication_ops` tests. db no longer
    /// owns the typed `users` helpers (they live in `auth`), so its self-contained
    /// tests insert the fixture row directly against the still-resident `users`
    /// table (its DDL stays in `apply_schema`).
    #[cfg(test)]
    pub(crate) fn insert_user(conn: &Connection, id: &str, username: &str, role: &str, now: &str) {
        let username_lower = username.to_lowercase();
        let password_hash = "h";
        conn.execute(
            "INSERT INTO users
                (id, username, username_lower, password_hash, role,
                 created_at, password_updated_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6)",
            rusqlite::params![id, username, username_lower, password_hash, role, now],
        )
        .expect("insert users fixture row");
    }

    /// Insert a `replica_fixture` row and fire the origin-write bookkeeping
    /// (command-log upsert + notify) exactly as a real replicated helper would.
    #[cfg(test)]
    pub(crate) fn fx_insert(
        conn: &Connection,
        id: &str,
        name: &str,
        payload: &str,
        updated_at: &str,
    ) {
        let name_lower = name.to_lowercase();
        conn.execute(
            "INSERT INTO replica_fixture (id, name, name_lower, payload, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![id, name, name_lower, payload, updated_at],
        )
        .expect("fx_insert");
        replication_ops::note_write(
            conn,
            "replica_fixture",
            "name_lower",
            &name_lower,
            utils::time::now_millis_since_epoch(),
        )
        .expect("fx_insert note_write");
        replicate::notify_write("replica_fixture");
    }

    /// Delete a `replica_fixture` row by id, recording the delete command-log op
    /// keyed by the natural key (`name_lower`). Returns whether a row was removed.
    #[cfg(test)]
    pub(crate) fn fx_delete(conn: &Connection, id: &str) -> bool {
        use rusqlite::OptionalExtension;
        let name_lower: Option<String> = conn
            .query_row(
                "SELECT name_lower FROM replica_fixture WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .optional()
            .expect("fx_delete lookup");
        let n = conn
            .execute(
                "DELETE FROM replica_fixture WHERE id = ?1",
                rusqlite::params![id],
            )
            .expect("fx_delete");
        if n > 0 {
            if let Some(key) = name_lower {
                replication_ops::note_delete(
                    conn,
                    "replica_fixture",
                    "name_lower",
                    &key,
                    utils::time::now_millis_since_epoch(),
                )
                .expect("fx_delete note_delete");
            }
            replicate::notify_write("replica_fixture");
        }
        n > 0
    }

    /// Look up a `replica_fixture` row by natural key, returning `(id, payload)`.
    #[cfg(test)]
    pub(crate) fn fx_find(conn: &Connection, name: &str) -> Option<(String, String)> {
        use rusqlite::OptionalExtension;
        conn.query_row(
            "SELECT id, payload FROM replica_fixture WHERE name_lower = ?1",
            rusqlite::params![name.to_lowercase()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .expect("fx_find")
    }
}

/// db-local replicated fixture entity — the self-contained stand-in for `users`
/// in db's own replication-engine tests. Registered via `#[derive(Replicated)]`
/// only in db's test binary (`#[cfg(test)]`), so it never collides with the
/// real `users` registration the `auth` crate contributes to production builds.
/// `name_lower` is a natural UNIQUE key distinct from the `id` primary key, which
/// is what lets the tests exercise the divergent-id / same-natural-key merge path.
#[cfg(test)]
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, derive_resource::Replicated,
)]
#[replicate(crate = ::macro_runtime, table = "replica_fixture", lww = "updated_at", unique = "name_lower", peer_writable = "name,name_lower,payload")]
pub(crate) struct ReplicaFixture {
    pub id: String,
    pub name: String,
    pub name_lower: String,
    pub payload: String,
    pub updated_at: String,
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn without_the_opt_in_a_db_outside_the_temp_dir_is_refused() {
        let live = Path::new("/Users/someone/.orca").join(APP_DB_FILE);
        let err = refuse_live_db(&live, false).unwrap_err();
        assert!(err.to_string().contains("refusing a live"), "{err}");
    }

    #[test]
    fn a_temp_dir_db_is_allowed_through_either_spelling_of_the_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        refuse_live_db(&dir.path().join(APP_DB_FILE), false).unwrap();
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        refuse_live_db(&canonical.join(APP_DB_FILE), false).unwrap();
        refuse_live_db(&dir.path().join("not/yet/created").join(APP_DB_FILE), false).unwrap();
    }

    #[test]
    fn the_opted_in_binary_may_open_any_db() {
        let live = Path::new("/Users/someone/.orca").join(APP_DB_FILE);
        refuse_live_db(&live, true).unwrap();
    }

    #[test]
    fn test_processes_never_opt_in() {
        assert!(!live_db_allowed());
    }

    #[test]
    fn kdf_iter_value_selects_by_flag() {
        // Production PBKDF2 cost vs the cheap test cost. Pure selector, so both
        // arms are covered without touching the env or opening a DB (CI runs with
        // ORCA_TEST_FAST_KDF set, which would otherwise leave the 64000 arm dead).
        assert_eq!(kdf_iter_value(false), 64000);
        assert_eq!(kdf_iter_value(true), 4000);
    }

    #[test]
    fn durability_pragmas_selects_by_flag() {
        // Production is durable (FULL + rollback journal); fast test mode drops
        // the fsync barrier (OFF) and uses an in-memory journal. Pure selector,
        // so both arms are covered without the env or a DB — CI runs with
        // ORCA_TEST_FAST_KDF set, which would otherwise leave the durable arm dead.
        let prod = durability_pragmas(false);
        assert!(prod.contains("synchronous = FULL"), "{prod}");
        assert!(prod.contains("journal_mode = DELETE"), "{prod}");
        let fast = durability_pragmas(true);
        assert!(fast.contains("synchronous = OFF"), "{fast}");
        assert!(fast.contains("journal_mode = MEMORY"), "{fast}");
        // Never WAL in either arm (SQLCipher + WAL multi-connection short-reads).
        assert!(!prod.contains("WAL") && !fast.contains("WAL"));
    }

    #[test]
    fn uuidv7_fn_mints_distinct_valid_ids_per_row() {
        // The registered scalar must be non-deterministic: called once per row,
        // never a single value fanned across the table.
        let conn = test_conn().unwrap();
        conn.execute_batch(
            "CREATE TEMP TABLE t(n INTEGER); INSERT INTO t(n) VALUES (1),(2),(3);
             ALTER TABLE t ADD COLUMN uid TEXT;
             UPDATE t SET uid = uuidv7();",
        )
        .expect("backfill temp table");
        let ids: Vec<String> = {
            let mut stmt = conn.prepare("SELECT uid FROM t ORDER BY n").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(ids.len(), 3);
        for id in &ids {
            assert!(utils::id::is_uuidv7(id), "not a v7: {id}");
        }
        assert_ne!(ids[0], ids[1], "each row must get a distinct id");
        assert_ne!(ids[1], ids[2]);
    }

    #[test]
    fn plugins_uid_migration_backfills_preexisting_rows() {
        // Simulate an existing db: apply the baseline schema, insert a plugin
        // row BEFORE migrations, then run migrations. The expand migration must
        // add `uid` and backfill the pre-existing row with a valid v7.
        let conn = Connection::open_in_memory().expect("open");
        apply_tuning_pragmas(&conn).expect("pragmas");
        apply_schema(&conn).expect("schema");
        conn.execute(
            "INSERT INTO plugins (id, manifest_path) VALUES ('proxmox', '/x')",
            [],
        )
        .expect("insert pre-existing plugin");
        run_pending_migrations(&conn).expect("migrations");
        let uid: String = conn
            .query_row("SELECT uuidv7 FROM plugins WHERE id = 'proxmox'", [], |r| {
                r.get(0)
            })
            .expect("uid present after backfill");
        assert!(utils::id::is_uuidv7(&uid), "backfilled uid not v7: {uid}");
    }

    #[test]
    fn uid_trigger_self_mints_on_new_insert() {
        // After the expand migration, a freshly inserted row (via the normal
        // path that never sets `uid`) must get a valid v7 auto-filled by the
        // AFTER INSERT trigger — no per-table Rust wiring required.
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT INTO plugins (id, manifest_path) VALUES ('newplug', '/y')",
            [],
        )
        .expect("insert new plugin");
        let uid: String = conn
            .query_row("SELECT uuidv7 FROM plugins WHERE id = 'newplug'", [], |r| {
                r.get(0)
            })
            .expect("uid auto-filled by trigger");
        assert!(utils::id::is_uuidv7(&uid), "trigger uid not v7: {uid}");

        // A second row must get a DISTINCT id (trigger fires per-row).
        conn.execute(
            "INSERT INTO mcp_servers (name, command) VALUES ('srv', 'run')",
            [],
        )
        .expect("insert mcp_server");
        let uid2: String = conn
            .query_row(
                "SELECT uuidv7 FROM mcp_servers WHERE name = 'srv'",
                [],
                |r| r.get(0),
            )
            .expect("uid auto-filled on second table");
        assert!(utils::id::is_uuidv7(&uid2));
        assert_ne!(uid, uid2);
    }

    #[test]
    fn ensure_rollback_journal_escapes_wal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rj.db");
        with_thread_db_path(&path, || {
            // Force the fresh db into WAL first so the conversion has real work.
            {
                let conn = open_default().expect("open");
                conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
                    .expect("set wal");
            }
            // ensure_rollback_journal explicitly sets & re-reads DELETE (its own
            // WAL-escape assertion), so it succeeds regardless of build mode.
            ensure_rollback_journal().expect("ensure_rollback_journal");
            // A fresh open then applies the tuning journal for this build: DELETE
            // in production, MEMORY under the fast test-durability switch. The
            // property that matters either way is that WAL is gone.
            let conn = open_default().expect("reopen");
            let mode: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .expect("read journal_mode");
            let mode = mode.to_ascii_lowercase();
            assert_ne!(mode, "wal", "must have escaped WAL");
            assert_eq!(mode, expected_open_journal_mode(), "got {mode}");
        });
    }

    #[test]
    fn busy_timeout_active_on_fresh_connection() {
        // Regression: busy_timeout must be set immediately after open, before
        // the key-check read and journal_mode pragma. If it regresses to being
        // set late (or not at all), a fresh open under write contention fails
        // instantly with SQLITE_BUSY ("failed to read database after applying
        // key" / "failed to apply tuning pragmas"). PRAGMA busy_timeout reads
        // back the active value in milliseconds.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("bt.db");
        let conn = open_unencrypted(&path).expect("open");
        let ms: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .expect("read busy_timeout");
        assert_eq!(i64::try_from(BUSY_TIMEOUT.as_millis()).unwrap(), ms);
    }

    #[test]
    fn with_thread_db_path_pins_and_restores_on_return() {
        set_thread_db_path(Some("/orig/path.db"));
        let observed = with_thread_db_path(Path::new("/scoped/path.db"), || {
            THREAD_DB_PATH.with(|p| p.borrow().clone())
        });
        assert_eq!(observed.as_deref(), Some("/scoped/path.db"));
        assert_eq!(
            THREAD_DB_PATH.with(|p| p.borrow().clone()).as_deref(),
            Some("/orig/path.db"),
            "previous override must be restored after the scope ends"
        );
        set_thread_db_path(None);
    }

    #[test]
    fn with_thread_db_path_restores_on_panic() {
        // Guarantees a panicking test body doesn't leak its override into
        // the next test scheduled on this thread.
        set_thread_db_path(None);
        let result = std::panic::catch_unwind(|| {
            with_thread_db_path(Path::new("/leak/path.db"), || {
                panic!("boom");
            })
        });
        assert!(result.is_err());
        assert!(
            THREAD_DB_PATH.with(|p| p.borrow().is_none()),
            "override must be cleared after panic unwind"
        );
    }

    // ── Migrations ────────────────────────────────────────────────────────────

    #[test]
    fn env_db_path_is_an_unencrypted_override_below_thread_and_task() {
        let env_path = "/tmp/orca-env-override.db";
        assert_eq!(
            unencrypted_override(Some(env_path.to_owned())),
            Some(std::path::PathBuf::from(env_path))
        );
        let thread_path = Path::new("/tmp/orca-thread-override.db");
        let chosen = with_thread_db_path(thread_path, || {
            unencrypted_override(Some(env_path.to_owned()))
        });
        assert_eq!(chosen.as_deref(), Some(thread_path));
        assert_eq!(unencrypted_override(None), None);
    }

    #[test]
    fn migrations_run_to_latest() {
        let conn = test_conn().unwrap();
        // After test_conn opens, every on-disk migration should be recorded.
        assert_eq!(
            usize::try_from(applied_count(&conn).unwrap()).unwrap(),
            migration_count()
        );
    }

    /// The 20260728000000 cleanup migration renames the legacy addressing
    /// columns to the clean `Route` names, preserving existing rows — the path
    /// every fleet DB (which already holds `addresses`/`key`/`detected_at` data)
    /// takes. Simulates a pre-cleanup DB, applies just that migration, and
    /// asserts the columns are renamed and the data survived.
    #[test]
    fn routes_cleanup_migration_renames_columns_and_preserves_data() {
        let conn = Connection::open_in_memory().unwrap();
        // Legacy (pre-cleanup) schema + one row in each table.
        conn.execute_batch(
            "CREATE TABLE endpoints (
                 id TEXT PRIMARY KEY, provider TEXT NOT NULL, name TEXT NOT NULL,
                 addresses TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1,
                 auth_principal TEXT, insecure INTEGER, created_at TEXT, updated_at INTEGER,
                 UNIQUE(provider, name));
             INSERT INTO endpoints (id, provider, name, addresses)
                 VALUES ('e1', 'proxmox', 'pve', '[{\"kind\":\"lan_v4\",\"value\":\"10.0.0.9\"}]');
             CREATE TABLE host_addressing (
                 key TEXT NOT NULL, value TEXT NOT NULL, source TEXT NOT NULL,
                 detected_at INTEGER NOT NULL, PRIMARY KEY (key, value));
             INSERT INTO host_addressing (key, value, source, detected_at)
                 VALUES ('lan_v4', '10.0.0.5', 'autodetect', 42);",
        )
        .unwrap();

        // Apply ONLY the cleanup migration's up SQL.
        let m = discover_migrations()
            .iter()
            .find(|m| m.version == 20_260_728_000_000)
            .expect("cleanup migration present");
        conn.execute_batch(&m.up).unwrap();

        // Columns renamed, data intact.
        let (routes, enabled): (String, i64) = conn
            .query_row(
                "SELECT routes, enabled FROM endpoints WHERE id = 'e1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(routes.contains("10.0.0.9"));
        assert_eq!(enabled, 1);

        let (kind, value, last_seen): (String, String, i64) = conn
            .query_row(
                "SELECT kind, value, last_seen_at FROM host_addressing",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(kind, "lan_v4");
        assert_eq!(value, "10.0.0.5");
        assert_eq!(last_seen, 42);
    }

    #[test]
    fn migrate_up_idempotent_already_at_latest() {
        let conn = test_conn().unwrap();
        let v_before = schema_version(&conn).unwrap();
        let applied_before = applied_count(&conn).unwrap();
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), v_before);
        assert_eq!(applied_count(&conn).unwrap(), applied_before);
    }

    // ── Learning progress ─────────────────────────────────────────────────────

    #[test]
    fn learning_progress_round_trip() {
        let conn = test_conn().unwrap();
        assert!(get_learning_progress(&conn).unwrap().is_none());
        save_learning_progress(&conn, "page-42").unwrap();
        assert_eq!(
            get_learning_progress(&conn).unwrap().as_deref(),
            Some("page-42")
        );
        // Upsert overwrites
        save_learning_progress(&conn, "page-99").unwrap();
        assert_eq!(
            get_learning_progress(&conn).unwrap().as_deref(),
            Some("page-99")
        );
    }

    // ── Session events ────────────────────────────────────────────────────────

    #[test]
    fn insert_and_search_event() {
        let conn = test_conn().unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "ev-1",
                session: "sess-1",
                project: Some("orca"),
                timestamp: "2026-01-01T00:00:00Z",
                role: Some("user"),
                agent: Some("orca"),
                content: Some("hello world unique phrase"),
                important: false,
                tags: None,
            },
        )
        .unwrap();
        let results = search_events(&conn, "unique", 10).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "ev-1");
        assert_eq!(results[0].session, "sess-1");
        assert_eq!(results[0].project.as_deref(), Some("orca"));
    }

    #[test]
    fn insert_event_ignore_duplicate_id() {
        let conn = test_conn().unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "dup",
                session: "s",
                project: None,
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("a"),
                important: false,
                tags: None,
            },
        )
        .unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "dup",
                session: "s",
                project: None,
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("b"),
                important: false,
                tags: None,
            },
        )
        .unwrap();
        let results = search_events(&conn, "a", 10).unwrap();
        assert_eq!(results.len(), 1, "duplicate id should be ignored");
    }

    #[test]
    fn important_events_filters_by_project() {
        let conn = test_conn().unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "imp-1",
                session: "s",
                project: Some("proj-a"),
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("important thing"),
                important: true,
                tags: None,
            },
        )
        .unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "imp-2",
                session: "s",
                project: Some("proj-b"),
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("other thing"),
                important: true,
                tags: None,
            },
        )
        .unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "not-imp",
                session: "s",
                project: Some("proj-a"),
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("boring"),
                important: false,
                tags: None,
            },
        )
        .unwrap();

        let results = important_events(&conn, "proj-a", 10).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "imp-1");
        assert!(results[0].important);
    }

    // ── Settings (fs flag) ───────────────────────────────────────────────────

    #[test]
    fn fs_allow_unrestricted_seeded_false() {
        let conn = test_conn().unwrap();
        // Seeded as 0 in the feature_flags baseline.
        assert!(!fs_allow_unrestricted(&conn));
        feature_flags::set(&conn, "fs.allow_unrestricted", true).unwrap();
        assert!(fs_allow_unrestricted(&conn));
    }

    // ── JSON serialization helpers ────────────────────────────────────────────

    #[test]
    fn to_json_arr_and_obj_serialize_values() {
        use std::collections::BTreeMap;
        assert_eq!(to_json_arr(&vec![1, 2, 3]), "[1,2,3]");
        assert_eq!(to_json_arr(&Vec::<i32>::new()), "[]");
        let mut m = BTreeMap::new();
        m.insert("b", 2);
        m.insert("a", 1);
        assert_eq!(to_json_obj(&m), r#"{"a":1,"b":2}"#);
    }

    // ── PluginSearchTool serde default ────────────────────────────────────────

    #[test]
    fn plugin_search_tool_defaults_arg_when_absent() {
        let t: PluginSearchTool =
            serde_json::from_str(r#"{"tool":"search","root":"results"}"#).unwrap();
        assert_eq!(t.tool, "search");
        assert_eq!(t.root, "results");
        assert_eq!(t.arg, "query");
        let t2: PluginSearchTool =
            serde_json::from_str(r#"{"tool":"find","arg":"q","root":"hits"}"#).unwrap();
        assert_eq!(t2.arg, "q");
    }

    // ── Key-check error classification ────────────────────────────────────────

    #[test]
    fn classify_key_check_error_flags_not_a_database() {
        let e = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(26), None);
        let out = classify_key_check_error(e);
        assert!(
            out.to_string().contains("key rejected"),
            "unexpected message: {out}"
        );
    }

    #[test]
    fn classify_key_check_error_passes_through_io_errors() {
        let e = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(1), None);
        let out = classify_key_check_error(e);
        let msg = out.to_string();
        assert!(
            msg.contains("failed to read database after applying key"),
            "unexpected message: {msg}"
        );
        assert!(!msg.contains("key rejected"));
    }

    // ── DB key file read/validate ─────────────────────────────────────────────

    fn staged_keys(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "tmp"))
            .map(|p| p.display().to_string())
            .collect()
    }

    #[test]
    fn the_key_lives_beside_the_database_it_encrypts() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("nested").join("orca.db");
        drop(open_encrypted(&db_path).unwrap());
        let key = dir.path().join("nested").join(DB_KEY_FILE);
        assert!(read_key_file(&key).unwrap().is_some());
        assert!(staged_keys(&dir.path().join("nested")).is_empty());
        drop(open_encrypted(&db_path).unwrap());
    }

    #[test]
    fn a_key_in_the_old_location_is_migrated_and_the_database_opens() {
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("orca.db");
        drop(open_encrypted_keyed(&db_path, None).unwrap());
        let legacy = state.path().join(DB_KEY_FILE);
        let new_key = data.path().join(DB_KEY_FILE);
        std::fs::rename(&new_key, &legacy).unwrap();
        let original = read_key_file(&legacy).unwrap();

        drop(open_encrypted_keyed(&db_path, Some(&legacy)).unwrap());

        assert_eq!(read_key_file(&new_key).unwrap(), original);
        assert_eq!(read_key_file(&legacy).unwrap(), original);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&new_key).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn with_keys_in_both_locations_the_new_one_wins_and_the_old_is_untouched() {
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("orca.db");
        drop(open_encrypted_keyed(&db_path, None).unwrap());
        let new_key = data.path().join(DB_KEY_FILE);
        let legacy = state.path().join(DB_KEY_FILE);
        let old = "c".repeat(64);
        std::fs::write(&legacy, &old).unwrap();
        let current = read_key_file(&new_key).unwrap();

        drop(open_encrypted_keyed(&db_path, Some(&legacy)).unwrap());

        assert_eq!(read_key_file(&new_key).unwrap(), current);
        assert_eq!(read_key_file(&legacy).unwrap(), Some(old));
    }

    #[test]
    fn with_no_key_anywhere_one_is_created_beside_the_database() {
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let legacy = state.path().join(DB_KEY_FILE);

        drop(open_encrypted_keyed(&data.path().join("orca.db"), Some(&legacy)).unwrap());

        assert!(
            read_key_file(&data.path().join(DB_KEY_FILE))
                .unwrap()
                .is_some()
        );
        assert!(!legacy.exists());
    }

    #[test]
    fn publishing_never_replaces_an_existing_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_KEY_FILE);
        let first = "a".repeat(64);
        assert!(publish_key(&path, &first).unwrap());
        assert!(!publish_key(&path, &"b".repeat(64)).unwrap());
        assert_eq!(read_key_file(&path).unwrap(), Some(first));
        assert!(staged_keys(dir.path()).is_empty());
    }

    #[test]
    fn racing_publishers_agree_on_one_complete_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_KEY_FILE);
        let winners: Vec<String> = std::thread::scope(|scope| {
            let mut racers = Vec::new();
            for i in 0..16 {
                let path = &path;
                racers.push(scope.spawn(move || {
                    let key = format!("{i:064x}");
                    let won = publish_key(path, &key).unwrap();
                    let seen = read_key_file(path).unwrap().unwrap();
                    (won, key, seen)
                }));
            }
            let mut results = Vec::new();
            for racer in racers {
                results.push(racer.join().unwrap());
            }
            let on_disk = read_key_file(&path).unwrap().unwrap();
            assert!(results.iter().all(|(_, _, seen)| *seen == on_disk));
            results
                .into_iter()
                .filter(|(won, _, _)| *won)
                .map(|(_, key, _)| key)
                .collect()
        });
        assert_eq!(winners, [read_key_file(&path).unwrap().unwrap()]);
        assert!(staged_keys(dir.path()).is_empty());
    }

    #[test]
    fn read_key_file_absent_is_ok_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            read_key_file(&dir.path().join("nope.key"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn read_key_file_valid_hex_round_trips_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".db_key");
        let key = "a".repeat(64);
        std::fs::write(&path, format!("{key}\n")).unwrap();
        assert_eq!(read_key_file(&path).unwrap().as_deref(), Some(key.as_str()));
    }

    #[test]
    fn read_key_file_corrupt_length_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".db_key");
        std::fs::write(&path, "deadbeef").unwrap();
        assert!(
            read_key_file(&path)
                .unwrap_err()
                .to_string()
                .contains("corrupt")
        );
    }

    #[test]
    fn read_key_file_non_hex_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".db_key");
        std::fs::write(&path, "z".repeat(64)).unwrap();
        assert!(
            read_key_file(&path)
                .unwrap_err()
                .to_string()
                .contains("corrupt")
        );
    }

    // ── Migrations: legacy bootstrap + down direction ─────────────────────────

    #[test]
    fn ensure_migrations_table_bootstraps_from_legacy_user_version() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA user_version = 26;").unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 0);
        let slug: String = conn
            .query_row(
                "SELECT slug FROM schema_migrations WHERE version = 0",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(slug, "baseline_user_version_26");
        let uv: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uv, 0);
        assert_eq!(applied_count(&conn).unwrap(), 0);
    }

    #[test]
    fn ensure_migrations_table_no_bootstrap_on_fresh_db() {
        let conn = Connection::open_in_memory().unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 0);
        let has_baseline: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 0)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!has_baseline);
    }

    #[test]
    fn migration_count_matches_discovered() {
        assert_eq!(migration_count(), discover_migrations().len());
        assert!(migration_count() > 0);
    }

    #[test]
    fn migrate_down_one_reverts_latest_then_up_reapplies() {
        let conn = test_conn().unwrap();
        let latest = schema_version(&conn).unwrap();
        let applied_before = applied_count(&conn).unwrap();
        let after_down = migrate(&conn, MigrateDirection::Down, 1).unwrap();
        assert!(
            after_down < latest,
            "down did not lower schema version: {after_down} !< {latest}"
        );
        assert_eq!(applied_count(&conn).unwrap(), applied_before - 1);
        let after_up = migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        assert_eq!(after_up, latest);
        assert_eq!(applied_count(&conn).unwrap(), applied_before);
    }

    /// Reverts every applied migration down to and including the one named `slug`.
    fn revert_through(conn: &Connection, slug: &str) {
        let target = discover_migrations()
            .iter()
            .find(|m| m.slug == slug)
            .unwrap_or_else(|| panic!("no migration named {slug}"))
            .version;
        let steps = discover_migrations()
            .iter()
            .filter(|m| m.version >= target)
            .count();
        migrate(conn, MigrateDirection::Down, steps).unwrap();
    }

    #[test]
    fn service_endpoints_migration_adds_then_drops_the_table() {
        let has_table = |c: &Connection| {
            c.prepare("SELECT id, origin_system_id, deleted_at FROM service_endpoints")
                .is_ok()
        };
        let conn = test_conn().unwrap();
        assert!(has_table(&conn));
        revert_through(&conn, "service_endpoints");
        assert!(!has_table(&conn));
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        assert!(has_table(&conn));
    }

    #[test]
    fn invites_migration_adds_then_drops_the_tables() {
        let has_tables = |c: &Connection| {
            c.prepare("SELECT id, token_hash, uses, max_uses, revoked_at FROM invites")
                .is_ok()
                && c.prepare("SELECT invite_id, user_id FROM invite_redemptions")
                    .is_ok()
        };
        let conn = test_conn().unwrap();
        assert!(has_tables(&conn));
        revert_through(&conn, "invites");
        assert!(!has_tables(&conn));
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        assert!(has_tables(&conn));
    }

    fn candidate_ids(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT candidate_id FROM mesh_discovery ORDER BY pubkey_fp")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn candidate_claims(conn: &Connection) -> Vec<(String, String)> {
        conn.prepare(
            "SELECT native_id, uuid FROM claim_identity WHERE kind = 'candidate' ORDER BY native_id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }

    fn seed_pre_candidate_discovery(conn: &Connection, minted: &str) {
        conn.execute_batch(&format!(
            "INSERT INTO mesh_discovery
                 (pubkey_fp, hostname, addr, port, state, can_invite, first_seen_at, last_seen_at)
             VALUES ('fp-a', 'a', '192.0.2.1', 1, 'unclaimed', 0, 0, 0),
                    ('fp-b', 'b', '192.0.2.2', 1, 'unclaimed', 0, 0, 0),
                    ('fp-c', 'c', '192.0.2.3', 1, 'unclaimed', 0, 0, 0);
             INSERT INTO claim_identity (provider, provider_instance, kind, native_id, uuid, minted_at)
             VALUES ('mesh', 'local', 'candidate', 'fp-a', '{minted}', 0),
                    ('orca', 'local', 'deploy-target', 'h/lxc/proxmox', uuidv7(), 0);"
        ))
        .unwrap();
    }

    #[test]
    fn candidate_id_migration_carries_minted_ids_and_requires_one_on_every_row() {
        let conn = test_conn().unwrap();
        revert_through(&conn, "mesh_discovery_candidate_id");
        let minted = utils::id::new();
        seed_pre_candidate_discovery(&conn, &minted);
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        let ids = candidate_ids(&conn);
        assert_eq!(ids.len(), 3);
        assert_eq!(
            ids[0], minted,
            "an id already minted for the candidate is kept"
        );
        assert!(ids.iter().all(|id| utils::id::is_uuidv7(id)), "{ids:?}");
        assert_ne!(
            ids[1], ids[2],
            "rows without a carried id each get their own"
        );
        assert!(!ids[1..].contains(&minted));
        assert!(candidate_claims(&conn).is_empty());
        let not_null: bool = conn
            .query_row(
                "SELECT \"notnull\" FROM pragma_table_info('mesh_discovery') WHERE name = 'candidate_id'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(not_null);
        let older_shape = conn.execute(
            "INSERT INTO mesh_discovery
                 (pubkey_fp, hostname, addr, port, state, can_invite, first_seen_at, last_seen_at)
             VALUES ('fp-d', 'd', '192.0.2.4', 1, 'unclaimed', 0, 0, 0)",
            [],
        );
        assert!(
            older_shape.is_err(),
            "a row without a candidate id is refused"
        );
        assert_eq!(mesh::list_discovery(&conn).unwrap().len(), 3);
    }

    #[test]
    fn candidate_id_migration_round_trips_every_candidate_id() {
        let conn = test_conn().unwrap();
        revert_through(&conn, "mesh_discovery_candidate_id");
        seed_pre_candidate_discovery(&conn, &utils::id::new());
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        let ids = candidate_ids(&conn);
        revert_through(&conn, "mesh_discovery_candidate_id");
        let restored = candidate_claims(&conn);
        let fps: Vec<&str> = restored.iter().map(|(fp, _)| fp.as_str()).collect();
        assert_eq!(fps, ["fp-a", "fp-b", "fp-c"]);
        let restored_ids: Vec<String> = restored.into_iter().map(|(_, id)| id).collect();
        assert_eq!(restored_ids, ids);
        let carried_minted_at: i64 = conn
            .query_row(
                "SELECT minted_at FROM claim_identity WHERE kind = 'candidate' AND native_id = 'fp-a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(carried_minted_at, 0, "minted_at survives the round trip");
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        assert_eq!(candidate_ids(&conn), ids);
    }

    #[test]
    fn a_failing_migration_leaves_no_partial_schema() {
        let conn = test_conn().unwrap();
        let ledger =
            |c: &Connection| c.execute_batch("CREATE TABLE IF NOT EXISTS ledger_written (x)");
        let failed = execute_atomically(
            &conn,
            "CREATE TABLE half_applied (x); CREATE TABLE half_applied (x);",
            Tolerance::None,
            ledger,
        );
        assert!(failed.is_err());
        assert!(!table_exists(&conn, "half_applied"));
        assert!(!table_exists(&conn, "ledger_written"));
        let refused = execute_atomically(
            &conn,
            "CREATE TABLE schema_only (x);",
            Tolerance::None,
            |c| c.execute_batch("SELECT * FROM no_such_ledger"),
        );
        assert!(refused.is_err());
        assert!(
            !table_exists(&conn, "schema_only"),
            "a failed ledger write rolls the schema change back"
        );
        execute_atomically(
            &conn,
            "CREATE TABLE whole_applied (x);",
            Tolerance::None,
            ledger,
        )
        .unwrap();
        assert!(table_exists(&conn, "whole_applied"));
        assert!(table_exists(&conn, "ledger_written"));
        for control in [
            "PRAGMA foreign_keys=OFF;\nBEGIN;",
            "BEGIN TRANSACTION;",
            "begin immediate;",
            "END TRANSACTION;",
        ] {
            assert!(manages_its_own_transaction(control), "{control}");
        }
        for wrapped in [
            "PRAGMA foreign_keys=OFF;\nCREATE TABLE t (x);",
            "CREATE TRIGGER t AFTER INSERT ON x\n    BEGIN\n    SELECT 1;\n    END;",
        ] {
            assert!(!manages_its_own_transaction(wrapped), "{wrapped}");
        }
    }

    #[test]
    fn an_existing_object_fails_a_migration_unless_it_opts_in() {
        assert!(!tolerates_existing("CREATE TABLE t (x);"));
        assert!(tolerates_existing(
            "-- orca:tolerate-existing\nALTER TABLE t ADD COLUMN y;"
        ));
        assert!(!tolerates_existing(
            "CREATE TABLE t (x);\n-- orca:tolerate-existing"
        ));
    }

    #[test]
    fn a_tolerant_migration_skips_only_the_statement_already_applied() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE api_tokens (id TEXT, can_mutate INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE sessions (id TEXT);",
        )
        .unwrap();
        let sql = include_str!("../migrations/20260707000000__auth_can_mutate.up.sql");
        let tolerance = Tolerance::declared_by(sql).unwrap();
        execute_atomically(&conn, sql, tolerance, |_| Ok(())).unwrap();
        let has_column = |table: &str| -> bool {
            conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = 'can_mutate'"
                ),
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
                == 1
        };
        assert!(has_column("api_tokens"));
        assert!(
            has_column("sessions"),
            "the statement after the skipped one still runs"
        );
        let refused = execute_atomically(
            &conn,
            "-- orca:tolerate-existing\nALTER TABLE sessions ADD COLUMN extra INTEGER;\nINSERT INTO no_such (x) VALUES (1);",
            Tolerance::ExistingObjects,
            |_| Ok(()),
        );
        assert!(
            refused.is_err(),
            "only object-creating statements are excused"
        );
    }

    #[test]
    fn every_tolerant_migration_can_be_applied_statement_by_statement() {
        for m in discover_migrations() {
            assert!(
                Tolerance::declared_by(&m.up).is_ok(),
                "{} ({})",
                m.version,
                m.slug
            );
        }
        assert!(Tolerance::declared_by("-- orca:tolerate-existing\nUPDATE t SET x = 1;").is_err());
        assert!(
            Tolerance::declared_by(
                "-- orca:tolerate-existing\nCREATE TABLE t (x);\nCREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END;"
            )
            .is_err()
        );
    }

    #[test]
    fn credential_generation_triggers_survive_every_migration() {
        let conn = test_conn().unwrap();
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'trigger' AND name LIKE 'credential_generation_%'
                 ORDER BY name",
            )
            .unwrap();
        let names: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            names,
            [
                "credential_generation_session_delete",
                "credential_generation_session_revoke",
                "credential_generation_session_shorten",
                "credential_generation_token_delete",
                "credential_generation_token_update",
                "credential_generation_user_delete",
                "credential_generation_user_update",
            ]
        );
    }

    #[test]
    fn accounts_migration_adds_then_drops_the_tables() {
        let has_tables = |c: &Connection| {
            ["accounts", "account_holders", "account_rotations"]
                .iter()
                .all(|t| c.prepare(&format!("SELECT * FROM {t}")).is_ok())
        };
        let conn = test_conn().unwrap();
        assert!(has_tables(&conn));
        revert_through(&conn, "accounts");
        assert!(!has_tables(&conn));
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        assert!(has_tables(&conn));
    }

    #[test]
    fn accounts_reject_null_units_bad_ids_and_duplicates() {
        const ID_A: &str = "019a0000-0000-7000-8000-00000000000a";
        const ID_B: &str = "019a0000-0000-7000-8000-00000000000b";
        const UNIT: &str = "019a0000-0000-7000-8000-0000000000aa";
        let conn = test_conn().unwrap();
        let insert = |id: &str, unit: Option<&str>, name: &str, kind: &str, secret: &str| {
            conn.execute(
                "INSERT INTO accounts (id, unit_id, name, kind, provider, secret_ref, state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'p', ?5, 'active', 0, 0)",
                rusqlite::params![id, unit, name, kind, secret],
            )
        };
        insert(ID_A, Some(UNIT), "api", "api_key", "s1").unwrap();
        assert!(insert(ID_B, None, "other", "api_key", "s2").is_err());
        assert!(insert(ID_B, Some("not-a-uuid"), "other", "api_key", "s2").is_err());
        assert!(insert("host-a", Some(UNIT), "other", "api_key", "s2").is_err());
        assert!(insert(ID_B, Some(UNIT), "other", "wizard", "s2").is_err());
        assert!(insert(ID_B, Some(UNIT), "api", "api_key", "s2").is_err());
        assert!(insert(ID_B, Some(UNIT), "other", "api_key", "s1").is_err());
        insert(ID_B, Some(UNIT), "other", "api_key", "s2").unwrap();
        let running = |id: &str, account: &str, secret: &str| {
            conn.execute(
                "INSERT INTO account_rotations (id, account_id, secret_ref, step, status, started_at, updated_at)
                 VALUES (?1, ?2, ?3, 'started', 'running', 0, 0)",
                rusqlite::params![id, account, secret],
            )
        };
        running(ID_A, ID_A, "s1").unwrap();
        assert!(running(ID_B, ID_A, "s9").is_err());
        assert!(running(ID_B, ID_B, "s1").is_err());
    }

    #[test]
    fn plugin_tools_tool_id_migration_adds_then_drops_the_column() {
        let has_tool_id = |c: &Connection| c.prepare("SELECT tool_id FROM plugin_tools").is_ok();
        let conn = test_conn().unwrap();
        assert!(has_tool_id(&conn));
        revert_through(&conn, "plugin_tools_id");
        assert!(!has_tool_id(&conn));
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        assert!(has_tool_id(&conn));
    }

    #[test]
    fn migrate_down_refuses_a_version_this_binary_cannot_revert() {
        // A version applied by a NEWER orca. Clearing its tracking row would leave
        // the tables as that binary shaped them while `db.detail` reports the older
        // ledger claiming they were still derived (2026-09-26).
        let conn = test_conn().unwrap();
        let now = utils::time::now().unix_seconds();
        conn.execute("INSERT INTO schema_migrations (version, slug, applied_at) VALUES (99999999999999, 'ghost', ?1)", rusqlite::params![now]).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 99_999_999_999_999);

        let err = migrate(&conn, MigrateDirection::Down, 1).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("99999999999999"), "names the version: {msg}");
        assert!(
            msg.contains("newer orca"),
            "says which binary applied it: {msg}"
        );

        let still_there: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 99999999999999)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(still_there, "the ledger keeps saying what the tables are");
    }

    // ── the pod→mesh rename, from BOTH database shapes ─────────────────────

    /// Build a database shaped like a pre-rename fleet host: `pod_*` tables
    /// with rows in them, and `schema_migrations` already recording every
    /// migration that predates the rename (which is why those migrations may
    /// safely spell `mesh_*` today — they never replay here).
    #[cfg(test)]
    fn legacy_pod_database() -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(
            "CREATE TABLE pod_peers (
                 peer_id       TEXT PRIMARY KEY,
                 peer_hostname TEXT NOT NULL,
                 peer_port     INTEGER NOT NULL DEFAULT 12002,
                 peer_secure   INTEGER NOT NULL DEFAULT 0,
                 departed_at   TEXT
             );
             CREATE TABLE pod_peer_addresses (
                 peer_id TEXT NOT NULL, kind TEXT NOT NULL, value TEXT NOT NULL
             );
             CREATE TABLE pod_trust (
                 peer_id TEXT PRIMARY KEY REFERENCES pod_peers(peer_id) ON DELETE CASCADE
             );
             CREATE TABLE pod_self (
                 id INTEGER PRIMARY KEY, self_secure INTEGER NOT NULL DEFAULT 0, pod_id TEXT,
                 ca_previous_expires_at INTEGER, set_at INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE pod_discovery (
                 pubkey_fp TEXT PRIMARY KEY, peer_id TEXT, hostname TEXT NOT NULL,
                 addr TEXT NOT NULL, port INTEGER NOT NULL, state TEXT NOT NULL,
                 can_invite INTEGER NOT NULL DEFAULT 0, first_seen_at INTEGER NOT NULL,
                 last_seen_at INTEGER NOT NULL
             );
             INSERT INTO pod_discovery (pubkey_fp, hostname, addr, port, state, first_seen_at, last_seen_at)
                 VALUES ('fp-node-15', 'node-15', '192.0.2.15', 12000, 'unclaimed', 0, 0);
             CREATE TABLE pod_pending_offers (
                 offer_id       TEXT PRIMARY KEY,
                 pod_id         TEXT,
                 peer_pubkey_fp TEXT,
                 direction      TEXT
             );
             CREATE TABLE schema_migrations (
                 version INTEGER PRIMARY KEY, slug TEXT NOT NULL, applied_at INTEGER NOT NULL
             );
             INSERT INTO pod_peers (peer_id, peer_hostname) VALUES ('id-node-14', 'node-14');
             INSERT INTO pod_peers (peer_id, peer_hostname) VALUES ('id-node-16', 'node-16');
             INSERT INTO pod_self (id, pod_id) VALUES (1, 'mesh-1');",
        )
        .expect("legacy schema");
        // Everything before the rename is already applied on such a host.
        for m in discover_migrations() {
            if m.version < 20_260_927_000_000 {
                conn.execute(
                    "INSERT INTO schema_migrations (version, slug, applied_at) VALUES (?1, ?2, 0)",
                    rusqlite::params![m.version, m.slug],
                )
                .expect("stamp");
            }
        }
        conn
    }

    fn table_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [name],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    }

    #[test]
    fn an_existing_fleet_database_keeps_its_rows_through_the_rename() {
        let conn = legacy_pod_database();
        register_sql_functions(&conn).expect("fns");
        // apply_schema now creates EMPTY mesh_* shells alongside the real
        // pod_* data — the exact situation the migration has to survive.
        apply_schema(&conn).expect("apply_schema");
        migrate(&conn, MigrateDirection::Up, usize::MAX).expect("migrate");

        assert!(table_exists(&conn, "mesh_peers"));
        assert!(
            !table_exists(&conn, "pod_peers"),
            "the pod-named table must be gone after the rename"
        );

        // The rows are the point: an empty shell winning the name would be
        // silent data loss for every host on the fleet.
        let hosts: Vec<String> = {
            let mut st = conn
                .prepare("SELECT peer_hostname FROM mesh_peers ORDER BY peer_hostname")
                .unwrap();
            let r = st.query_map([], |r| r.get::<_, String>(0)).unwrap();
            r.filter_map(std::result::Result::ok).collect()
        };
        assert_eq!(hosts, vec!["node-14".to_owned(), "node-16".to_owned()]);

        let mesh_id: String = conn
            .query_row("SELECT mesh_id FROM mesh_self", [], |r| r.get(0))
            .expect("pod_id became mesh_id, carrying its value");
        assert_eq!(mesh_id, "mesh-1");

        let candidate: String = conn
            .query_row(
                "SELECT candidate_id FROM mesh_discovery WHERE pubkey_fp = 'fp-node-15'",
                [],
                |r| r.get(0),
            )
            .expect("the discovered row survives with a minted candidate id");
        assert!(utils::id::is_uuidv7(&candidate), "{candidate}");
    }

    fn legacy_mesh_self(old_flag: i64) -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(&format!(
            "CREATE TABLE mesh_self (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 {LEGACY_TIER_COLUMN} INTEGER NOT NULL DEFAULT 0,
                 mesh_id TEXT, ca_previous_expires_at INTEGER, set_at INTEGER NOT NULL
             );"
        ))
        .expect("legacy mesh_self");
        conn.execute(
            &format!(
                "INSERT INTO mesh_self (id, {LEGACY_TIER_COLUMN}, mesh_id, set_at) VALUES (1, ?1, 'm', 5)"
            ),
            [old_flag],
        )
        .expect("seed");
        conn
    }

    fn tier(conn: &Connection) -> i64 {
        conn.query_row("SELECT secure FROM mesh_self WHERE id = 1", [], |r| {
            r.get(0)
        })
        .expect("tier")
    }

    #[test]
    fn mesh_self_tier_convergence_keeps_secure_members_secure() {
        let conn = legacy_mesh_self(1);
        converge_mesh_self_tier(&conn).unwrap();
        assert_eq!(tier(&conn), 1);
        assert!(!schema_fragments::column_exists(&conn, "mesh_self", LEGACY_TIER_COLUMN).unwrap());
    }

    #[test]
    fn mesh_self_tier_convergence_keeps_other_members_insecure() {
        let conn = legacy_mesh_self(0);
        converge_mesh_self_tier(&conn).unwrap();
        assert_eq!(tier(&conn), 0);
    }

    #[test]
    fn mesh_self_tier_convergence_recovers_a_leftover_side_table() {
        let conn = legacy_mesh_self(1);
        conn.execute_batch("CREATE TABLE mesh_self_tier (junk TEXT);")
            .unwrap();
        converge_mesh_self_tier(&conn).unwrap();
        assert_eq!(tier(&conn), 1);
        converge_mesh_self_tier(&conn).unwrap();
        assert_eq!(tier(&conn), 1);
    }

    #[test]
    fn mesh_self_tier_convergence_is_a_no_op_on_a_fresh_baseline() {
        let conn = Connection::open_in_memory().expect("open");
        register_sql_functions(&conn).expect("fns");
        apply_schema(&conn).expect("apply_schema");
        run_pending_migrations(&conn).expect("migrate");
        mesh::set_secure(&conn, true).unwrap();
        run_pending_migrations(&conn).expect("re-run");
        assert_eq!(tier(&conn), 1);
    }

    #[test]
    fn a_fresh_database_needs_no_rename_and_says_so() {
        // apply_schema already produces mesh_*, so the rename has nothing to do
        // and must record itself as applied rather than failing startup.
        let conn = Connection::open_in_memory().expect("open");
        register_sql_functions(&conn).expect("fns");
        apply_schema(&conn).expect("apply_schema");
        migrate(&conn, MigrateDirection::Up, usize::MAX).expect("migrate must not fail");

        assert!(table_exists(&conn, "mesh_peers"));
        assert!(!table_exists(&conn, "pod_peers"));
        let applied: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 20260927000000)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(applied, "a no-op rename must still be recorded as applied");
    }

    #[test]
    fn only_a_marked_migration_tolerates_a_missing_table() {
        assert!(tolerates_missing_table(
            "-- orca:tolerate-missing-table\nALTER TABLE x RENAME TO y;"
        ));
        assert!(!tolerates_missing_table("ALTER TABLE x RENAME TO y;"));
        // The marker is only honoured in the leading comment block, so a
        // migration cannot acquire it by mentioning the string in its body.
        assert!(!tolerates_missing_table(
            "ALTER TABLE x RENAME TO y; -- orca:tolerate-missing-table"
        ));
    }
}

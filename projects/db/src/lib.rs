//! Encrypted SQLite database (`orca.db`) — the runtime registry for all dynamic orca config.
//!
//! `open_default()` is the standard entry point. It opens (or creates) `~/.orca/orca.db`,
//! applies the SQLCipher encryption key, runs `apply_schema` to ensure all tables exist,
//! then applies any pending schema migrations via `run_pending_migrations`.
//!
//! Adding a new registry feature means adding a table in `apply_schema`, CRUD helpers at
//! the bottom of this file, and a migration entry in `MIGRATIONS` if the table was added
//! to an already-deployed database.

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
/// Fetches vendored OpenAPI specs over HTTP. Gated by the default-on `http`
/// feature so a thin plugin — which reaches `db` via `notifications` but never
/// makes an outbound request — does not link the reqwest/TLS stack.
#[cfg(feature = "http")]
pub mod openapi_specs_registry;
/// Resolves plugin credentials, including over HTTP. Gated by `http` for the
/// same reason as [`openapi_specs_registry`].
#[cfg(feature = "http")]
pub mod plugin_creds;
pub mod plugin_data;
pub mod plugin_installs;
/// Parses plugin manifests (TOML). Gated by the default-on `config` feature so a thin plugin —
/// which reaches `db` via `notifications` but never reads a config file —
/// does not link a TOML parser.
#[cfg(feature = "config")]
pub mod plugin_manifest;
pub mod plugin_tables;
pub mod plugin_tools;
pub mod plugin_types;
pub mod plugins;
pub mod pool;
pub mod replicate;
pub mod replicate_engine;
pub mod replication_ops;
pub mod schema_fragments;

// Self-alias so in-crate code and tests can name `db::…` paths just like
// downstream callers do (`db::open_unencrypted`, `crate::mesh::…`, etc.).
// Originally added for proc-macro emissions; the macros now target
// `::db_types::…` directly, but the alias still earns its keep as a
// uniform-path convenience inside the crate.
extern crate self as db;

pub mod ports;
// `proxmox` endpoint registry now lives in the proxmox plugin via
// `plugin_toolkit::endpoint_resource!`.
pub mod scheduler_runs;
/// Foreign-schema introspection and the `schema.*` view (parses TOML config). Gated by the default-on `config` feature so a thin plugin —
/// which reaches `db` via `notifications` but never reads a config file —
/// does not link a TOML parser.
#[cfg(feature = "config")]
pub mod schema;
pub mod schema_databases;
pub mod settings;
/// Daemon startup: migrations + API key loading (reads TOML config). Gated by the default-on `config` feature so a thin plugin —
/// which reaches `db` via `notifications` but never reads a config file —
/// does not link a TOML parser.
#[cfg(feature = "config")]
pub mod startup;
pub mod system_ids;
pub mod tool_mappings;

use anyhow::{Context, Result};
use contract::config::APP_DB_FILE;
use rusqlite::Connection;

// Re-export so downstream native crates can name `db::Connection` without
// taking a direct rusqlite dep.
pub use rusqlite::Connection as Conn;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Mutex;

/// Tracks which DB paths have already had `apply_schema` + `run_pending_migrations`
/// run in this process. Subsequent opens of the same path skip both — the schema
/// only needs to be ensured once per process lifetime, and re-running on every
/// open is a hot-path cost (CREATE TABLE IF NOT EXISTS × ~30 tables + a
/// `user_version` probe) that adds up fast in long-running services like
/// `mcp-serve`, where every tool dispatch opens a connection.
static SCHEMA_INITIALIZED: Mutex<Option<HashSet<std::path::PathBuf>>> = Mutex::new(None);

fn ensure_schema_once(conn: &Connection, path: &Path) -> Result<()> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    {
        let mut guard = SCHEMA_INITIALIZED.lock().unwrap();
        let set = guard.get_or_insert_with(HashSet::new);
        if set.contains(&canonical) {
            return Ok(());
        }
    }
    apply_schema(conn)?;
    run_pending_migrations(conn)?;
    SCHEMA_INITIALIZED
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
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
    "query".to_string()
}

/// Apply the standard SQLite tuning PRAGMAs to a freshly-opened connection.
///
/// Centralized so every open path (encrypted, unencrypted, in-memory tests)
/// gets the same configuration — change once, applied everywhere.
///
/// All values here are mirrored by the compile-time `SQLITE_DEFAULT_*` defines
/// in `.cargo/config.toml::LIBSQLITE3_FLAGS`. The runtime PRAGMAs make the
/// configuration explicit on every connection (and survive a future build
/// without those defines), while the compile-time defaults catch any code path
/// that forgets to call this helper.
/// How long a connection waits for a held lock before returning SQLITE_BUSY.
/// Set on every fresh connection immediately after open, before any
/// lock-taking statement (key check, journal_mode). See open().
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(5000);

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

/// Register scalar SQL functions available on EVERY connection. `uuidv7()` is
/// the single source of truth for minting a time-ordered UUIDv7
/// (`utils::id::new`). It is used both by backfill migrations
/// (`UPDATE t SET uuidv7 = uuidv7() WHERE uuidv7 IS NULL`) and by per-table
/// `AFTER INSERT` triggers that self-mint `uuidv7` on new rows.
///
/// Because triggers fire on ordinary daemon connections (not just during
/// migration), the function MUST be registered on every open path — hence this
/// lives in `apply_tuning_pragmas`, which every open path (encrypted,
/// unencrypted, in-memory tests) calls. Registered NON-deterministic (default
/// flags) so SQLite calls it once PER ROW; idempotent (re-registration just
/// replaces the binding).
fn register_sql_functions(conn: &Connection) -> Result<()> {
    conn.create_scalar_function(
        "uuidv7",
        0,
        rusqlite::functions::FunctionFlags::empty(),
        |_ctx| Ok(utils::id::new()),
    )
    .context("failed to register uuidv7() SQL function")?;
    // `orca_id(x)`: `x` in the canonical form `utils::id::Id` accepts, or NULL
    // when it is not an id. Lets id-repair migrations share the one id rule.
    conn.create_scalar_function(
        "orca_id",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(ctx
                .get::<Option<String>>(0)?
                .and_then(|s| s.parse::<utils::id::Id>().ok())
                .map(utils::id::Id::into_string))
        },
    )
    .context("failed to register orca_id() SQL function")?;
    // `orca_id_recover(x)`: `x` recovered from any unambiguous UUID spelling
    // (`Id::recover`), or NULL. For repairing stored ids only.
    conn.create_scalar_function(
        "orca_id_recover",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(ctx
                .get::<Option<String>>(0)?
                .and_then(|s| utils::id::Id::recover(&s))
                .map(utils::id::Id::into_string))
        },
    )
    .context("failed to register orca_id_recover() SQL function")?;
    // `orca_log_id_repair(table, column, old, new)`: logs one id rewrite, or a
    // dropped id (row purged or reference cleared) when `new` is NULL. Returns 1
    // so `count()` drives it per row: `execute_batch` steps a SELECT only once.
    conn.create_scalar_function(
        "orca_log_id_repair",
        4,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8,
        |ctx| {
            let table = ctx.get::<String>(0)?;
            let column = ctx.get::<String>(1)?;
            let old = ctx.get::<Option<String>>(2)?;
            match ctx.get::<Option<String>>(3)? {
                Some(new) => tracing::warn!(table, column, ?old, new, "repaired id"),
                None => tracing::warn!(table, column, ?old, "dropped unrecoverable id"),
            }
            Ok(1)
        },
    )
    .context("failed to register orca_log_id_repair() SQL function")?;
    Ok(())
}

/// SQLCipher-specific tuning. MUST be called BEFORE `PRAGMA key` — these
/// settings affect how the key is derived and how pages are protected, and
/// SQLCipher locks them in once the key is set.
/// The test-speed switch. True only in a debug/test build with
/// `ORCA_TEST_FAST_KDF` set. Release builds compile `cfg!(debug_assertions)` to
/// `false`, so this is a hard `false` in production regardless of the
/// environment — the env var can never weaken a shipped binary.
///
/// Governs two independent, cost-only relaxations, both safe because test DBs
/// are ephemeral tempdirs never read by production:
///   - KDF strength (see `apply_cipher_pragmas` / `kdf_iter_value`).
///   - on-disk durability (see `durability_pragmas`): the suite opens hundreds
///     of fresh temp DBs, each replaying ~100 migrations as committed
///     transactions; under `synchronous = FULL` that is a real `F_FULLFSYNC`
///     barrier per commit (~10-100ms each on APFS), and dozens of those
///     serialize at the disk under nextest's parallelism. A crashed test just
///     discards its temp DB, so durability buys nothing there.
fn fast_test_mode() -> bool {
    cfg!(debug_assertions) && std::env::var_os("ORCA_TEST_FAST_KDF").is_some()
}

/// journal/synchronous pragmas. Production is durable: a `DELETE` rollback
/// journal (a real file, fsynced) with `synchronous = FULL`. `fast` (debug/test
/// only) uses a `MEMORY` rollback journal with `synchronous = OFF`, which drops
/// TWO costs the suite pays on hundreds of ephemeral temp-DB opens (each
/// replaying ~100 migrations as committed transactions):
///   - the per-commit `F_FULLFSYNC` barrier (`synchronous = OFF`), ~10-100ms
///     each on APFS, dozens serializing at the disk under nextest parallelism;
///   - the rollback-journal FILE create/write/unlink per transaction
///     (`journal_mode = MEMORY` keeps it in RAM).
///
/// Both are safe ONLY because test DBs are throwaway tempdirs: a crashed test
/// discards its DB, so on-disk durability buys nothing. `MEMORY` is a
/// per-connection override that does NOT change the file-header journal mode, so
/// `ensure_rollback_journal`'s persistent WAL→DELETE escape (it explicitly sets
/// and re-reads DELETE) is unaffected. NEVER WAL in either arm (SQLCipher + WAL
/// multi-connection short-reads the -shm; see `apply_tuning_pragmas`). Pure so
/// both arms are unit-testable — see `durability_pragmas_selects_by_flag`.
fn durability_pragmas(fast: bool) -> &'static str {
    if fast {
        "PRAGMA journal_mode = MEMORY; PRAGMA synchronous = OFF;"
    } else {
        "PRAGMA journal_mode = DELETE; PRAGMA synchronous = FULL;"
    }
}

/// The journal_mode a fresh connection reports under the current build/env —
/// `MEMORY` in fast test mode, `DELETE` otherwise. Lets tests assert the open
/// path's journal without hard-coding one arm (which would go dead under CI's
/// `ORCA_TEST_FAST_KDF`).
#[cfg(test)]
fn expected_open_journal_mode() -> &'static str {
    if fast_test_mode() { "memory" } else { "delete" }
}

/// PBKDF2 iteration count for SQLCipher. Production uses 64000; `fast` (debug/test
/// only) drops to 4000. Pure so both arms are unit-testable without the env or a
/// real DB open — see `kdf_iter_value_selects_by_flag`.
fn kdf_iter_value(fast: bool) -> u32 {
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

/// Open an encrypted SQLCipher connection WITHOUT applying orca.db's schema or
/// migrations. For SEPARATE databases (e.g. `metrics.db`) that own their own
/// schema. Reuses orca's cipher pragmas + the shared `.db_key`, so every orca
/// database is encrypted with one key.
pub fn open_encrypted(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let conn = Connection::open(path).context("failed to open database")?;

    // Set the busy timeout FIRST, before any statement that can take a lock.
    // Both the key-verification read (`PRAGMA user_version`, below) and
    // `PRAGMA journal_mode = DELETE` (in apply_tuning_pragmas) acquire a
    // database lock; without an active busy timeout they fail *instantly* with
    // SQLITE_BUSY the moment another connection holds a write lock. On a
    // write-busy host (observed on frigg: proxmox plugin + replication ticks)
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
    let key_hex = load_or_create_key()?;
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

/// Open (or create) the encrypted orca database at `path` and apply its schema
/// and any pending migrations. Key is loaded from `.db_key` on first call;
/// generated and stored if not found. The database file lives at
/// `~/.orca/orca.db` by default.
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

/// Run `fut` with `path` as the active DB-path override. Every `open_default()`
/// call inside the future (and inside any task spawned from it) sees `path`.
/// Used by integration tests to isolate against an ephemeral SQLite file.
pub fn with_db_path<F>(
    path: std::path::PathBuf,
    fut: F,
) -> tokio::task::futures::TaskLocalFuture<std::path::PathBuf, F>
where
    F: std::future::Future,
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
pub fn task_db_path_snapshot() -> Option<std::path::PathBuf> {
    TASK_DB_PATH.try_with(|p| p.clone()).ok()
}

/// Legacy: set a per-thread DB path override. Prefer `with_db_path` — this
/// breaks the moment a handler awaits and resumes on another worker thread.
pub fn set_thread_db_path(path: Option<&str>) {
    THREAD_DB_PATH.with(|p| *p.borrow_mut() = path.map(|s| s.to_string()));
}

/// Run `f` with the thread-local DB-path override pinned to `path`, restoring
/// the previous value on return (or unwind). Use this from synchronous tests
/// of tool bodies that call `open_default()` — it removes the
/// `set_thread_db_path(Some)…set_thread_db_path(None)` book-keeping and is
/// panic-safe, so a failing assertion never leaks the override into the next
/// test on the same thread.
///
/// For `async fn` tests, keep using `with_db_path`, which uses a task-local
/// that survives executor thread hops.
pub fn with_thread_db_path<F, R>(path: &std::path::Path, f: F) -> R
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
    if let Ok(path) = TASK_DB_PATH.try_with(|p| p.clone()) {
        return open_unencrypted(&path);
    }
    if let Some(path) = THREAD_DB_PATH.with(|p| p.borrow().clone()) {
        return open_unencrypted(std::path::Path::new(&path));
    }
    if let Ok(path) = std::env::var("ORCA_DB_PATH") {
        return open_unencrypted(std::path::Path::new(&path));
    }
    // Canonical resolver: honors $ORCA_HOME (was dirs::home_dir(), which ignored
    // it — so a custom $ORCA_HOME left the DB behind in $HOME/.orca).
    let path = contract::config::state_dir()?.join(APP_DB_FILE);
    open(&path)
}

/// Ensure the on-disk database uses a rollback journal (DELETE), not WAL.
///
/// `journal_mode` is a PERSISTENT property of the database file. Converting an
/// existing WAL database to DELETE requires exclusive access: if any other
/// connection already holds the WAL open, `PRAGMA journal_mode=DELETE` silently
/// leaves it in WAL (the pragma returns "wal" and nothing changes). Per-open
/// tuning in [`apply_tuning_pragmas`] therefore CANNOT be relied on to convert
/// an existing WAL db at daemon boot — many connections open near-simultaneously
/// and the conversion loses the race, leaving the file in WAL and every fresh
/// open failing with SQLITE_IOERR_SHORT_READ (522).
///
/// Call this ONCE at daemon startup, before the pool or any background task
/// opens a connection, so the conversion runs uncontested. Idempotent: a no-op
/// on an already-DELETE or freshly-created database. Verifies the result and
/// errors if the file is still WAL (which means the call-ordering contract was
/// violated — something opened the db first).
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

/// Open an unencrypted SQLite database (used for testing via `ORCA_DB_PATH`).
pub fn open_unencrypted(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path).context("failed to open unencrypted database")?;
    // Match open(): busy timeout before any lock-taking pragma. See open().
    conn.busy_timeout(BUSY_TIMEOUT)
        .context("failed to set busy_timeout")?;
    apply_tuning_pragmas(&conn)?;
    ensure_schema_once(&conn, path)?;
    Ok(conn)
}

// ── Migrations ───────────────────────────────────────────────────────────────

/// Direction to migrate: one step up or one step down.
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
            (s.to_string(), "up")
        } else if let Some(s) = name.strip_suffix(".down.sql") {
            (s.to_string(), "down")
        } else {
            continue;
        };
        let body = f.contents_utf8().map(|s| s.to_string()).unwrap_or_default();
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
                slug: slug.to_string(),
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

/// Ensure the `schema_migrations` tracking table exists, and bootstrap from
/// the legacy `PRAGMA user_version` scheme on first run.
///
/// Pre-2026-05-13 the runner stored the highest applied version in
/// `user_version` (a u32). The squash baseline left existing DBs at v26.
/// On first encounter with this code, we create `schema_migrations` and
/// (if user_version > 0) seed a marker row at version 0 representing
/// "everything in apply_schema is already applied" — that way newly added
/// timestamp-versioned migrations all run, and we never re-attempt v1..v26.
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
    Ok(n.max(0) as u32)
}

/// Run pending up-migrations automatically after `apply_schema`. Idempotent.
fn run_pending_migrations(conn: &Connection) -> Result<()> {
    migrate(conn, MigrateDirection::Up, usize::MAX)?;
    system_ids::repair_mount_hosts(conn)?;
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
    sql.lines()
        .take_while(|l| l.trim_start().starts_with("--") || l.trim().is_empty())
        .any(|l| l.contains(TOLERATE_MISSING_TABLE))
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

    let applied: std::collections::HashSet<i64> = {
        let mut stmt = conn.prepare("SELECT version FROM schema_migrations")?;
        let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
        rows.filter_map(|r| r.ok()).collect()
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
                if let Err(e) = conn.execute_batch(&m.up) {
                    let msg = e.to_string().to_lowercase();
                    // A failure inside the migration's own transaction undid
                    // everything it did, so nothing here counts as applied.
                    if !conn.is_autocommit() {
                        conn.execute_batch("ROLLBACK")?;
                        return Err(anyhow::anyhow!(
                            "migration {} ({}) failed and was rolled back: {e}",
                            m.version,
                            m.slug
                        ));
                    }
                    if msg.contains("duplicate column") || msg.contains("already exists") {
                        // Column/table already present — idempotent, mark as done.
                    } else if tolerates_missing_table(&m.up) && msg.contains("no such table") {
                        // A rename-style migration whose source table is absent
                        // because the baseline already creates the target name.
                        // Opt-in per migration (see `tolerates_missing_table`):
                        // "no such table" is a real failure everywhere else.
                    } else {
                        return Err(anyhow::anyhow!(
                            "migration {} ({}) failed: {e}",
                            m.version,
                            m.slug
                        ));
                    }
                }
                let now = utils::time::now().unix_seconds();
                conn.execute(
                    "INSERT INTO schema_migrations (version, slug, applied_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![m.version, m.slug, now],
                )?;
                eprintln!("  ↑  {} {}", m.version, m.slug);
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
                match &m.down {
                    Some(sql) => {
                        conn.execute_batch(sql)?;
                        eprintln!("  ↓  {} {}", m.version, m.slug);
                    }
                    None => {
                        eprintln!(
                            "  ~  {} {}: no down migration — clearing tracking row only",
                            m.version, m.slug
                        );
                    }
                }
                conn.execute(
                    "DELETE FROM schema_migrations WHERE version = ?1",
                    rusqlite::params![m.version],
                )?;
            }
        }
    }

    schema_version(conn)
}

// ── Schema ───────────────────────────────────────────────────────────────────

fn apply_schema(conn: &Connection) -> Result<()> {
    // Consolidated v2 baseline (2026-05-20 squash) — folds the previous v1
    // baseline + every timestamp-versioned migration that landed between
    // 2026-05-13 and 2026-05-17 into a single CREATE-IF-NOT-EXISTS bundle.
    // Future schema changes go back into `projects/db/migrations/` as new
    // timestamp-versioned `.up.sql` / `.down.sql` pairs.
    //
    // Why the squash: keeping 13 pre-prod migrations around makes every
    // fresh install replay them in order, and locks the column shapes for
    // mesh_peers + mesh_self into a sequence of ALTER TABLEs rather than the
    // intended final CREATE. Window closes the moment a non-Scott peer
    // joins the mesh (= the first time we have to honour replay history).
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS learning_progress (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS session_events (
            id          TEXT PRIMARY KEY,
            session     TEXT NOT NULL,
            project     TEXT,
            timestamp   TEXT NOT NULL,
            role        TEXT,
            agent       TEXT,
            content     TEXT,
            important   INTEGER NOT NULL DEFAULT 0,
            tags        TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_se_session   ON session_events(session);
        CREATE INDEX IF NOT EXISTS idx_se_project   ON session_events(project);
        CREATE INDEX IF NOT EXISTS idx_se_important ON session_events(important);
        CREATE INDEX IF NOT EXISTS idx_se_timestamp ON session_events(timestamp);

        CREATE VIRTUAL TABLE IF NOT EXISTS session_events_fts
            USING fts5(id UNINDEXED, content, content='session_events', content_rowid='rowid');

        CREATE TRIGGER IF NOT EXISTS se_fts_insert
            AFTER INSERT ON session_events BEGIN
                INSERT INTO session_events_fts(rowid, id, content)
                VALUES (new.rowid, new.id, new.content);
            END;

        CREATE TRIGGER IF NOT EXISTS se_fts_delete
            AFTER DELETE ON session_events BEGIN
                INSERT INTO session_events_fts(session_events_fts, rowid, id, content)
                VALUES ('delete', old.rowid, old.id, old.content);
            END;

        CREATE TABLE IF NOT EXISTS mcp_servers (
            name       TEXT PRIMARY KEY,
            command    TEXT NOT NULL,
            args       TEXT NOT NULL DEFAULT '[]',
            env        TEXT NOT NULL DEFAULT '{}',
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS mcp_tool_mappings (
            orca_tool       TEXT PRIMARY KEY,
            mcp_name        TEXT NOT NULL REFERENCES mcp_servers(name) ON DELETE CASCADE,
            external_tool   TEXT NOT NULL,
            match_type      TEXT NOT NULL DEFAULT 'explicit',
            confidence      REAL,
            enabled         INTEGER NOT NULL DEFAULT 1,
            created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            verified_at     TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_mtm_mcp     ON mcp_tool_mappings(mcp_name);
        CREATE INDEX IF NOT EXISTS idx_mtm_enabled ON mcp_tool_mappings(enabled);

        CREATE TABLE IF NOT EXISTS schema_databases (
            name         TEXT PRIMARY KEY,
            host         TEXT,
            port         INTEGER,
            user         TEXT NOT NULL DEFAULT '',
            password     TEXT NOT NULL DEFAULT '',
            database     TEXT NOT NULL DEFAULT '',
            container    TEXT,
            domains_file TEXT,
            driver       TEXT NOT NULL DEFAULT 'mysql',
            enabled      INTEGER NOT NULL DEFAULT 1,
            created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS openapi_specs (
            name        TEXT PRIMARY KEY,
            url         TEXT,
            source_mcp  TEXT,
            spec_json   TEXT,
            cached_at   TEXT,
            enabled     INTEGER NOT NULL DEFAULT 1,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        -- docker_runtimes, proxmox_endpoints, homeassistant_endpoints,
        -- ntfy_endpoints, and dockge_endpoints all live in their respective
        -- plugins via
        -- `plugin_toolkit::endpoint_resource!`, registered through the
        -- SchemaFragment inventory (applied below).

        CREATE TABLE IF NOT EXISTS plugins (
            id                TEXT PRIMARY KEY,
            manifest_path     TEXT NOT NULL,
            tier              TEXT NOT NULL DEFAULT 'personal',
            -- Transport columns (mcp_command/mcp_args/mcp_env/mcp_url/mcp_token_env)
            -- and `mode` are dropped by migrations:
            --   20260530130000__plugins_drop_mode
            --   20260530140000__plugins_drop_mcp_transport
            -- Kept in CREATE TABLE so fresh + migrated dbs converge on the same
            -- final schema after migrations run.
            mcp_command       TEXT,
            mcp_args          TEXT NOT NULL DEFAULT '[]',
            mcp_env           TEXT NOT NULL DEFAULT '{}',
            mcp_url           TEXT,
            mcp_token_env     TEXT,
            context_injection TEXT NOT NULL DEFAULT 'minimal',
            command_map       TEXT NOT NULL DEFAULT '{}',
            mode              TEXT NOT NULL DEFAULT 'orca',
            nav_links         TEXT NOT NULL DEFAULT '[]',
            search_tools      TEXT NOT NULL DEFAULT '[]',
            specs_dir         TEXT,
            enabled           INTEGER NOT NULL DEFAULT 1,
            created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS plugin_credentials (
            plugin_id  TEXT NOT NULL,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            synced_at  TEXT,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (plugin_id, key)
        );

        CREATE TABLE IF NOT EXISTS plugin_data (
            plugin_id  TEXT NOT NULL,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (plugin_id, key)
        );

        CREATE TABLE IF NOT EXISTS plugin_deps (
            parent_id  TEXT NOT NULL,
            dep_id     TEXT NOT NULL,
            PRIMARY KEY (parent_id, dep_id)
        );

        CREATE TABLE IF NOT EXISTS plugin_types (
            plugin_id        TEXT NOT NULL,
            plugin_namespace TEXT NOT NULL DEFAULT '',
            type_name      TEXT NOT NULL,
            fq_type_id     TEXT NOT NULL UNIQUE,
            schema_version TEXT NOT NULL,
            schema_json    TEXT NOT NULL,
            sensitivity    TEXT NOT NULL DEFAULT 'general'
                           CHECK (sensitivity IN ('general','sensitive')),
            declared_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (plugin_id, type_name)
        );
        CREATE INDEX IF NOT EXISTS idx_plugin_types_fq ON plugin_types(fq_type_id);

        CREATE TABLE IF NOT EXISTS plugin_tools (
            plugin_id        TEXT NOT NULL,
            plugin_namespace TEXT NOT NULL DEFAULT '',
            name             TEXT NOT NULL,
            fq_name          TEXT NOT NULL UNIQUE,
            description      TEXT NOT NULL,
            input_schema     TEXT NOT NULL,
            sensitivity      TEXT NOT NULL DEFAULT 'general'
                             CHECK (sensitivity IN ('general','sensitive')),
            declared_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (plugin_id, name)
        );
        CREATE INDEX IF NOT EXISTS idx_plugin_tools_fq ON plugin_tools(fq_name);

        CREATE TABLE IF NOT EXISTS plugin_installs (
            system_id         TEXT NOT NULL,
            plugin_id         TEXT NOT NULL,
            channel           TEXT NOT NULL DEFAULT 'latest'
                              CHECK (channel IN ('latest','latest-rc','locked')),
            locked_version    TEXT,
            desired_version   TEXT,
            installed_version TEXT,
            installed_at      TEXT,
            updated_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (system_id, plugin_id),
            CHECK (channel != 'locked' OR locked_version IS NOT NULL)
        );
        CREATE INDEX IF NOT EXISTS idx_plugin_installs_plugin ON plugin_installs(plugin_id);

        CREATE TABLE IF NOT EXISTS oauth_tokens (
            service       TEXT PRIMARY KEY,
            access_token  TEXT NOT NULL,
            refresh_token TEXT,
            expires_at    TEXT,
            updated_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS llm_providers (
            name       TEXT PRIMARY KEY,
            url        TEXT NOT NULL,
            kind       TEXT NOT NULL DEFAULT 'lmstudio',
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS models (
            id         TEXT PRIMARY KEY,
            provider   TEXT NOT NULL,
            endpoint   TEXT,
            model_name TEXT NOT NULL,
            is_default INTEGER NOT NULL DEFAULT 0,
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );
        CREATE UNIQUE INDEX IF NOT EXISTS models_one_default
            ON models(is_default) WHERE is_default = 1;

        CREATE TABLE IF NOT EXISTS doc_roots (
            name        TEXT PRIMARY KEY,
            path        TEXT NOT NULL,
            description TEXT,
            enabled     INTEGER NOT NULL DEFAULT 1,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );
        -- doc_roots ships empty. Users register their own via `fs.roots.create`.

        CREATE TABLE IF NOT EXISTS doc_ignore_patterns (
            pattern    TEXT PRIMARY KEY,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );
        INSERT OR IGNORE INTO doc_ignore_patterns (pattern) VALUES
            ('.git'), ('node_modules'), ('target'), ('.next'), ('dist'),
            ('build'), ('vendor'), ('.trash'), ('logs'), ('memory'),
            ('plugins'), ('.turbo'), ('coverage'), ('out'), ('.cache');

        CREATE TABLE IF NOT EXISTS settings (
            key        TEXT PRIMARY KEY,
            value      TEXT NOT NULL,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        -- Typed boolean toggles. Schema enforces enabled IN (0,1); promoted
        -- out of settings so readers don't parse free-form TEXT.
        CREATE TABLE IF NOT EXISTS feature_flags (
            name       TEXT PRIMARY KEY,
            enabled    INTEGER NOT NULL CHECK (enabled IN (0, 1)),
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );
        INSERT OR IGNORE INTO feature_flags (name, enabled) VALUES
            ('fs.allow_unrestricted',      0),
            ('ui.enabled',                 1),
            ('auth.public_signup_enabled', 0);

        CREATE TABLE IF NOT EXISTS profiles (
            id              TEXT PRIMARY KEY,
            name            TEXT NOT NULL,
            owner_user_id   TEXT NOT NULL,
            description     TEXT,
            created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            UNIQUE (owner_user_id, name)
        );
        CREATE INDEX IF NOT EXISTS idx_profiles_owner ON profiles(owner_user_id);

        CREATE TABLE IF NOT EXISTS profile_shares (
            profile_id  TEXT NOT NULL,
            user_id     TEXT NOT NULL,
            role        TEXT NOT NULL CHECK (role IN ('viewer','collaborator')),
            shared_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (profile_id, user_id),
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_profile_shares_user ON profile_shares(user_id);

        CREATE TABLE IF NOT EXISTS user_active_profile (
            user_id     TEXT PRIMARY KEY,
            profile_id  TEXT NOT NULL,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS profile_credentials (
            profile_id  TEXT NOT NULL,
            key         TEXT NOT NULL,
            value       TEXT NOT NULL,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (profile_id, key),
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS secrets (
            name        TEXT PRIMARY KEY,
            backend     TEXT NOT NULL,
            ref_path    TEXT NOT NULL DEFAULT '',
            description TEXT,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        -- mesh_discovery: mDNS / manual-probe seen peers, keyed by ed25519
        -- bootstrap pubkey fingerprint (stable across restarts and IP changes).
        -- state = 'unclaimed' (no mesh CA) or 'mesh:<mesh_id>' (member of a mesh).
        -- can_invite = 1 iff that peer advertises it has the mesh CA private key
        -- AND has self_secure=true. Auto-offer scheduler only targets state=unclaimed.
        CREATE TABLE IF NOT EXISTS mesh_discovery (
            pubkey_fp     TEXT PRIMARY KEY,
            peer_id       TEXT,
            hostname      TEXT NOT NULL,
            addr          TEXT NOT NULL,
            port          INTEGER NOT NULL,
            state         TEXT NOT NULL,
            can_invite    INTEGER NOT NULL DEFAULT 0,
            first_seen_at INTEGER NOT NULL,
            last_seen_at  INTEGER NOT NULL
        );

        -- mesh_pending_offers: outstanding pairing offers in either direction.
        -- direction='out' rows are offers WE pushed (inviter side); 'in' rows
        -- are offers WE received and are waiting for the user to `orca mesh accept`
        -- with the matching code. code_hash is sha256(code) so the raw code
        -- only lives in human memory + the wire blob.
        CREATE TABLE IF NOT EXISTS mesh_pending_offers (
            offer_id        TEXT PRIMARY KEY,
            direction       TEXT NOT NULL CHECK (direction IN ('in','out')),
            peer_pubkey_fp  TEXT NOT NULL,
            peer_hostname   TEXT NOT NULL,
            peer_addr       TEXT NOT NULL,
            peer_port       INTEGER NOT NULL,
            code_hash       TEXT NOT NULL,
            mesh_ca_cert_pem TEXT,
            inviter_peer_id TEXT,
            mesh_id          TEXT,
            expires_at      INTEGER NOT NULL,
            created_at      INTEGER NOT NULL,
            code_plain      TEXT,
            -- CSV of the inviter's self-advertised reachable addresses. The
            -- joiner tries each (pinned to peer_pubkey_fp) for join-confirm, so
            -- re-pair works even when the TLS source IP is a tunnel address
            -- rather than the inviter's bootstrap listener. Added by migration
            -- 20260716120000.
            candidate_addrs TEXT NOT NULL DEFAULT ''
        );
        CREATE INDEX IF NOT EXISTS idx_mesh_pending_offers_fp
            ON mesh_pending_offers (peer_pubkey_fp, direction);

        -- mesh_peers: paired members of the mesh. `peer_port` is the peer's mesh
        -- listen port (one port, many addresses); departed_at marks a peer that
        -- ran `orca mesh leave` and is no longer trusted until re-paired.
        --
        -- NOTE: `peer_addr` is the pre-cleanup scalar primary address. Migration
        -- 20260729000000 backfills it into `mesh_peer_addresses` (the multi-route
        -- source of truth) and DROPs the column. The baseline keeps it so the
        -- migration's backfill+drop has a column to read on a fresh DB. Peer
        -- reachability lives in `mesh_peer_addresses`; `peer_port` stays (a single
        -- listen port is a peer property, not an address smell).
        CREATE TABLE IF NOT EXISTS mesh_peers (
            peer_id       TEXT PRIMARY KEY,
            peer_hostname TEXT NOT NULL,
            peer_addr     TEXT NOT NULL DEFAULT '',
            peer_port     INTEGER NOT NULL DEFAULT 12002,
            pubkey_fp     TEXT,
            ca_cert_pem   TEXT NOT NULL,
            first_seen_at INTEGER NOT NULL,
            last_seen_at  INTEGER NOT NULL,
            departed_at   INTEGER
        );

        CREATE TABLE IF NOT EXISTS mesh_trust (
            peer_id      TEXT PRIMARY KEY REFERENCES mesh_peers(peer_id) ON DELETE CASCADE,
            local_secure INTEGER NOT NULL DEFAULT 0,
            peer_secure  INTEGER NOT NULL DEFAULT 0,
            set_at       INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS mesh_self (
            id                       INTEGER PRIMARY KEY CHECK (id = 1),
            self_secure              INTEGER NOT NULL DEFAULT 0,
            mesh_id                   TEXT,
            ca_previous_expires_at   INTEGER,
            set_at                   INTEGER NOT NULL
        );

        -- Config store: typed, host-owned rows that drive the scheduler,
        -- services, backups, NFS watches, chown sweeps, etc.
        CREATE TABLE IF NOT EXISTS config_rows (
            id          TEXT PRIMARY KEY,
            host_owner  TEXT NOT NULL,
            noun        TEXT NOT NULL,
            name        TEXT NOT NULL,
            json        TEXT NOT NULL,
            is_replica  INTEGER NOT NULL DEFAULT 0,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_by  TEXT NOT NULL DEFAULT 'local',
            UNIQUE (noun, name, host_owner)
        );
        CREATE INDEX IF NOT EXISTS idx_config_rows_noun  ON config_rows(noun);
        CREATE INDEX IF NOT EXISTS idx_config_rows_owner ON config_rows(host_owner);

        -- Command-log for delete replication. A hard DELETE of any replicated
        -- row also appends a durable op here; the op replicates (LWW on
        -- stamp_ms) so peers replay it and physically remove their own copy,
        -- instead of gossiping the still-live row back and resurrecting it. See
        -- replication_ops.rs. op_id is a uuidv7; (entity, key_val) is the
        -- last-write-wins register key; op is 'delete' | 'upsert'.
        CREATE TABLE IF NOT EXISTS replication_ops (
            op_id     TEXT PRIMARY KEY,
            entity    TEXT NOT NULL,
            key_col   TEXT NOT NULL,
            key_val   TEXT NOT NULL,
            op        TEXT NOT NULL,
            origin    TEXT NOT NULL,
            stamp_ms  INTEGER NOT NULL,
            UNIQUE (entity, key_val)
        );
        CREATE INDEX IF NOT EXISTS idx_replication_ops_pending
            ON replication_ops(op) WHERE op = 'delete';

        CREATE TABLE IF NOT EXISTS config_history (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            row_id      TEXT NOT NULL,
            prior_json  TEXT NOT NULL,
            changed_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            changed_by  TEXT NOT NULL DEFAULT 'local'
        );
        CREATE INDEX IF NOT EXISTS idx_config_history_row ON config_history(row_id);

        CREATE TABLE IF NOT EXISTS config_schemas (
            noun             TEXT PRIMARY KEY,
            schema_json      TEXT NOT NULL,
            sensitive_fields TEXT NOT NULL DEFAULT '[]',
            registered_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        -- Scheduler run history — one row per periodic-loop tick.
        CREATE TABLE IF NOT EXISTS scheduler_runs (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            job_name    TEXT NOT NULL,
            started_at  TEXT NOT NULL,
            finished_at TEXT NOT NULL,
            ok          INTEGER NOT NULL,
            error       TEXT,
            duration_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_scheduler_runs_job_started
            ON scheduler_runs(job_name, started_at DESC);

        -- host_addressing: this host's multi-channel routes (display name,
        -- LAN v4/v6, Tailscale, FQDN, …). PK = (key, value) so a dual-homed
        -- host can store every valid address of a kind as an equal row (e.g.
        -- both a wired and a wireless LAN IPv4). Rebuilt by the host_identity
        -- refresh job. Mirrors the dial-target snapshot mesh/ping shares with
        -- peers.
        --
        -- NOTE: `key`/`detected_at` are the pre-cleanup names; migration
        -- 20260728000000 renames them to `kind`/`last_seen_at` to match the
        -- shared `Route` model + `mesh_peer_addresses`. The baseline keeps the
        -- old names so migration 20260715120000 (which rebuilds this table and
        -- reads `key`/`detected_at`) still works on a fresh DB; the rename runs
        -- last and converges every DB on the clean names.
        CREATE TABLE IF NOT EXISTS host_addressing (
            key         TEXT NOT NULL,
            value       TEXT NOT NULL,
            source      TEXT NOT NULL,
            detected_at INTEGER NOT NULL,
            PRIMARY KEY (key, value)
        );

        -- mesh_peer_addresses: per-peer multi-channel address records, mirrored
        -- in via mesh/ping. Augments mesh_peers (which holds a single primary
        -- addr) with every kind we've seen.
        CREATE TABLE IF NOT EXISTS mesh_peer_addresses (
            peer_id      TEXT NOT NULL,
            kind         TEXT NOT NULL,
            value        TEXT NOT NULL,
            source       TEXT NOT NULL,
            last_seen_at INTEGER NOT NULL,
            PRIMARY KEY (peer_id, kind, value),
            FOREIGN KEY (peer_id) REFERENCES mesh_peers(peer_id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_mesh_peer_addresses_peer
            ON mesh_peer_addresses(peer_id);

        -- claim_identity: stable orca UUIDv7 per non-peer child a host runs
        -- (docker container, proxmox vm/lxc). Natural-key columns
        -- (provider, provider_instance, kind, native_id) are searchable
        -- ATTRIBUTES for correlation; `uuid` is a minted UUIDv7, never derived
        -- from them. See migration 20260716000000.
        CREATE TABLE IF NOT EXISTS claim_identity (
            provider          TEXT NOT NULL,
            provider_instance TEXT NOT NULL,
            kind              TEXT NOT NULL,
            native_id         TEXT NOT NULL,
            uuid              TEXT NOT NULL,
            minted_at         INTEGER NOT NULL,
            PRIMARY KEY (provider, provider_instance, kind, native_id)
        );
        CREATE INDEX IF NOT EXISTS idx_claim_identity_uuid ON claim_identity(uuid);

        -- REST/MCP API bearer tokens. token_hash is sha256(plaintext); the
        -- raw token is returned exactly once from auth.token_create and is
        -- never recoverable from the DB. See project_rest_auth_design.md.
        CREATE TABLE IF NOT EXISTS api_tokens (
            id           TEXT PRIMARY KEY,
            name         TEXT NOT NULL UNIQUE,
            token_hash   TEXT NOT NULL UNIQUE,
            role         TEXT NOT NULL CHECK (role IN ('admin','read')),
            created_at   TEXT NOT NULL,
            last_used_at TEXT,
            expires_at   TEXT,
            -- Issuing user. NULL for tokens minted before user binding existed
            -- (pre-2026-05-29). New tokens record the authenticated operator
            -- so REST bearer-auth produces a CallerIdentity for mesh/exec
            -- caller-token minting. See [[project-remote-exec-full-fix]] S4.
            user_id      TEXT,
            -- Opt-in: a read token with can_mutate = 1 may invoke DATA_MUTATION
            -- tools that would otherwise need admin. Never reaches control-plane
            -- admin tools. Default off. See 20260707000000__auth_can_mutate.
            can_mutate   INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_api_tokens_hash ON api_tokens(token_hash);

        -- Web-UI account auth. Per project_rest_auth_v2.md:
        --   * username UNIQUE is case-insensitive — username_lower is the canonical key.
        --   * password_hash is argon2id (encoded form: \"$argon2id$...\").
        --   * sessions slide on every authenticated request (last_used_at, expires_at refresh).
        -- users is ONE shared pool replicated across every paired host (any host
        -- may write; last-write-wins on `updated_at`), so any admin can sign in
        -- on any machine/UI. See project_unified_mesh_state.md (shared policy).
        CREATE TABLE IF NOT EXISTS users (
            id                  TEXT PRIMARY KEY,
            username            TEXT NOT NULL,
            username_lower      TEXT NOT NULL UNIQUE,
            password_hash       TEXT NOT NULL,
            role                TEXT NOT NULL CHECK (role IN ('admin','member')),
            created_at          TEXT NOT NULL,
            password_updated_at TEXT NOT NULL,
            updated_at          TEXT NOT NULL DEFAULT '1970-01-01T00:00:00Z',
            -- Optional contact address for per-user notification routing. NULL
            -- until set; replicated with the row. See 20260914000000__users_email.
            email               TEXT
        );

        CREATE TABLE IF NOT EXISTS sessions (
            id           TEXT PRIMARY KEY,
            user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at   TEXT NOT NULL,
            last_used_at TEXT NOT NULL,
            expires_at   TEXT NOT NULL,
            revoked_at   TEXT,
            -- Opt-in mirror of api_tokens.can_mutate for browser sessions.
            -- Default off. See 20260707000000__auth_can_mutate.
            can_mutate   INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_sessions_user_active
            ON sessions(user_id, expires_at) WHERE revoked_at IS NULL;

        -- This host's own system-snapshot timeseries. Telemetry is local-only
        -- and fetched on demand (system::mesh::peer_info) — it is never mirrored across
        -- the mesh, so every row belongs to this host. snapshot_at_unix PK makes
        -- a duplicate insert a no-op (INSERT OR IGNORE). Retention cap enforced
        -- inside host_status::insert_status. See migration
        -- 20260731000000__host_status_single_host for the collapse from the old
        -- per-peer (peer_id, source) shape.
        CREATE TABLE IF NOT EXISTS host_status (
            snapshot_at_unix INTEGER PRIMARY KEY,
            payload_json     TEXT    NOT NULL,
            received_at_unix INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_host_status_time
            ON host_status (snapshot_at_unix DESC);

        -- Generic endpoint registry. ONE core-migrated table shared by every
        -- thin endpoint_resource! plugin (proxmox, docker, ntfy, dockge,
        -- homeassistant, …). Rows are provider-tagged; the derive scopes reads
        -- to its own provider client-side. Secrets are NEVER stored here — they
        -- continue to route to the secrets store. Living in apply_schema (not a
        -- per-plugin SchemaFragment) is the whole fix for subprocess plugins:
        -- their fragment is process-local to the plugin binary and never reaches
        -- the daemon, so `proxmox_endpoints` never existed → 'no such table'.
        -- See the endpoint_resource derive (shared mode) and
        -- 20260725000000__endpoints_generic_table.
        -- NOTE: `addresses` here is the pre-cleanup name; migration
        -- 20260728000000 renames it to `routes` (the Route/Routes model). The
        -- baseline keeps the old name so the historical migrations that run
        -- before it on a fresh DB still reference an existing column — the
        -- rename runs last and converges every DB (fresh + fleet) on `routes`.
        CREATE TABLE IF NOT EXISTS endpoints (
            id             TEXT PRIMARY KEY,
            provider       TEXT NOT NULL,
            name           TEXT NOT NULL,
            addresses      TEXT NOT NULL DEFAULT '[]',
            enabled        INTEGER NOT NULL DEFAULT 1,
            auth_principal TEXT,
            insecure       INTEGER,
            created_at     TEXT,
            updated_at     INTEGER,
            UNIQUE(provider, name)
        );
        ",
    )?;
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

/// Load the DB encryption key from `~/.orca/.db_key`, generating it on first run.
///
/// The key file is the backup unit alongside orca.db — copy both to restore.
/// Never regenerate silently: if the file exists but is unreadable/corrupt, bail
/// so the user knows they need to restore the key rather than destroying their data.
fn load_or_create_key() -> Result<String> {
    // Serialize key bootstrap across every connection in THIS process. On first
    // boot the daemon opens the DB from many tasks at once (migrations + mdns +
    // host_status + replicate); an unguarded check-then-create let each generate
    // a DIFFERENT key with last-write-wins, so orca.db got encrypted with one
    // key while .db_key on disk held another → "database key rejected" on every
    // subsequent open. The lock makes generation happen exactly once per process.
    static KEY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = KEY_LOCK.lock().unwrap_or_else(|p| p.into_inner());

    let key_path = contract::config::state_dir()?.join(".db_key");

    if let Some(key) = read_key_file(&key_path)? {
        return Ok(key);
    }

    // First run: generate key. Use getrandom directly — rand 0.10 reorganized
    // its OS RNG surface and for a one-shot 32-byte crypto key we don't need a
    // full RNG abstraction.
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| anyhow::anyhow!("OS RNG failure generating db key: {e}"))?;
    let hex: String = bytes.iter().fold(String::new(), |mut s, b| {
        write!(s, "{b:02x}").unwrap();
        s
    });

    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Create atomically (O_EXCL) so a racing PROCESS can't clobber our key after
    // we've encrypted the DB with it. If another process won the race, adopt its
    // key instead of overwriting.
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(&key_path) {
        Ok(mut f) => {
            use std::io::Write as _;
            f.write_all(hex.as_bytes())
                .context("failed to write .db_key")?;
            f.sync_all().ok();
            tracing::info!(
                "generated new DB encryption key at {} — back this up alongside orca.db",
                key_path.display()
            );
            Ok(hex)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_key_file(&key_path)?
            .context(".db_key created by a racing process but is unreadable"),
        Err(e) => Err(e).context("failed to create .db_key"),
    }
}

/// Read + validate the on-disk DB key. `Ok(None)` when the file is absent;
/// `Err` when present but corrupt — never silently regenerate, that would orphan
/// an existing encrypted orca.db.
fn read_key_file(key_path: &std::path::Path) -> Result<Option<String>> {
    match std::fs::read_to_string(key_path) {
        Ok(raw) => {
            let key = raw.trim().to_string();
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
#[allow(clippy::too_many_arguments)]
pub fn insert_event(
    conn: &Connection,
    id: &str,
    session: &str,
    project: Option<&str>,
    timestamp: &str,
    role: Option<&str>,
    agent: Option<&str>,
    content: Option<&str>,
    important: bool,
    tags: Option<&str>,
) -> Result<()> {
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

    let rows = stmt.query_map(rusqlite::params![query, limit as i64], |row| {
        Ok(EventRow {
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
    })?;

    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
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

    let rows = stmt.query_map(rusqlite::params![project, limit as i64], |row| {
        Ok(EventRow {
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
    })?;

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
    use super::*;

    /// Open an unencrypted in-memory database with full schema + migrations applied.
    pub fn test_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("open_in_memory");
        // In-memory dbs ignore journal_mode=WAL and mmap_size, but the rest
        // (synchronous, cache_size, temp_store, busy_timeout) all apply.
        // Calling the same helper keeps test + prod configuration aligned.
        apply_tuning_pragmas(&conn).expect("apply_tuning_pragmas");
        apply_schema(&conn).expect("apply_schema");
        run_pending_migrations(&conn).expect("migrations");
        // db's OWN replication tests exercise the generic engine against a
        // self-contained fixture entity (`replica_fixture`) rather than the
        // `users` table, whose typed helpers + `#[derive(Replicated)]` now live
        // in the `auth` crate (which db must not depend on). The table exists
        // only in db's own test binary.
        #[cfg(test)]
        create_replica_fixture_table(&conn);
        conn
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
    pub(crate) fn insert_user(
        conn: &Connection,
        id: &str,
        username: &str,
        password_hash: &str,
        role: &str,
        now: &str,
    ) {
        let username_lower = username.to_lowercase();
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
        crate::replication_ops::note_write(
            conn,
            "replica_fixture",
            "name_lower",
            &name_lower,
            utils::time::now_millis_since_epoch(),
        )
        .expect("fx_insert note_write");
        crate::replicate::notify_write("replica_fixture");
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
                crate::replication_ops::note_delete(
                    conn,
                    "replica_fixture",
                    "name_lower",
                    &key,
                    utils::time::now_millis_since_epoch(),
                )
                .expect("fx_delete note_delete");
            }
            crate::replicate::notify_write("replica_fixture");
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, derive::Replicated)]
#[replicate(crate = ::macro_runtime, table = "replica_fixture", lww = "updated_at", unique = "name_lower")]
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
        let conn = test_conn();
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
        let conn = test_conn();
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
        assert_eq!(ms, BUSY_TIMEOUT.as_millis() as i64);
    }

    #[test]
    fn with_thread_db_path_pins_and_restores_on_return() {
        set_thread_db_path(Some("/orig/path.db"));
        let observed = with_thread_db_path(std::path::Path::new("/scoped/path.db"), || {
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
            with_thread_db_path(std::path::Path::new("/leak/path.db"), || {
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
    fn migrations_run_to_latest() {
        let conn = test_conn();
        // After test_conn opens, every on-disk migration should be recorded.
        assert_eq!(applied_count(&conn).unwrap() as usize, migration_count());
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
            .find(|m| m.version == 20260728000000)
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
        let conn = test_conn();
        let v_before = schema_version(&conn).unwrap();
        let applied_before = applied_count(&conn).unwrap();
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), v_before);
        assert_eq!(applied_count(&conn).unwrap(), applied_before);
    }

    // ── Learning progress ─────────────────────────────────────────────────────

    #[test]
    fn learning_progress_round_trip() {
        let conn = test_conn();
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
        let conn = test_conn();
        insert_event(
            &conn,
            "ev-1",
            "sess-1",
            Some("orca"),
            "2026-01-01T00:00:00Z",
            Some("user"),
            Some("orca"),
            Some("hello world unique phrase"),
            false,
            None,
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
        let conn = test_conn();
        insert_event(
            &conn,
            "dup",
            "s",
            None,
            "2026-01-01T00:00:00Z",
            None,
            None,
            Some("a"),
            false,
            None,
        )
        .unwrap();
        insert_event(
            &conn,
            "dup",
            "s",
            None,
            "2026-01-01T00:00:00Z",
            None,
            None,
            Some("b"),
            false,
            None,
        )
        .unwrap();
        let results = search_events(&conn, "a", 10).unwrap();
        assert_eq!(results.len(), 1, "duplicate id should be ignored");
    }

    #[test]
    fn important_events_filters_by_project() {
        let conn = test_conn();
        insert_event(
            &conn,
            "imp-1",
            "s",
            Some("proj-a"),
            "2026-01-01T00:00:00Z",
            None,
            None,
            Some("important thing"),
            true,
            None,
        )
        .unwrap();
        insert_event(
            &conn,
            "imp-2",
            "s",
            Some("proj-b"),
            "2026-01-01T00:00:00Z",
            None,
            None,
            Some("other thing"),
            true,
            None,
        )
        .unwrap();
        insert_event(
            &conn,
            "not-imp",
            "s",
            Some("proj-a"),
            "2026-01-01T00:00:00Z",
            None,
            None,
            Some("boring"),
            false,
            None,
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
        let conn = test_conn();
        // Seeded as 0 in the feature_flags baseline.
        assert!(!fs_allow_unrestricted(&conn));
        feature_flags::set(&conn, "fs.allow_unrestricted", true).unwrap();
        assert!(fs_allow_unrestricted(&conn));
    }

    // ── JSON serialization helpers ────────────────────────────────────────────

    #[test]
    fn to_json_arr_and_obj_serialize_values() {
        assert_eq!(to_json_arr(&vec![1, 2, 3]), "[1,2,3]");
        assert_eq!(to_json_arr(&Vec::<i32>::new()), "[]");
        use std::collections::BTreeMap;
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
        let conn = test_conn();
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

    #[test]
    fn migrate_down_refuses_a_version_this_binary_cannot_revert() {
        // A version applied by a NEWER orca. Clearing its tracking row would leave
        // the tables as that binary shaped them while `db.detail` reports the older
        // version — which is how mint ended up with uuidv7 config-row ids under a
        // ledger claiming they were still derived (2026-09-26).
        let conn = test_conn();
        let now = utils::time::now().unix_seconds();
        conn.execute("INSERT INTO schema_migrations (version, slug, applied_at) VALUES (99999999999999, 'ghost', ?1)", rusqlite::params![now]).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 99999999999999);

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
             CREATE TABLE pod_self (pod_id TEXT);
             CREATE TABLE pod_discovery (pubkey_fp TEXT PRIMARY KEY);
             CREATE TABLE pod_pending_offers (
                 offer_id       TEXT PRIMARY KEY,
                 pod_id         TEXT,
                 peer_pubkey_fp TEXT,
                 direction      TEXT
             );
             CREATE TABLE schema_migrations (
                 version INTEGER PRIMARY KEY, slug TEXT NOT NULL, applied_at INTEGER NOT NULL
             );
             INSERT INTO pod_peers (peer_id, peer_hostname)
                 VALUES ('019f9f7b-1111-7e40-9e30-4987d8d12dcb', 'thor');
             INSERT INTO pod_peers (peer_id, peer_hostname)
                 VALUES ('019f9f7b-2222-7e40-9e30-4987d8d12dcb', 'loki');
             INSERT INTO pod_self (pod_id) VALUES ('mesh-1');",
        )
        .expect("legacy schema");
        // Everything before the rename is already applied on such a host.
        for m in discover_migrations() {
            if m.version < 20260927000000 {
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
        // Only the rename: the fixture's pod_* tables carry just the columns
        // the rename touches, not the full shape later migrations read.
        migrate(&conn, MigrateDirection::Up, 1).expect("migrate");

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
            r.filter_map(|x| x.ok()).collect()
        };
        assert_eq!(hosts, vec!["loki".to_string(), "thor".to_string()]);

        let mesh_id: String = conn
            .query_row("SELECT mesh_id FROM mesh_self", [], |r| r.get(0))
            .expect("pod_id became mesh_id, carrying its value");
        assert_eq!(mesh_id, "mesh-1");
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

    const ID_REPAIR: i64 = 20261007000000;

    /// A fully migrated in-memory DB with the id-repair migration unstamped, so
    /// a test can seed legacy rows and run it.
    fn conn_before_id_repair() -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on, as in production");
        register_sql_functions(&conn).expect("fns");
        apply_schema(&conn).expect("apply_schema");
        migrate(&conn, MigrateDirection::Up, usize::MAX).expect("migrate");
        unstamp_id_repair(&conn);
        conn
    }

    fn unstamp_id_repair(conn: &Connection) {
        conn.execute(
            "DELETE FROM schema_migrations WHERE version = ?1",
            [ID_REPAIR],
        )
        .expect("unstamp");
    }

    fn peer_ids(conn: &Connection, sql: &str) -> Vec<String> {
        let mut st = conn.prepare(sql).unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    fn seed_peer(conn: &Connection, id: &str, hostname: &str, fp: &str, last_seen: i64) {
        conn.execute(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, pubkey_fp, ca_cert_pem, first_seen_at, last_seen_at)
             VALUES (?1, ?2, ?3, '', 0, ?4)",
            rusqlite::params![id, hostname, fp, last_seen],
        )
        .expect("peer");
        conn.execute(
            "INSERT INTO mesh_trust (peer_id, local_secure, set_at) VALUES (?1, 1, 0)",
            [id],
        )
        .expect("trust");
        conn.execute(
            "INSERT INTO mesh_peer_addresses (peer_id, kind, value, source, last_seen_at)
             VALUES (?1, 'lan_v4', ?2, 'mdns', 0)",
            rusqlite::params![id, format!("10.0.0.{last_seen}")],
        )
        .expect("address");
    }

    const LIVE: &str = "019f9f7b-1176-7e40-9e30-4987d8d12dcb";
    const UPPER: &str = "019F9F7B-2222-7E40-9E30-4987D8D12DCB";
    const UPPER_FIXED: &str = "019f9f7b-2222-7e40-9e30-4987d8d12dcb";
    const ROSTERED: &str = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
    const BARE: &str = "dd7a73cda6222ddfaae8fbff692f27f6";
    const UPPER_BARE: &str = "AB7A73CDA6222DDFAAE8FBFF692F27F6";
    const UPPER_BARE_FIXED: &str = "ab7a73cda6222ddfaae8fbff692f27f6";
    const BRACED: &str = "{019f9f7b-6666-7e40-9e30-4987d8d12dcb}";
    const BRACED_FIXED: &str = "019f9f7b-6666-7e40-9e30-4987d8d12dcb";
    const CLONE_A: &str = "019f9f7b-7777-7e40-9e30-4987d8d12dcb";
    const CLONE_B: &str = "019f9f7b-8888-7e40-9e30-4987d8d12dcb";

    fn seed_legacy_ids(conn: &Connection) {
        seed_peer(conn, LIVE, "thor", "fp-thor", 9);
        seed_peer(conn, UPPER, "loki", "fp-loki", 2);
        seed_peer(conn, BARE, "odin", "fp-odin", 3);
        seed_peer(conn, UPPER_BARE, "baldur", "fp-baldur", 8);
        seed_peer(conn, BRACED, "tyr", "fp-tyr", 10);
        // Same pinned peer key as LIVE: the legacy row folds into it.
        seed_peer(conn, "peer.c56ccc7c2039", "thor", "fp-thor", 4);
        // Only mDNS discovery knows this key's id: unauthenticated, so purged.
        seed_peer(conn, "freyr", "freyr", "fp-freyr", 5);
        seed_peer(conn, "mint", "mint", "fp-mint", 6);
        seed_peer(conn, "", "blank", "", 7);
        // A cloned template: one key, two systems, so it names neither.
        seed_peer(conn, CLONE_A, "clone", "fp-clone", 11);
        seed_peer(conn, CLONE_B, "clone", "fp-clone", 12);
        seed_peer(conn, "clone-legacy", "clone", "fp-clone", 13);
        conn.execute_batch(&format!(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, pubkey_fp, ca_cert_pem, first_seen_at, last_seen_at)
                 VALUES (NULL, 'thor', 'fp-thor', '', 0, 1);
             INSERT INTO mesh_discovery (pubkey_fp, peer_id, hostname, addr, port, state, first_seen_at, last_seen_at)
                 VALUES ('fp-freyr', '{ROSTERED}', 'freyr', '10.0.0.5', 12002, 'paired', 0, 0),
                        ('fp-loki', '{UPPER}', 'loki', '10.0.0.6', 12002, 'paired', 0, 0),
                        ('fp-odin', 'odin-legacy', 'odin', '10.0.0.3', 12002, 'paired', 0, 0),
                        ('fp-gone', 'gone', 'gone', '10.0.0.7', 12002, 'seen', 0, 0);
             INSERT INTO mesh_pending_offers (offer_id, direction, peer_pubkey_fp, peer_hostname,
                                              peer_addr, peer_port, code_hash, inviter_peer_id,
                                              expires_at, created_at)
                 VALUES ('in-1', 'in', 'fp-loki', 'loki', '10.0.0.6', 12002, 'h', 'loki-legacy', 0, 0),
                        ('out-1', 'out', 'fp-loki', 'loki', '10.0.0.6', 12002, 'h', 'loki-legacy', 0, 0);
             INSERT INTO replication_ops (op_id, entity, key_col, key_val, op, origin, stamp_ms)
                 VALUES ('op-1', 'mesh_peers', 'peer_id', '{UPPER}', 'delete', '', 1),
                        ('op-2', 'mesh_peers', 'peer_id', 'mint', 'delete', '', 1);
             INSERT INTO config_rows (id, host_owner, noun, name, json, is_replica)
                 VALUES ('c1', '{UPPER}', 'schedule', 'nightly', '{{}}', 1),
                        ('c2', 'thor', 'schedule', 'nightly', '{{}}', 1);"
        ))
        .expect("seed");
    }

    fn assert_repaired(conn: &Connection) {
        let mut want = vec![
            LIVE,
            UPPER_FIXED,
            BARE,
            UPPER_BARE_FIXED,
            BRACED_FIXED,
            CLONE_A,
            CLONE_B,
        ];
        want.sort();
        for table in ["mesh_peers", "mesh_trust"] {
            let ids = peer_ids(
                conn,
                &format!("SELECT peer_id FROM {table} ORDER BY peer_id"),
            );
            assert_eq!(ids, want, "{table}");
        }
        let addrs = peer_ids(
            conn,
            "SELECT peer_id || ' ' || value FROM mesh_peer_addresses ORDER BY peer_id, value",
        );
        let mut want_addrs = vec![
            format!("{BARE} 10.0.0.3"),
            format!("{LIVE} 10.0.0.4"),
            format!("{LIVE} 10.0.0.9"),
            format!("{UPPER_FIXED} 10.0.0.2"),
            format!("{UPPER_BARE_FIXED} 10.0.0.8"),
            format!("{BRACED_FIXED} 10.0.0.10"),
            format!("{CLONE_A} 10.0.0.11"),
            format!("{CLONE_B} 10.0.0.12"),
        ];
        want_addrs.sort();
        assert_eq!(addrs, want_addrs);
        assert_eq!(
            peer_ids(
                conn,
                &format!("SELECT peer_hostname FROM mesh_peers WHERE peer_id = '{LIVE}'")
            ),
            ["thor"]
        );
        assert_eq!(
            peer_ids(
                conn,
                "SELECT pubkey_fp || '=' || coalesce(peer_id, 'NULL') FROM mesh_discovery ORDER BY pubkey_fp"
            ),
            [
                format!("fp-freyr={ROSTERED}"),
                "fp-gone=NULL".to_string(),
                format!("fp-loki={UPPER_FIXED}"),
                format!("fp-odin={BARE}"),
            ]
        );
        assert_eq!(
            peer_ids(
                conn,
                "SELECT offer_id || '=' || inviter_peer_id FROM mesh_pending_offers"
            ),
            [format!("in-1={UPPER_FIXED}")]
        );
        assert_eq!(
            peer_ids(
                conn,
                "SELECT key_val FROM replication_ops
                  WHERE entity = 'mesh_peers' AND op = 'delete' ORDER BY key_val"
            ),
            [UPPER_FIXED, "clone-legacy", "freyr", "mint"]
        );
        assert_eq!(
            peer_ids(
                conn,
                "SELECT id || ' ' || host_owner FROM config_rows WHERE id IN ('c1','c2') ORDER BY id"
            ),
            [format!("c1 {UPPER_FIXED}"), "c2 thor".to_string()]
        );
        assert_eq!(
            peer_ids(
                conn,
                "SELECT old || '=' || coalesce(new, 'NULL') FROM system_id_aliases
                  WHERE old IN ('mint', 'peer.c56ccc7c2039') ORDER BY old"
            ),
            ["mint=NULL".to_string(), format!("peer.c56ccc7c2039={LIVE}")]
        );
    }

    #[test]
    fn system_ids_are_repaired_or_purged() {
        let conn = conn_before_id_repair();
        seed_legacy_ids(&conn);
        migrate(&conn, MigrateDirection::Up, usize::MAX).expect("repair");
        assert_repaired(&conn);

        // A run that committed but was never recorded repeats harmlessly.
        unstamp_id_repair(&conn);
        migrate(&conn, MigrateDirection::Up, usize::MAX).expect("repeat");
        assert_repaired(&conn);
    }

    #[test]
    fn an_interrupted_id_repair_leaves_nothing_applied() {
        let conn = conn_before_id_repair();
        seed_peer(&conn, UPPER, "loki", "fp-loki", 2);
        conn.execute_batch(
            "CREATE TEMP TRIGGER fail_repair BEFORE INSERT ON system_id_aliases
             BEGIN SELECT RAISE(ABORT, 'simulated crash'); END;",
        )
        .expect("trigger");
        let err = migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap_err();
        assert!(err.to_string().contains("rolled back"), "{err}");
        assert!(conn.is_autocommit(), "no transaction left open");
        assert_eq!(peer_ids(&conn, "SELECT peer_id FROM mesh_peers"), [UPPER]);
        let stamped: i64 = conn
            .query_row(
                "SELECT count(*) FROM schema_migrations WHERE version = ?1",
                [ID_REPAIR],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stamped, 0, "a rolled-back migration is not recorded");

        conn.execute_batch("DROP TRIGGER temp.fail_repair;")
            .unwrap();
        migrate(&conn, MigrateDirection::Up, usize::MAX).expect("retry");
        assert_eq!(
            peer_ids(&conn, "SELECT peer_id FROM mesh_peers"),
            [UPPER_FIXED]
        );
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

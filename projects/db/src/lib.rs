extern crate self as db;

pub mod action_items;
pub mod approvals;
pub mod bulk_plans;
pub mod cache;
pub mod changes;
pub mod config_store;
pub mod consistent;
pub mod endpoints;
pub mod feature_flags;
pub mod host_addressing;
pub mod maintenance;
pub mod mesh;
pub mod metrics;
pub mod openapi_specs;
#[cfg(all(feature = "http", feature = "config"))]
pub mod openapi_specs_registry;
pub mod plugin_db_policy;
pub mod plugin_installs;
#[cfg(feature = "config")]
pub mod plugin_manifest;
#[cfg(feature = "http")]
pub mod plugin_store;
pub mod plugin_tables;
pub mod plugin_tools;
pub mod plugin_types;
#[cfg(feature = "config")]
pub mod plugins;
pub mod pool;
pub mod random;
pub mod reachability;
pub mod schema_fragments;
pub mod service_endpoints;
pub mod sync_guard;

mod cron_dow;
mod held;
pub mod ports;
pub mod schedule_owners;
pub mod scheduler_runs;
pub mod schema;
pub mod seal;
pub mod snapshot;
pub mod stable_ids;
#[cfg(feature = "config")]
pub mod startup;
pub mod store;
pub mod table;
pub mod tokens;
pub mod tool_mappings;
pub mod user_two_factor;
#[cfg(test)]
mod users_legacy_ids_tests;

use anyhow::{Context, Result};
use contract::config::APP_DB_FILE;
use rusqlite::Connection;
use utils::sync::LockExt;

pub use ::inventory;
pub use ::rusqlite;
pub use rusqlite::Connection as Conn;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

type SchemaGuard = Arc<Mutex<bool>>;

static SCHEMA_GUARDS: Mutex<Option<HashMap<std::path::PathBuf, SchemaGuard>>> = Mutex::new(None);

fn schema_key(path: &Path) -> std::path::PathBuf {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .and_then(|dir| {
            std::fs::create_dir_all(dir).ok()?;
            dir.canonicalize().ok()
        })
        .zip(path.file_name())
        .map_or_else(|| path.to_path_buf(), |(dir, name)| dir.join(name))
}

fn schema_guard(path: &Path) -> SchemaGuard {
    Arc::clone(
        SCHEMA_GUARDS
            .locked()
            .get_or_insert_with(HashMap::new)
            .entry(schema_key(path))
            .or_default(),
    )
}

fn open_with_schema(
    path: &Path,
    connect: impl FnOnce() -> Result<Connection>,
) -> Result<Connection> {
    refuse_live_path(path)?;
    let guard = schema_guard(path);
    let mut migrated = guard.locked();
    let conn = connect()?;
    if !*migrated {
        apply_schema(&conn)?;
        run_pending_migrations(&conn)?;
        #[cfg(any(test, feature = "test-util"))]
        testing::seed_system_id(&conn)?;
        *migrated = true;
    }
    drop(migrated);
    Ok(conn)
}

#[doc(hidden)]
pub fn reset_schema_init_cache() {
    *SCHEMA_GUARDS.locked() = None;
}

#[cfg(feature = "config")]
pub(crate) fn to_json_arr<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

#[cfg(feature = "config")]
pub(crate) fn to_json_obj<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "{}".into())
}

#[orca::object(no_schema, verbatim)]
pub struct PluginSearchTool {
    pub tool: String,
    #[orca(default = "query")]
    pub arg: String,
    pub root: String,
}

pub(crate) const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn apply_tuning_pragmas(conn: &Connection) -> Result<()> {
    let fast = fast_test_mode();
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .context("failed to read journal_mode")?;
    let durability = if journal_mode.eq_ignore_ascii_case(journal_mode_name(fast)) {
        synchronous_pragma(fast)
    } else {
        durability_pragmas(fast)
    };
    conn.execute_batch(&format!(
        "
        {durability}
        PRAGMA foreign_keys      = ON;
        PRAGMA cache_size        = -65536;
        PRAGMA mmap_size         = 0;
        PRAGMA temp_store        = MEMORY;
        ",
    ))
    .context("failed to apply tuning pragmas")?;
    choose_vacuum_mode_of_a_new_file(conn)?;
    register_sql_functions(conn)?;
    Ok(())
}

fn choose_vacuum_mode_of_a_new_file(conn: &Connection) -> Result<()> {
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .context("failed to read page_count")?;
    if pages == 0 {
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")
            .context("failed to set auto_vacuum on a new database")?;
    }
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
    conn.create_scalar_function(
        "sha256_hex",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(utils::hash::sha256_hex(ctx.get::<String>(0)?.as_bytes())),
    )
    .context("failed to register sha256_hex() SQL function")?;
    conn.create_scalar_function(
        "orca_is_id",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<String>(0)?.parse::<utils::id::Id>().is_ok()),
    )
    .context("failed to register orca_is_id() SQL function")?;
    conn.create_scalar_function(
        "orca_derived_id",
        2,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            stable_ids::derived(&ctx.get::<String>(0)?, &ctx.get::<String>(1)?)
                .map(|id| id.to_string())
                .map_err(|e| rusqlite::Error::UserFunctionError(e.into()))
        },
    )
    .context("failed to register orca_derived_id() SQL function")?;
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

const fn journal_mode_name(fast: bool) -> &'static str {
    if fast { "memory" } else { "delete" }
}

const fn synchronous_pragma(fast: bool) -> &'static str {
    if fast {
        "PRAGMA synchronous = OFF;"
    } else {
        "PRAGMA synchronous = FULL;"
    }
}

#[cfg(test)]
fn expected_open_journal_mode() -> &'static str {
    journal_mode_name(fast_test_mode())
}

const fn kdf_iter_value(fast: bool) -> u32 {
    if fast { 4000 } else { 64000 }
}

fn apply_cipher_pragmas(conn: &Connection) -> Result<()> {
    let kdf_iter = kdf_iter_value(fast_test_mode());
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

fn classify_key_check_error(e: rusqlite::Error) -> anyhow::Error {
    if let rusqlite::Error::SqliteFailure(err, _) = &e
        && err.code == rusqlite::ErrorCode::NotADatabase
    {
        return anyhow::Error::new(e)
            .context("database key rejected — key mismatch or non-database file");
    }
    anyhow::Error::new(e).context("failed to read database after applying key")
}

thread_local! {
    static OPENS_ON_THIS_THREAD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[must_use]
pub fn opens_on_this_thread() -> usize {
    OPENS_ON_THIS_THREAD.with(std::cell::Cell::get)
}

fn count_open() {
    OPENS_ON_THIS_THREAD.with(|n| n.set(n.get() + 1));
}

pub(crate) fn open_encrypted(path: &Path) -> Result<Connection> {
    open_encrypted_keyed(path, legacy_key_path().as_deref())
}

pub(crate) fn legacy_key_path() -> Option<std::path::PathBuf> {
    contract::config::state_dir()
        .ok()
        .map(|dir| dir.join(DB_KEY_FILE))
}

fn open_encrypted_keyed(path: &Path, legacy_key: Option<&Path>) -> Result<Connection> {
    let mut conn = connect_keyed(path, &db_key_path(path), legacy_key)?;
    mesh::watch_roster_writes(&mut conn);
    apply_tuning_pragmas(&conn)?;
    Ok(conn)
}

pub(crate) fn connect_keyed(
    path: &Path,
    key_path: &Path,
    legacy_key: Option<&Path>,
) -> Result<Connection> {
    count_open();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let key_hex = load_or_create_key(key_path, legacy_key)?;
    match connect_with_key(path, &key_hex) {
        Err(rejected) if is_not_a_database(&rejected) => {
            recover_with_pending_key(path, key_path, rejected)
        }
        connected => connected,
    }
}

fn connect_with_key(path: &Path, key_hex: &str) -> Result<Connection> {
    let conn = Connection::open(path).context("failed to open database")?;

    conn.busy_timeout(BUSY_TIMEOUT)
        .context("failed to set busy_timeout")?;

    apply_cipher_pragmas(&conn)?;

    conn.execute_batch(&format!("PRAGMA key = \"x'{key_hex}'\";"))
        .context("failed to apply SQLCipher key")?;

    passes_key_check(&conn).map_err(classify_key_check_error)?;

    Ok(conn)
}

pub(crate) fn passes_key_check(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("PRAGMA user_version;")
}

pub(crate) fn is_not_a_database(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(err, _))
                if err.code == rusqlite::ErrorCode::NotADatabase
        )
    })
}

const RECOVERY_ATTEMPTS: usize = 3;

fn recover_with_pending_key(
    path: &Path,
    key_path: &Path,
    rejected: anyhow::Error,
) -> Result<Connection> {
    let Some(pending_hex) = read_key_file(&pending_key_path(key_path))? else {
        return Err(rejected);
    };
    let Ok(verified) = connect_with_key(path, &pending_hex) else {
        return Err(rejected);
    };
    let Some(_restore_lock) = snapshot::try_lock_restore(path)? else {
        return Ok(verified);
    };
    drop(verified);
    promote_until_confirmed(path, key_path, pending_hex, rejected)
}

pub(crate) fn promote_until_confirmed(
    path: &Path,
    key_path: &Path,
    mut verified_hex: String,
    rejected: anyhow::Error,
) -> Result<Connection> {
    for _ in 0..RECOVERY_ATTEMPTS {
        let displaced_hex = read_key_file(key_path)?;
        promote_pending_key(key_path, &verified_hex)?;
        let promoted_hex = read_key_file(key_path)?
            .with_context(|| format!("{} vanished after promotion", key_path.display()))?;
        match connect_with_key(path, &promoted_hex) {
            Ok(confirmed) => {
                tracing::info!(
                    "promoted the pending db key to {} after an interrupted rekey",
                    key_path.display()
                );
                return Ok(confirmed);
            }
            Err(stale) if is_not_a_database(&stale) => {}
            Err(failed) => return Err(failed),
        }
        let Some(candidate_hex) = read_key_file(&pending_key_path(key_path))?.or(displaced_hex)
        else {
            break;
        };
        if connect_with_key(path, &candidate_hex).is_err() {
            break;
        }
        verified_hex = candidate_hex;
    }
    Err(rejected)
}

pub fn open(path: &Path) -> Result<Connection> {
    open_with_schema(path, || open_encrypted(path))
}

tokio::task_local! {
    static TASK_DB_PATH: std::path::PathBuf;
}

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

#[must_use]
pub fn task_db_path_snapshot() -> Option<std::path::PathBuf> {
    TASK_DB_PATH.try_with(Clone::clone).ok()
}

#[must_use]
pub fn db_path_override_snapshot() -> Option<std::path::PathBuf> {
    task_db_path_snapshot().or_else(|| {
        THREAD_DB_PATH
            .with(|p| p.borrow().clone())
            .map(std::path::PathBuf::from)
    })
}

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

pub fn open_default() -> Result<Connection> {
    open_default_from(utils::env::var(utils::home::ENV_ORCA_DB_PATH))
}

pub fn open_default_from(env_db_path: Option<String>) -> Result<Connection> {
    match default_target(env_db_path)? {
        pool::DbTarget::Encrypted(path) => open(&path),
        pool::DbTarget::Plain(path) => open_unencrypted(&path),
    }
}

pub(crate) fn default_target(env_db_path: Option<String>) -> Result<pool::DbTarget> {
    if let Some(path) = unencrypted_override(env_db_path) {
        refuse_live_path(&path)?;
        return Ok(pool::DbTarget::Plain(path));
    }
    let path = contract::config::state_dir()?.join(APP_DB_FILE);
    refuse_live_path(&path)?;
    Ok(pool::DbTarget::Encrypted(path))
}

fn unencrypted_override(env_db_path: Option<String>) -> Option<std::path::PathBuf> {
    db_path_override_snapshot().or_else(|| env_db_path.map(std::path::PathBuf::from))
}

pub fn default_db_path() -> Result<std::path::PathBuf> {
    default_db_path_from(utils::env::var(utils::home::ENV_ORCA_DB_PATH))
}

pub fn default_db_path_from(env_db_path: Option<String>) -> Result<std::path::PathBuf> {
    if let Some(path) = unencrypted_override(env_db_path) {
        return Ok(path);
    }
    Ok(contract::config::state_dir()?.join(APP_DB_FILE))
}

static LIVE_DB_ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn allow_live_db() {
    if utils::TEST_SCOPE {
        return;
    }
    LIVE_DB_ALLOWED.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn live_db_allowed() -> bool {
    LIVE_DB_ALLOWED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn refuse_live_path(path: &Path) -> Result<()> {
    refuse_live_db(path, live_db_allowed())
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

pub(crate) fn canonicalize_existing_prefix(path: &Path) -> std::path::PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let canonical = std::fs::canonicalize(ancestor).ok()?;
            let rest = path.strip_prefix(ancestor).ok()?;
            Some(if rest.as_os_str().is_empty() {
                canonical
            } else {
                canonical.join(rest)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

pub fn ensure_rollback_journal() -> Result<()> {
    let target = default_target(utils::env::var(utils::home::ENV_ORCA_DB_PATH))?;
    let conn = pool::checkout(&target)?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").ok();
    let mode: String = conn
        .query_row("PRAGMA journal_mode = DELETE;", [], |r| r.get(0))
        .context("convert journal_mode to DELETE")?;
    drop(conn);
    pool::evict(&target);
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
    open_with_schema(path, || connect_unencrypted(path))
}

fn connect_unencrypted(path: &Path) -> Result<Connection> {
    count_open();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut conn = Connection::open(path).context("failed to open unencrypted database")?;
    mesh::watch_roster_writes(&mut conn);
    conn.busy_timeout(BUSY_TIMEOUT)
        .context("failed to set busy_timeout")?;
    apply_tuning_pragmas(&conn)?;
    Ok(conn)
}

#[derive(Debug, Clone, Copy)]
pub enum MigrateDirection {
    Up,
    Down,
}

#[derive(Debug, Clone)]
struct Migration {
    version: i64,
    slug: String,
    up: String,
    down: Option<String>,
}

static MIGRATION_DIR: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/migrations");

fn discover_migrations_inner() -> Vec<Migration> {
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
            version    INTEGER NOT NULL,
            slug       TEXT NOT NULL,
            applied_at INTEGER NOT NULL,
            PRIMARY KEY (version, slug)
        );",
    )?;
    key_migrations_by_version_and_slug(conn)?;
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
        conn.execute_batch("PRAGMA user_version = 0;")?;
    }
    Ok(())
}

fn key_migrations_by_version_and_slug(conn: &Connection) -> Result<()> {
    let key_columns: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('schema_migrations') WHERE pk > 0",
        [],
        |r| r.get(0),
    )?;
    if key_columns == 2 {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE schema_migrations_keyed (
             version    INTEGER NOT NULL,
             slug       TEXT NOT NULL,
             applied_at INTEGER NOT NULL,
             PRIMARY KEY (version, slug)
         );
         INSERT INTO schema_migrations_keyed (version, slug, applied_at)
             SELECT version, slug, applied_at FROM schema_migrations;
         DROP TABLE schema_migrations;
         ALTER TABLE schema_migrations_keyed RENAME TO schema_migrations;",
    )?;
    tx.commit()?;
    Ok(())
}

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

#[must_use]
pub fn migration_count() -> usize {
    discover_migrations().len()
}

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

fn duplicate_versions(migrations: &[Migration]) -> Vec<i64> {
    let mut seen = HashSet::new();
    let mut duplicates: Vec<i64> = migrations
        .iter()
        .filter(|m| !seen.insert(m.version))
        .map(|m| m.version)
        .collect();
    duplicates.dedup();
    duplicates
}

fn refuse_duplicate_versions() -> Result<()> {
    let duplicates = duplicate_versions(discover_migrations());
    anyhow::ensure!(
        duplicates.is_empty(),
        "this build carries more than one migration at version(s) {duplicates:?}; \
         each migration needs its own version"
    );
    Ok(())
}

fn run_pending_migrations(conn: &Connection) -> Result<()> {
    refuse_duplicate_versions()?;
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

const TOLERATE_MISSING_TABLE: &str = "orca:tolerate-missing-table";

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

type AppliedMigrations = HashSet<(i64, String)>;

fn applied_migrations(conn: &Connection) -> Result<AppliedMigrations> {
    let mut stmt = conn.prepare("SELECT version, slug FROM schema_migrations")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.filter_map(std::result::Result::ok).collect())
}

fn is_known(all: &[Migration], version: i64, slug: &str) -> bool {
    all.iter().any(|m| m.version == version && m.slug == slug)
}

pub fn migrate(conn: &Connection, direction: MigrateDirection, steps: usize) -> Result<i64> {
    register_sql_functions(conn)?;
    ensure_migrations_table(conn)?;
    let applied = applied_migrations(conn)?;
    let all = discover_migrations();
    match direction {
        MigrateDirection::Up => migrate_up(conn, all, &applied, steps)?,
        MigrateDirection::Down => migrate_down(conn, all, &applied, steps)?,
    }
    schema_version(conn)
}

fn migrate_up(
    conn: &Connection,
    all: &[Migration],
    applied: &AppliedMigrations,
    steps: usize,
) -> Result<()> {
    for (version, slug) in applied {
        if *version > 0 && !is_known(all, *version, slug) {
            tracing::warn!(
                version,
                slug,
                "schema_migrations row unknown to this build; skipping it"
            );
        }
    }
    let pending: Vec<&Migration> = all
        .iter()
        .filter(|m| !applied.contains(&(m.version, m.slug.clone())))
        .take(steps)
        .collect();
    if pending.is_empty() {
        tracing::trace!("nothing to migrate");
    }
    for m in pending {
        apply_up(conn, m)?;
    }
    Ok(())
}

fn apply_up(conn: &Connection, m: &Migration) -> Result<()> {
    let record = |c: &Connection| {
        c.execute(
            "INSERT INTO schema_migrations (version, slug, applied_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![m.version, m.slug, utils::time::now().unix_seconds()],
        )
        .map(drop)
    };
    if declares(&m.up, schema::BACKED_UP_FIRST) {
        back_up_before(conn, m)?;
    }
    let tolerance = Tolerance::declared_by(&m.up)
        .map_err(|refusal| anyhow::anyhow!("migration {} ({}) {refusal}", m.version, m.slug))?;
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
    Ok(())
}

const PLAIN_HEADER: &[u8; 16] = b"SQLite format 3\0";

fn is_plain_sqlite(path: &Path) -> Result<bool> {
    use std::io::Read;
    let mut header = [0u8; 16];
    let read = std::fs::File::open(path)?.read(&mut header)?;
    Ok(read == header.len() && &header == PLAIN_HEADER)
}

fn back_up_before(conn: &Connection, m: &Migration) -> Result<()> {
    let Some(db) = conn.path().filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    let live = Path::new(db);
    let mut backup = std::path::PathBuf::from(format!("{db}.before-{}-{}", m.version, m.slug));
    if backup.exists() {
        backup = std::path::PathBuf::from(format!(
            "{}-{}",
            backup.display(),
            utils::time::now_millis_since_epoch()
        ));
    }
    let mut copy = if is_plain_sqlite(live)? {
        Connection::open(&backup)?
    } else {
        connect_keyed(&backup, &db_key_path(live), legacy_key_path().as_deref())?
    };
    snapshot::copy_pages(conn, &mut copy, snapshot::BACKUP_BUSY_DEADLINE)?;
    tracing::info!(
        "backed up {db} to {} before irreversible migration {}",
        backup.display(),
        m.version
    );
    Ok(())
}

fn migrate_down(
    conn: &Connection,
    all: &[Migration],
    applied: &AppliedMigrations,
    steps: usize,
) -> Result<()> {
    let mut applied_sorted: Vec<&(i64, String)> = applied.iter().filter(|(v, _)| *v > 0).collect();
    applied_sorted.sort_unstable();
    applied_sorted.reverse();
    for (v, slug) in applied_sorted.into_iter().take(steps) {
        let Some(m) = all.iter().find(|m| m.version == *v && m.slug == *slug) else {
            anyhow::bail!(
                "migration {v} ({slug}) was applied by a newer orca or another branch, and this \
                 binary carries no down step for it. Revert it with a binary that has it, or upgrade this one — clearing \
                 the tracking row would make the reported schema version disagree with the tables."
            );
        };
        let forget = |c: &Connection| {
            c.execute(
                "DELETE FROM schema_migrations WHERE version = ?1 AND slug = ?2",
                rusqlite::params![m.version, m.slug],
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
    Ok(())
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
    let (begin, commit, rollback) = if conn.is_autocommit() {
        ("BEGIN IMMEDIATE", "COMMIT", "ROLLBACK")
    } else {
        (
            "SAVEPOINT migration_step",
            "RELEASE migration_step",
            "ROLLBACK TO migration_step; RELEASE migration_step",
        )
    };
    conn.execute_batch(begin)?;
    match run_statements(conn, sql, tolerance).and_then(|()| ledger(conn)) {
        Ok(()) => conn.execute_batch(commit),
        Err(e) => {
            conn.execute_batch(rollback)?;
            Err(e)
        }
    }
}

fn apply_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(include_str!("schema_baseline.sql"))?;
    schema_fragments::apply_fragments(conn)?;
    Ok(())
}

fn load_or_create_key(key_path: &Path, legacy_key: Option<&Path>) -> Result<String> {
    static KEY_LOCK: Mutex<()> = Mutex::new(());
    let _guard = KEY_LOCK.locked();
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

pub(crate) fn db_key_path(db_path: &Path) -> std::path::PathBuf {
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

pub(crate) fn pending_key_path(key_path: &Path) -> std::path::PathBuf {
    key_path.with_file_name(format!("{DB_KEY_FILE}.pending"))
}

fn sync_parent_dir(path: &Path) -> Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .with_context(|| format!("failed to sync {}", dir.display()))
}

pub(crate) fn stage_pending_key(key_path: &Path, hex: &str) -> Result<()> {
    let pending = pending_key_path(key_path);
    match std::fs::remove_file(&pending) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(e).context("failed to clear a stale pending .db_key");
        }
        _ => {}
    }
    write_private(&pending, hex)?;
    sync_parent_dir(&pending)
}

pub(crate) fn promote_pending_key(key_path: &Path, verified_hex: &str) -> Result<()> {
    let staged = key_path.with_file_name(format!("{DB_KEY_FILE}.{}.tmp", utils::id::new()));
    write_private(&staged, verified_hex)?;
    std::fs::rename(&staged, key_path).context("failed to promote the pending .db_key")?;
    sync_parent_dir(key_path)?;
    let pending = pending_key_path(key_path);
    if read_key_file(&pending).ok().flatten().as_deref() == Some(verified_hex)
        && let Err(e) = std::fs::remove_file(&pending)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e).context("failed to remove the promoted pending .db_key");
    }
    Ok(())
}

pub(crate) fn read_key_file(key_path: &Path) -> Result<Option<String>> {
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

pub fn save_learning_progress(conn: &Connection, page: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO learning_progress(key, value) VALUES('current_page', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![page],
    )?;
    Ok(())
}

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

#[cfg(any(test, feature = "test-util"))]
pub mod testing {
    use super::{Connection, Result, apply_schema, apply_tuning_pragmas, run_pending_migrations};

    pub fn unmigrated_encrypted_conn(path: &std::path::Path) -> Result<Connection> {
        super::open_encrypted(path)
    }

    pub fn replicated_config_row(
        conn: &Connection,
        key: crate::config_store::RowKey<'_>,
        json: &str,
        updated_at: &str,
    ) -> Result<()> {
        conn.execute(
            "INSERT INTO config_rows (id, host_owner, noun, name, json, updated_at, updated_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?2)
             ON CONFLICT(noun, name, host_owner) DO UPDATE SET
                 json = excluded.json, updated_at = excluded.updated_at",
            rusqlite::params![
                utils::id::new(),
                key.host_owner,
                key.noun,
                key.name,
                json,
                updated_at
            ],
        )?;
        Ok(())
    }

    struct TestDbDir(std::path::PathBuf);

    impl Drop for TestDbDir {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    thread_local! {
        static TEST_DB_DIRS: std::cell::RefCell<Vec<TestDbDir>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(crate) fn seed_system_id(conn: &Connection) -> Result<()> {
        conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
            rusqlite::params![
                crate::config_store::LOCAL_SYSTEM_ID_SETTING,
                utils::id::new()
            ],
        )?;
        Ok(())
    }

    pub fn set_system_id(conn: &Connection, id: &str) -> Result<()> {
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            rusqlite::params![crate::config_store::LOCAL_SYSTEM_ID_SETTING, id],
        )?;
        Ok(())
    }

    pub fn clear_system_id(conn: &Connection) -> Result<()> {
        conn.execute(
            "DELETE FROM settings WHERE key = ?1",
            rusqlite::params![crate::config_store::LOCAL_SYSTEM_ID_SETTING],
        )?;
        Ok(())
    }

    pub fn test_conn() -> Result<Connection> {
        if super::THREAD_DB_PATH.with(|p| p.borrow().is_some()) {
            let conn = Connection::open_in_memory()?;
            apply_tuning_pragmas(&conn)?;
            apply_schema(&conn)?;
            run_pending_migrations(&conn)?;
            seed_system_id(&conn)?;
            return Ok(conn);
        }
        let dir = std::env::temp_dir().join(format!("orca-test-db-{}", utils::id::new()));
        let path = dir.join(super::APP_DB_FILE);
        TEST_DB_DIRS.with(|dirs| dirs.borrow_mut().push(TestDbDir(dir)));
        let conn = super::open_unencrypted(&path)?;
        super::set_thread_db_path(Some(&path.to_string_lossy()));
        Ok(conn)
    }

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
    fn the_public_guard_refuses_a_live_path_in_a_test_process() {
        let live = Path::new("/Users/someone/.orca").join("metrics.db");
        assert!(refuse_live_path(&live).is_err());
    }

    #[test]
    fn the_opted_in_binary_may_open_any_db() {
        let live = Path::new("/Users/someone/.orca").join(APP_DB_FILE);
        refuse_live_db(&live, true).unwrap();
    }

    #[test]
    fn a_test_scope_build_refuses_to_open_a_real_home_db_even_after_opting_in() {
        allow_live_db();
        let live = Path::new("/Users/someone/.orca").join(APP_DB_FILE);
        let err = open(&live).unwrap_err();
        assert!(err.to_string().contains("refusing a live"), "{err}");
        assert!(!live.exists());
    }

    #[test]
    fn test_processes_never_opt_in() {
        assert!(!live_db_allowed());
    }

    #[test]
    fn kdf_iter_value_selects_by_flag() {
        assert_eq!(kdf_iter_value(false), 64000);
        assert_eq!(kdf_iter_value(true), 4000);
    }

    #[test]
    fn durability_pragmas_selects_by_flag() {
        let prod = durability_pragmas(false);
        assert!(prod.contains("synchronous = FULL"), "{prod}");
        assert!(prod.contains("journal_mode = DELETE"), "{prod}");
        let fast = durability_pragmas(true);
        assert!(fast.contains("synchronous = OFF"), "{fast}");
        assert!(fast.contains("journal_mode = MEMORY"), "{fast}");
        assert!(!prod.contains("WAL") && !fast.contains("WAL"));
    }

    #[test]
    fn uuidv7_fn_mints_distinct_valid_ids_per_row() {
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
            {
                let conn = open_default().expect("open");
                conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
                    .expect("set wal");
            }
            ensure_rollback_journal().expect("ensure_rollback_journal");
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
    fn a_connection_opens_while_another_one_writes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("busy.db");
        let writer = open_unencrypted(&path).expect("open");
        writer.execute_batch("BEGIN IMMEDIATE").expect("write lock");
        let started = std::time::Instant::now();
        let reader = open_unencrypted(&path).expect("open beside a writer");
        assert!(started.elapsed() < BUSY_TIMEOUT);
        assert!(schema_version(&reader).expect("schema version") > 0);
    }

    #[test]
    fn a_connection_may_close_in_the_middle_of_a_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("closed.db");
        let writer = open_unencrypted(&path).expect("open");
        writer
            .execute_batch("BEGIN IMMEDIATE; CREATE TABLE unfinished (id INTEGER)")
            .expect("write");
        drop(writer);
        let unfinished = open_unencrypted(&path)
            .expect("reopen")
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'unfinished'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .expect("count");
        assert_eq!(unfinished, 0);
    }

    #[test]
    fn a_new_file_and_a_full_vacuum_both_choose_incremental_vacuum() {
        let mode = |conn: &Connection| -> i64 {
            conn.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
                .expect("auto_vacuum")
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let new = open_unencrypted(&dir.path().join("new.db")).expect("open");
        assert_eq!(mode(&new), 2);
        let old = Connection::open(dir.path().join("old.db")).expect("open");
        old.execute_batch("CREATE TABLE t (id INTEGER)")
            .expect("create");
        assert_eq!(mode(&old), 0);
        maintenance::vacuum(&old).expect("vacuum");
        assert_eq!(mode(&old), 2);
    }

    #[test]
    fn concurrent_first_opens_of_one_path_migrate_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("race.db");
        let start = std::sync::Barrier::new(8);
        let latest = discover_migrations().last().map_or(0, |m| m.version);
        let versions: Vec<i64> = std::thread::scope(|scope| {
            let opened: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        let conn = open_unencrypted(&path).expect("open");
                        schema_version(&conn).expect("schema version")
                    })
                })
                .collect();
            opened
                .into_iter()
                .map(|task| task.join().expect("task"))
                .collect()
        });
        assert_eq!(versions, vec![latest; 8]);
    }

    #[test]
    fn busy_timeout_active_on_fresh_connection() {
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
        assert_eq!(
            usize::try_from(applied_count(&conn).unwrap()).unwrap(),
            migration_count()
        );
    }

    #[test]
    fn routes_cleanup_migration_renames_columns_and_preserves_data() {
        let conn = Connection::open_in_memory().unwrap();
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

        let m = discover_migrations()
            .iter()
            .find(|m| m.version == 20_260_728_000_000)
            .expect("cleanup migration present");
        conn.execute_batch(&m.up).unwrap();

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

    #[test]
    fn learning_progress_round_trip() {
        let conn = test_conn().unwrap();
        assert!(get_learning_progress(&conn).unwrap().is_none());
        save_learning_progress(&conn, "page-42").unwrap();
        assert_eq!(
            get_learning_progress(&conn).unwrap().as_deref(),
            Some("page-42")
        );
        save_learning_progress(&conn, "page-99").unwrap();
        assert_eq!(
            get_learning_progress(&conn).unwrap().as_deref(),
            Some("page-99")
        );
    }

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

    #[test]
    fn fs_allow_unrestricted_seeded_false() {
        let conn = test_conn().unwrap();
        assert!(!fs_allow_unrestricted(&conn));
        feature_flags::set(&conn, "fs.allow_unrestricted", true).unwrap();
        assert!(fs_allow_unrestricted(&conn));
    }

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
    fn promotion_installs_the_verified_key_even_if_a_different_one_is_staged() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join(DB_KEY_FILE);
        let verified = "a".repeat(64);
        let interloper = "b".repeat(64);
        stage_pending_key(&key_path, &verified).unwrap();
        stage_pending_key(&key_path, &interloper).unwrap();
        promote_pending_key(&key_path, &verified).unwrap();
        assert_eq!(
            read_key_file(&key_path).unwrap().as_deref(),
            Some(verified.as_str())
        );
        assert_eq!(
            read_key_file(&pending_key_path(&key_path))
                .unwrap()
                .as_deref(),
            Some(interloper.as_str())
        );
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
    fn every_discovered_migration_has_its_own_version() {
        assert_eq!(duplicate_versions(discover_migrations()), Vec::<i64>::new());
    }

    #[test]
    fn duplicate_versions_are_named() {
        let at = |version: i64, slug: &str| Migration {
            version,
            slug: slug.to_owned(),
            up: String::new(),
            down: None,
        };
        assert_eq!(
            duplicate_versions(&[at(1, "a"), at(2, "b"), at(2, "c"), at(2, "d")]),
            vec![2]
        );
    }

    #[test]
    fn a_row_unknown_to_this_build_does_not_stop_startup() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, slug, applied_at) VALUES (99991231000000, 'from_a_newer_branch', 0)",
            [],
        )
        .unwrap();
        run_pending_migrations(&conn).unwrap();
    }

    #[test]
    fn a_different_slug_at_our_version_does_not_count_as_applied() {
        let conn = Connection::open_in_memory().unwrap();
        apply_tuning_pragmas(&conn).unwrap();
        apply_schema(&conn).unwrap();
        let bootstrap = discover_migrations()
            .iter()
            .find(|m| m.slug == "bootstrap_token")
            .expect("bootstrap_token migration");
        ensure_migrations_table(&conn).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, slug, applied_at) VALUES (?1, 'scenes', 0)",
            rusqlite::params![bootstrap.version],
        )
        .unwrap();
        run_pending_migrations(&conn).unwrap();
        let bootstrap_table: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'bootstrap_token')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(bootstrap_table);
        run_pending_migrations(&conn).unwrap();
        let recorded: Vec<String> = conn
            .prepare("SELECT slug FROM schema_migrations WHERE version = ?1 ORDER BY slug")
            .unwrap()
            .query_map(rusqlite::params![bootstrap.version], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(recorded, ["bootstrap_token", "scenes"]);
    }

    #[test]
    fn a_ledger_keyed_by_version_alone_is_rekeyed_by_version_and_slug() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                 version    INTEGER PRIMARY KEY,
                 slug       TEXT NOT NULL,
                 applied_at INTEGER NOT NULL
             );
             INSERT INTO schema_migrations VALUES (7, 'seven', 1);",
        )
        .unwrap();
        ensure_migrations_table(&conn).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (7, 'another_seven', 2)",
            [],
        )
        .unwrap();
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE version = 7",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 2);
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
    fn secrets_id_migration_gives_every_row_an_id_and_keeps_names() {
        let conn = test_conn().unwrap();
        revert_through(&conn, "secrets_id");
        for name in ["gitea.api.token", "orca.github_token"] {
            conn.execute(
                "INSERT INTO secrets (name, backend) VALUES (?1, 'inline')",
                rusqlite::params![name],
            )
            .unwrap();
        }
        migrate(&conn, MigrateDirection::Up, usize::MAX).unwrap();
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT name, id FROM secrets ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|(_, id)| utils::id::is_uuidv7(id)));
        assert_ne!(rows[0].1, rows[1].1);
        let found: String = conn
            .query_row(
                "SELECT id FROM secrets WHERE name = 'gitea.api.token'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, rows[0].1);
    }

    #[test]
    fn service_endpoints_migration_adds_then_drops_the_table() {
        let has_table = |c: &Connection| {
            c.prepare("SELECT id, origin_system_id FROM service_endpoints")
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
    fn device_tables_made_at_startup_by_an_older_build_keep_their_rows() {
        let conn = test_conn().unwrap();
        conn.execute_batch(
            "DELETE FROM schema_migrations WHERE slug = 'device_tables';
             INSERT INTO device_claims (id, user_id) VALUES ('lamp', 'u-1');
             DROP TABLE device_ids;",
        )
        .unwrap();
        run_pending_migrations(&conn).unwrap();
        let claims: i64 = conn
            .query_row("SELECT COUNT(*) FROM device_claims", [], |r| r.get(0))
            .unwrap();
        assert_eq!(claims, 1);
        conn.execute(
            "INSERT INTO device_ids (identity, id) VALUES ('mac:aa', 'lamp')",
            [],
        )
        .unwrap();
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
        apply_schema(&conn).expect("apply_schema");
        migrate(&conn, MigrateDirection::Up, usize::MAX).expect("migrate");

        assert!(table_exists(&conn, "mesh_peers"));
        assert!(
            !table_exists(&conn, "pod_peers"),
            "the pod-named table must be gone after the rename"
        );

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
        assert!(!tolerates_missing_table(
            "ALTER TABLE x RENAME TO y; -- orca:tolerate-missing-table"
        ));
    }
}

#[cfg(test)]
mod api_tokens_super_admin_tests {
    use crate::testing::{insert_user, test_conn};
    use crate::{MigrateDirection, migrate, schema_version};
    use rusqlite::Connection;

    const VERSION: i64 = 20_261_230_000_000;

    fn revert_later_migrations(conn: &Connection) -> anyhow::Result<()> {
        let later = crate::discover_migrations()
            .iter()
            .filter(|m| m.version > VERSION)
            .count();
        migrate(conn, MigrateDirection::Down, later)?;
        Ok(())
    }
    const TRIGGERS: [&str; 4] = [
        "credential_generation_token_update",
        "credential_generation_token_delete",
        "users_delete_revokes_credentials",
        "users_demotion_revokes_credentials",
    ];

    type TokenRow = (
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
    );

    #[derive(Debug, PartialEq, Eq)]
    struct Snapshot {
        version: i64,
        tokens: Vec<TokenRow>,
        unrevoked_sessions: Vec<String>,
        roles: Vec<(String, String)>,
        triggers: Vec<String>,
    }

    fn strings(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
        conn.prepare(sql)?.query_map([], |r| r.get(0))?.collect()
    }

    fn snapshot(conn: &Connection) -> anyhow::Result<Snapshot> {
        let tokens = conn
            .prepare(
                "SELECT id, name, token_hash, role, expires_at, user_id, can_mutate
                 FROM api_tokens ORDER BY id",
            )?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let roles = conn
            .prepare("SELECT id, role FROM users ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Snapshot {
            version: schema_version(conn)?,
            tokens,
            unrevoked_sessions: strings(
                conn,
                "SELECT id FROM sessions WHERE revoked_at IS NULL ORDER BY id",
            )?,
            roles,
            triggers: strings(
                conn,
                "SELECT name FROM sqlite_master WHERE type = 'trigger' ORDER BY name",
            )?,
        })
    }

    fn seeded_before_migration() -> anyhow::Result<Connection> {
        let conn = test_conn()?;
        revert_later_migrations(&conn)?;
        migrate(&conn, MigrateDirection::Down, 1)?;
        assert!(schema_version(&conn)? < VERSION);
        insert_user(&conn, "owner", "owner", "admin", "2026-01-01T00:00:00Z");
        insert_user(&conn, "second", "second", "admin", "2026-02-01T00:00:00Z");
        insert_user(&conn, "reader", "reader", "read", "2026-03-01T00:00:00Z");
        for (id, role, user) in [
            ("t-owner", "admin", "owner"),
            ("t-second", "admin", "second"),
            ("t-reader", "read", "reader"),
        ] {
            conn.execute(
                "INSERT INTO api_tokens
                    (id, name, token_hash, role, created_at, expires_at, user_id, can_mutate)
                 VALUES (?1, ?1, 'hash-' || ?1, ?2, '2026-01-01T00:00:00Z',
                         '2027-01-01T00:00:00Z', ?3, 1)",
                rusqlite::params![id, role, user],
            )?;
        }
        for user in ["owner", "second", "reader"] {
            conn.execute(
                "INSERT INTO sessions (id, user_id, created_at, last_used_at, expires_at)
                 VALUES ('s-' || ?1, ?1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z',
                         '2027-01-01T00:00:00Z')",
                [user],
            )?;
        }
        Ok(conn)
    }

    fn has_all_triggers(snapshot: &Snapshot) -> bool {
        TRIGGERS
            .iter()
            .all(|t| snapshot.triggers.iter().any(|n| n == t))
    }

    #[test]
    fn migrating_up_keeps_every_credential_and_promotes_only_the_owner() -> anyhow::Result<()> {
        let conn = seeded_before_migration()?;
        let before = snapshot(&conn)?;
        assert!(has_all_triggers(&before));
        migrate(&conn, MigrateDirection::Up, 1)?;
        let after = snapshot(&conn)?;
        assert_eq!(after.version, VERSION);
        assert_eq!(after.tokens, before.tokens);
        assert_eq!(after.unrevoked_sessions, before.unrevoked_sessions);
        assert_eq!(after.unrevoked_sessions.len(), 3);
        assert_eq!(role_of(&conn, "owner")?, "super-admin");
        assert_eq!(role_of(&conn, "second")?, "admin");
        assert_eq!(role_of(&conn, "reader")?, "read");
        assert!(has_all_triggers(&after));

        conn.execute("DELETE FROM users WHERE id = 'second'", [])?;
        let deleted = snapshot(&conn)?;
        assert!(deleted.tokens.iter().all(|t| t.0 != "t-second"));
        assert_eq!(deleted.tokens.len(), 2);
        assert!(deleted.unrevoked_sessions.iter().all(|s| s != "s-second"));
        assert_eq!(deleted.unrevoked_sessions.len(), 2);
        Ok(())
    }

    #[test]
    fn a_failure_midway_leaves_the_database_unchanged() -> anyhow::Result<()> {
        let conn = seeded_before_migration()?;
        conn.execute_batch("CREATE TABLE api_tokens_new (id TEXT PRIMARY KEY)")?;
        let before = snapshot(&conn)?;
        assert!(migrate(&conn, MigrateDirection::Up, usize::MAX).is_err());
        assert_eq!(snapshot(&conn)?, before);
        assert!(has_all_triggers(&before));
        assert_eq!(role_of(&conn, "owner")?, "admin");
        Ok(())
    }

    #[test]
    fn down_refuses_while_a_super_admin_token_exists() -> anyhow::Result<()> {
        let conn = test_conn()?;
        revert_later_migrations(&conn)?;
        insert_user(
            &conn,
            "owner",
            "owner",
            "super-admin",
            "2026-01-01T00:00:00Z",
        );
        conn.execute(
            "INSERT INTO api_tokens (id, name, token_hash, role, created_at, user_id)
             VALUES ('t', 't', 'h', 'super-admin', '2026-01-01T00:00:00Z', 'owner')",
            [],
        )?;
        let before = snapshot(&conn)?;
        assert!(migrate(&conn, MigrateDirection::Down, 1).is_err());
        assert_eq!(snapshot(&conn)?, before);
        Ok(())
    }

    #[test]
    fn down_without_super_admin_tokens_restores_the_old_check() -> anyhow::Result<()> {
        let conn = test_conn()?;
        revert_later_migrations(&conn)?;
        insert_user(&conn, "owner", "owner", "admin", "2026-01-01T00:00:00Z");
        conn.execute(
            "INSERT INTO api_tokens (id, name, token_hash, role, created_at, user_id)
             VALUES ('t', 't', 'h', 'admin', '2026-01-01T00:00:00Z', 'owner')",
            [],
        )?;
        let before = snapshot(&conn)?;
        migrate(&conn, MigrateDirection::Down, 1)?;
        let after = snapshot(&conn)?;
        assert!(after.version < VERSION);
        assert_eq!(after.tokens, before.tokens);
        assert!(has_all_triggers(&after));
        let refused = conn.execute(
            "INSERT INTO api_tokens (id, name, token_hash, role, created_at)
             VALUES ('u', 'u', 'i', 'super-admin', '2026-01-01T00:00:00Z')",
            [],
        );
        assert!(refused.is_err());
        Ok(())
    }

    const MIGRATION: &str =
        include_str!("../migrations/20261230000000__api_tokens_super_admin.up.sql");

    fn role_of(conn: &Connection, id: &str) -> rusqlite::Result<String> {
        conn.query_row("SELECT role FROM users WHERE id = ?1", [id], |r| r.get(0))
    }

    #[test]
    fn the_owner_admin_becomes_super_admin_and_others_are_unchanged() -> anyhow::Result<()> {
        let conn = test_conn()?;
        revert_later_migrations(&conn)?;
        insert_user(&conn, "owner", "owner", "admin", "2026-01-01T00:00:00Z");
        insert_user(&conn, "second", "second", "admin", "2026-02-01T00:00:00Z");
        insert_user(&conn, "reader", "reader", "read", "2026-03-01T00:00:00Z");
        conn.execute_batch(MIGRATION)?;
        assert_eq!(role_of(&conn, "owner")?, "super-admin");
        assert_eq!(role_of(&conn, "second")?, "admin");
        assert_eq!(role_of(&conn, "reader")?, "read");
        Ok(())
    }

    #[test]
    fn an_existing_super_admin_keeps_the_owner_as_is() -> anyhow::Result<()> {
        let conn = test_conn()?;
        revert_later_migrations(&conn)?;
        insert_user(&conn, "owner", "owner", "admin", "2026-01-01T00:00:00Z");
        insert_user(&conn, "boss", "boss", "super-admin", "2026-02-01T00:00:00Z");
        conn.execute_batch(MIGRATION)?;
        assert_eq!(role_of(&conn, "owner")?, "admin");
        Ok(())
    }

    #[test]
    fn a_token_can_carry_the_super_admin_tier() -> anyhow::Result<()> {
        let conn = test_conn()?;
        revert_later_migrations(&conn)?;
        conn.execute(
            "INSERT INTO api_tokens (id, name, token_hash, role, created_at)
             VALUES ('t', 't', 'h', 'super-admin', '2026-01-01T00:00:00Z')",
            [],
        )?;
        let refused = conn.execute(
            "INSERT INTO api_tokens (id, name, token_hash, role, created_at)
             VALUES ('u', 'u', 'i', 'root', '2026-01-01T00:00:00Z')",
            [],
        );
        assert!(refused.is_err());
        Ok(())
    }
}

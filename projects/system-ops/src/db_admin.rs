//! orca.db admin domain — schema status, migrate, up, down, stats,
//! retention sweep, compact (full VACUUM).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use derive_tool::orca_tool;

fn run_migrate(
    direction: db::MigrateDirection,
    steps: usize,
    label: &str,
) -> anyhow::Result<DbMigrateReport> {
    let conn = db::open_default()?;
    let before_applied = db::applied_count(&conn)?;
    let before = db::schema_version(&conn)?;
    let after = db::migrate(&conn, direction, steps)?;
    let after_applied = db::applied_count(&conn)?;
    let applied = after_applied.abs_diff(before_applied);
    Ok(DbMigrateReport {
        before,
        after,
        applied,
        direction: label.into(),
    })
}

// ── Shared outputs ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DbStatusReport {
    #[schemars(
        description = "Highest applied migration version (YYYYMMDDHHMMSS timestamp, or 0 if only the apply_schema baseline has run)."
    )]
    pub current: i64,
    #[schemars(description = "Total migrations compiled into this orca binary.")]
    pub total: u32,
    #[schemars(description = "Pending migration count (total - applied).")]
    pub pending: u32,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct DbMigrateReport {
    pub before: i64,
    pub after: i64,
    #[schemars(description = "Number of migrations applied (or rolled back) in this call.")]
    pub applied: u32,
    pub direction: String,
}

// ── Args (db lives in a fixed path — no locator args) ──────────────────────

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[orca(
    description = "Which facet `db.detail` reports. `summary` (schema version + pending count) is the default; `stats` returns per-table storage cost."
)]
pub enum DbDetailView {
    #[default]
    Summary,
    Stats,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Clone, Copy, Debug)]
pub struct DbDetailArgs {
    #[arg(long, value_enum, default_value = "summary")]
    #[serde(default)]
    #[orca(description = "Which facet to report. Defaults to `summary`.")]
    pub view: DbDetailView,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(description = "`db.detail` payload — one variant per `view`.")]
pub enum DbDetailOutput {
    Summary(DbStatusReport),
    Stats(DbStatsReport),
}

#[orca_tool(
    id = "32540b2f-d7b3-7696-a18b-89fcac72306b",
    domain = "db",
    verb = "detail",
    description = "Read-only DB detail. `view=summary` shows the current schema version and pending-migration count; `view=stats` returns per-table storage cost (bytes + row count) from the SQLite `dbstat` virtual table — use it to find which table drives db file growth."
)]
fn db_detail(args: DbDetailArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<DbDetailOutput> {
    let conn = db::open_default()?;
    match args.view {
        DbDetailView::Summary => {
            let current = db::schema_version(&conn)?;
            let total = u32::try_from(db::migration_count())?;
            let applied = db::applied_count(&conn)?;
            Ok(DbDetailOutput::Summary(DbStatusReport {
                current,
                total,
                pending: total.saturating_sub(applied),
            }))
        }
        DbDetailView::Stats => {
            let rows = db::maintenance::table_stats(&conn)?;
            let total_bytes = rows.iter().map(|r| r.bytes).sum();
            let tables = rows
                .into_iter()
                .map(|r| TableStatRow {
                    name: r.name,
                    bytes: r.bytes,
                    rows: r.rows,
                })
                .collect();
            Ok(DbDetailOutput::Stats(DbStatsReport {
                total_bytes,
                tables,
            }))
        }
    }
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[orca(description = "The `db.update` action.")]
pub enum DbUpdateAction {
    #[orca(description = "Apply all pending migrations.")]
    Migrate,
    #[orca(description = "Apply the next pending migration (one step).")]
    Up,
    #[orca(description = "Revert the most recently applied migration (one step).")]
    Down,
    #[orca(description = "Retention sweep: delete rows older than `days` from `table`.")]
    Sweep,
    #[orca(description = "Reclaim disk space (full `VACUUM`, or `incremental`).")]
    Compact,
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DbUpdateArgs {
    #[arg(long, value_enum)]
    #[schemars(description = "Which maintenance action to run.")]
    #[arg(help = "Which maintenance action to run")]
    pub action: DbUpdateAction,
    #[arg(long)]
    #[serde(default)]
    #[schemars(description = "`sweep`: table to sweep (currently only `session_events`).")]
    #[arg(help = "`sweep`: table to sweep (currently only `session_events`)")]
    pub table: Option<String>,
    #[arg(long, default_value_t = 14)]
    #[serde(default = "default_sweep_days")]
    #[schemars(description = "`sweep`: delete rows older than this many days. Default 14.")]
    #[arg(help = "`sweep`: delete rows older than this many days. Default 14.")]
    pub days: u32,
    #[arg(long, default_value_t = false)]
    #[serde(default)]
    #[schemars(
        description = "`compact`: run an `incremental_vacuum(pages)` instead of a full VACUUM."
    )]
    #[arg(help = "`compact`: run an `incremental_vacuum(pages)` instead of a full VACUUM")]
    pub incremental: bool,
    #[arg(long, default_value_t = 4096)]
    #[serde(default = "default_compact_pages")]
    #[schemars(
        description = "`compact`: pages to reclaim when `incremental=true`. Ignored for full VACUUM."
    )]
    #[arg(help = "`compact`: pages to reclaim when `incremental=true`. Ignored for full VACUUM.")]
    pub pages: u32,
}

const fn default_sweep_days() -> u32 {
    14
}

const fn default_compact_pages() -> u32 {
    4096
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(description = "`db.update` payload — one variant per `action`.")]
pub enum DbUpdateOutput {
    Migrate(DbMigrateReport),
    Sweep(DbSweepReport),
    Compact(DbCompactReport),
}

#[orca_tool(
    id = "86487502-82db-7446-bd36-0517110ed6f3",
    domain = "db",
    verb = "update",
    description = "[MUTATES STATE] Drive DB maintenance. `action`:\n- `migrate`: apply all pending migrations.\n- `up`: apply the next pending migration (one step).\n- `down`: revert the most recently applied migration (one step).\n- `sweep`: delete rows older than `days` from `table` (FTS5 mirrors cascade;\n  run `compact` afterwards to reclaim disk).\n- `compact`: reclaim disk space — full `VACUUM` (default) or `incremental`."
)]
fn db_update(args: DbUpdateArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<DbUpdateOutput> {
    let DbUpdateArgs {
        action,
        table,
        days,
        incremental,
        pages,
    } = args;
    match action {
        DbUpdateAction::Migrate => Ok(DbUpdateOutput::Migrate(run_migrate(
            db::MigrateDirection::Up,
            usize::MAX,
            "up-all",
        )?)),
        DbUpdateAction::Up => Ok(DbUpdateOutput::Migrate(run_migrate(
            db::MigrateDirection::Up,
            1,
            "up",
        )?)),
        DbUpdateAction::Down => Ok(DbUpdateOutput::Migrate(run_migrate(
            db::MigrateDirection::Down,
            1,
            "down",
        )?)),
        DbUpdateAction::Sweep => Ok(DbUpdateOutput::Sweep(db_sweep(table.as_deref(), days)?)),
        DbUpdateAction::Compact => Ok(DbUpdateOutput::Compact(db_compact(incremental, pages)?)),
    }
}

fn db_sweep(table: Option<&str>, days: u32) -> anyhow::Result<DbSweepReport> {
    let table = table.ok_or_else(|| anyhow::anyhow!("`table` is required for action=sweep"))?;
    let conn = db::open_default()?;
    let rows_removed = match table {
        "session_events" => db::maintenance::sweep_session_events(&conn, days)?,
        other => anyhow::bail!("unknown sweep table '{other}' (supported: session_events)"),
    };
    Ok(DbSweepReport {
        table: table.to_owned(),
        days,
        rows_removed,
    })
}

fn db_compact(incremental: bool, pages: u32) -> anyhow::Result<DbCompactReport> {
    let conn = db::open_default()?;
    let bytes_before: i64 = conn.query_row(
        "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size",
        [],
        |r| r.get(0),
    )?;
    let mode = if incremental {
        db::maintenance::incremental_vacuum(&conn, pages)?;
        "incremental".to_owned()
    } else {
        db::maintenance::vacuum(&conn)?;
        "full".to_owned()
    };
    let bytes_after: i64 = conn.query_row(
        "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size",
        [],
        |r| r.get(0),
    )?;
    Ok(DbCompactReport {
        mode,
        bytes_before,
        bytes_after,
    })
}

// ── stats / sweep / compact payloads (folded into detail{view}/update{action}) ─

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TableStatRow {
    pub name: String,
    pub bytes: i64,
    pub rows: i64,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DbStatsReport {
    #[schemars(description = "Total bytes across all user tables (sum of `tables[].bytes`).")]
    pub total_bytes: i64,
    #[schemars(description = "Per-table storage cost, sorted largest-first.")]
    pub tables: Vec<TableStatRow>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DbSweepReport {
    pub table: String,
    pub days: u32,
    pub rows_removed: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DbCompactReport {
    pub mode: String,
    pub bytes_before: i64,
    pub bytes_after: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ToolCtx;
    use contract::config::{Config, Model};
    use std::sync::Arc;

    fn empty_ctx() -> ToolCtx {
        // Unique per-invocation temp DB — a fixed shared /tmp path persisted a
        // stale schema across runs (breaking later migrations) and raced
        // concurrent in-process tests. Uniqueness eliminates both.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("orca-dbadmin-test-{}-{}", std::process::id(), n));
        std::fs::create_dir_all(&dir).expect("create temp ctx dir");
        ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: dir.clone(),
            memory_root: dir.clone(),
            db_path: dir.join("db-admin-test.db"),
            ports: contract::config::Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: contract::config::DevMode::Off,
        }))
    }

    fn update_args(action: DbUpdateAction) -> DbUpdateArgs {
        DbUpdateArgs {
            action,
            table: None,
            days: default_sweep_days(),
            incremental: false,
            pages: default_compact_pages(),
        }
    }

    #[tokio::test]
    async fn db_sweep_requires_table() {
        let ctx = empty_ctx();
        assert!(db_update(update_args(DbUpdateAction::Sweep), &ctx).is_err());
    }
}

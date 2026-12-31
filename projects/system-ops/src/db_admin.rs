#[orca::object(copy, verbatim)]
pub struct DbStatusReport {
    #[orca(
        description = "Highest applied migration version (YYYYMMDDHHMMSS timestamp, or 0 if only the apply_schema baseline has run)."
    )]
    pub current: i64,
    #[orca(description = "Total migrations compiled into this orca binary.")]
    pub total: u32,
    #[orca(description = "Pending migration count (total - applied).")]
    pub pending: u32,
}

#[orca::object(verbatim, no_clone)]
pub struct DbMigrateReport {
    pub before: i64,
    pub after: i64,
    #[orca(description = "Number of migrations applied (or rolled back) in this call.")]
    pub applied: u32,
    pub direction: String,
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    description = "Which facet `db.detail` reports. `summary` (schema version + pending count) is the default; `stats` returns per-table storage cost."
)]
pub enum DbDetailView {
    #[default]
    Summary,
    Stats,
}

#[orca::object(args, copy)]
#[orca(default)]
pub struct DbDetailArgs {
    #[arg(long, value_enum, default_value = "summary")]
    #[orca(default)]
    #[orca(description = "Which facet to report. Defaults to `summary`.")]
    pub view: DbDetailView,
}

#[orca::object(
    verbatim,
    no_clone,
    description = "`db.detail` payload — one variant per `view`."
)]
#[orca(untagged)]
pub enum DbDetailOutput {
    Summary(DbStatusReport),
    Stats(DbStatsReport),
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The `db.update` action."
)]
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

#[orca::object(args, no_clone, no_default)]
pub struct DbUpdateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which maintenance action to run.")]
    #[arg(help = "Which maintenance action to run")]
    pub action: DbUpdateAction,
    #[arg(long)]
    #[orca(description = "`sweep`: table to sweep (currently only `session_events`).")]
    #[arg(help = "`sweep`: table to sweep (currently only `session_events`)")]
    pub table: Option<String>,
    #[arg(long)]
    #[orca(
        default = 14,
        description = "`sweep`: delete rows older than this many days. Default 14."
    )]
    #[arg(help = "`sweep`: delete rows older than this many days. Default 14.")]
    pub days: u32,
    #[arg(long, value_enum, default_value_t)]
    #[orca(
        default,
        description = "`compact`: a full VACUUM, or an incremental one that reclaims a fixed batch of pages."
    )]
    pub compaction: Compaction,
}

pub const INCREMENTAL_PAGES: u32 = 4096;

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "lowercase",
    description = "How `compact` reclaims disk space."
)]
pub enum Compaction {
    #[default]
    #[orca(description = "A full `VACUUM`.")]
    Full,
    #[orca(description = "An `incremental_vacuum` of a fixed page batch.")]
    Incremental,
}

#[orca::object(
    verbatim,
    no_clone,
    description = "`db.update` payload — one variant per `action`."
)]
#[orca(untagged)]
pub enum DbUpdateOutput {
    Migrate(DbMigrateReport),
    Sweep(DbSweepReport),
    Compact(DbCompactReport),
}

#[orca::object]
pub struct TableStatRow {
    pub name: String,
    pub bytes: i64,
    pub rows: i64,
}

#[orca::object(no_clone)]
pub struct DbStatsReport {
    #[orca(description = "Total bytes across all user tables (sum of `tables[].bytes`).")]
    pub total_bytes: i64,
    #[orca(description = "Per-table storage cost, sorted largest-first.")]
    pub tables: Vec<TableStatRow>,
}

#[orca::object(no_clone)]
pub struct DbSweepReport {
    pub table: String,
    pub days: u32,
    pub rows_removed: u64,
}

#[orca::object(no_clone)]
pub struct DbCompactReport {
    pub mode: String,
    pub bytes_before: i64,
    pub bytes_after: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ToolCtx;
    use contract::config::Config;
    use std::sync::Arc;

    fn empty_ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(Config::isolated()))
    }

    fn update_args(action: DbUpdateAction) -> DbUpdateArgs {
        DbUpdateArgs {
            action,
            table: None,
            days: DbUpdateArgs::orca_default_days(),
            compaction: Compaction::default(),
        }
    }
}

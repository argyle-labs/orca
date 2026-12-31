use std::sync::Arc;

use anyhow::Result;
use contract::ToolCtx;
use contract::paging::{Page, PageParams};
use contract::resource::{SubList, SubResourceDecl};
use orca_inventory::workload::{Workload, WorkloadKey};
use system::journal_tools::{JournalEntry, JournalReadArgs};
use utils::BoxFuture;
use utils::time::Timestamp;

use system_ops::logs_tools::{LogLine, LogsArgs, daemon_log};

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "lowercase",
    description = "Which log a line came from."
)]
pub enum LogSource {
    #[orca(description = "The orca daemon's own log.")]
    Orca,
    #[orca(description = "The system's journal.")]
    Journal,
}

#[derive::orca_struct(description = "One log line of a workload, newest first.")]
pub struct WorkloadLog {
    pub source: LogSource,
    #[orca(optional, description = "The line's level, when it has one.")]
    pub level: Option<String>,
    #[orca(optional, description = "The journal unit that wrote it.")]
    pub unit: Option<String>,
    #[orca(optional)]
    pub at: Option<Timestamp>,
    pub text: String,
}

#[derive(Debug, Clone, Copy)]
pub struct WorkloadLogs;

tool_registry::orca_sublist!(WorkloadLogs = "workloads" / "logs");

enum PageCursor {
    Orca(Option<String>),
    Journal(Option<i64>),
}

const ORCA: &str = "orca:";
const JOURNAL: &str = "journal:";

impl PageCursor {
    fn parse(cursor: Option<&str>) -> Result<Self> {
        let Some(cursor) = cursor else {
            return Ok(Self::Orca(None));
        };
        if let Some(orca) = cursor.strip_prefix(ORCA) {
            return Ok(Self::Orca(Some(orca.to_owned())));
        }
        let journal = match cursor.strip_prefix(JOURNAL) {
            Some("") => Some(Self::Journal(None)),
            Some(secs) => secs.parse().ok().map(|s| Self::Journal(Some(s))),
            None => None,
        };
        journal.ok_or_else(|| {
            contract::OrcaError::invalid_field("cursor", "this cursor is not from this list")
        })
    }
}

fn orca_line(line: LogLine) -> WorkloadLog {
    WorkloadLog {
        source: LogSource::Orca,
        at: serde_json::from_str::<LineTime>(&line.message)
            .ok()
            .and_then(|l| l.timestamp)
            .and_then(|t| Timestamp::parse_rfc3339(&t).ok()),
        level: line.level,
        unit: None,
        text: line.message,
    }
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct LineTime {
    #[serde(default)]
    timestamp: Option<String>,
}

fn journal_line(entry: JournalEntry) -> WorkloadLog {
    WorkloadLog {
        source: LogSource::Journal,
        at: i128::from(entry.realtime_usec)
            .checked_mul(1_000)
            .and_then(Timestamp::from_unix_nanos),
        level: entry
            .priority
            .and_then(|p| serde_json::to_value(p).ok())
            .and_then(|v| v.as_str().map(str::to_owned)),
        unit: entry.unit,
        text: entry.message,
    }
}

fn journal_time(secs: i64) -> Option<String> {
    let at = Timestamp::from_unix_seconds(secs)?.to_rfc3339();
    let (date, time) = at.split_once('T')?;
    Some(format!("{date} {} UTC", time.get(..8)?))
}

async fn journal_page(until: Option<i64>, limit: usize) -> Result<Page<WorkloadLog>> {
    let args = JournalReadArgs {
        until: until.and_then(journal_time),
        lines: Some(limit),
        ..JournalReadArgs::default()
    };
    let read = match system::journal_tools::read(&args).await {
        Ok(read) => read,
        Err(e)
            if e.downcast_ref::<contract::OrcaError>()
                .is_some_and(|o| o.kind == contract::ErrorKind::Unavailable) =>
        {
            return Ok(Page::keyset(Vec::new(), None, None));
        }
        Err(e) => return Err(e),
    };
    let oldest = read.entries.first().map(|e| e.realtime_usec);
    let full = read.entries.len() >= limit;
    let items: Vec<WorkloadLog> = read.entries.into_iter().rev().map(journal_line).collect();
    let next = oldest
        .filter(|_| full)
        .and_then(|usec| i64::try_from(usec / 1_000_000).ok())
        .map(|secs| format!("{JOURNAL}{}", secs - 1));
    Ok(Page::keyset(items, next, None))
}

fn orca_page(cursor: Option<String>, limit: usize, ctx: &ToolCtx) -> Result<Page<WorkloadLog>> {
    let out = daemon_log(
        LogsArgs {
            tail: Some(limit),
            cursor,
            ..LogsArgs::default()
        },
        ctx,
    )?;
    let items: Vec<WorkloadLog> = out.lines.into_iter().rev().map(orca_line).collect();
    let next = out
        .next_cursor
        .map_or_else(|| JOURNAL.to_owned(), |c| format!("{ORCA}{c}"));
    Ok(Page::keyset(items, Some(next), None))
}

async fn relayed(
    peer: &str,
    key: &WorkloadKey,
    page: &PageParams,
    ctx: &ToolCtx,
) -> Result<Page<WorkloadLog>> {
    if ctx.relay_stops_here() {
        return Err(contract::mesh_relay::RelayedFanOut.into());
    }
    let svc = ctx.service::<Arc<dyn contract::RemoteExec>>()?;
    let args = serde_json::json!({ "id": key.id, "cursor": page.cursor, "limit": page.limit });
    let value = svc
        .exec(
            peer,
            WorkloadLogs::TOOL.name,
            args,
            contract::RemoteCallOrigin {
                caller: ctx.relay_caller(),
                correlation_id: ctx.correlation_id().map(str::to_owned),
            },
        )
        .await?;
    Ok(serde_json::from_value(value)?)
}

impl SubList for WorkloadLogs {
    type Of = Workload;
    type Item = WorkloadLog;

    fn list(
        key: WorkloadKey,
        page: PageParams,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<WorkloadLog>>> {
        Box::pin(async move {
            let id = key.id.as_str().to_owned();
            if id != system::host_identity::machine_id() {
                return relayed(&id, &key, &page, ctx).await;
            }
            let limit = page.effective_limit();
            match PageCursor::parse(page.cursor.as_deref())? {
                PageCursor::Orca(cursor) => orca_page(cursor, limit, ctx),
                PageCursor::Journal(until) => journal_page(until, limit).await,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workload_logs_are_admin_only() {
        assert_eq!(
            dispatch::required_role("workloads.logs.list"),
            Some("admin")
        );
    }

    #[test]
    fn a_cursor_walks_the_orca_log_then_the_journal() {
        assert!(matches!(
            PageCursor::parse(None).unwrap(),
            PageCursor::Orca(None)
        ));
        assert!(matches!(
            PageCursor::parse(Some("orca:1:5")).unwrap(),
            PageCursor::Orca(Some(c)) if c == "1:5"
        ));
        assert!(matches!(
            PageCursor::parse(Some("journal:")).unwrap(),
            PageCursor::Journal(None)
        ));
        assert!(matches!(
            PageCursor::parse(Some("journal:60")).unwrap(),
            PageCursor::Journal(Some(60))
        ));
        assert!(PageCursor::parse(Some("other")).is_err());
        assert_eq!(journal_time(60).as_deref(), Some("1970-01-01 00:01:00 UTC"));
    }
}

use chrono::DateTime;
use contract::ToolCtx;
use derive_tool::orca_tool;
use serde::{Deserialize, Serialize};
use system_ops::logs_tools::{LogLine, LogsOutput};

use crate::args::LogArgs;
use crate::build::{of_ref, txt, word};
use crate::model::{LogEntry, LogLevel, LogView, RefKind};
use crate::source::{NoFilter, fetch, fetch_all, is_local, not_built, roster, subject, v7};

const TAIL: usize = 200;

#[derive::orca_struct(serialize_only, no_schema, copy, verbatim)]
struct Tail {
    tail: usize,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct LogJson {
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    detail: Option<String>,
}

const LEVELS: [(&str, LogLevel); 3] = [
    ("info", LogLevel::Info),
    ("warn", LogLevel::Warn),
    ("error", LogLevel::Error),
];

fn level_of(raw: Option<&str>) -> Option<LogLevel> {
    let raw = raw?;
    LEVELS
        .into_iter()
        .find_map(|(name, level)| raw.eq_ignore_ascii_case(name).then_some(level))
}

#[must_use]
pub(crate) fn entries(lines: Vec<LogLine>) -> Vec<LogEntry> {
    let mut at = 0_i64;
    lines
        .into_iter()
        .map(|line| {
            let record = serde_json::from_str::<LogJson>(&line.message).ok();
            if let Some(ms) = record
                .as_ref()
                .and_then(|r| r.timestamp.as_deref())
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis())
            {
                at = ms;
            }
            let text = record.map_or_else(
                || line.message.clone(),
                |r| match (r.message, r.detail) {
                    (Some(m), Some(d)) => format!("{m}: {d}"),
                    (Some(m), None) => m,
                    (None, _) => line.message.clone(),
                },
            );
            LogEntry {
                at,
                level: level_of(line.level.as_deref()),
                text: txt(&text),
            }
        })
        .collect()
}

async fn names_a_service_or_workload(id: uuid::Uuid, ctx: &ToolCtx) -> anyhow::Result<bool> {
    let (instances, topology) = tokio::try_join!(
        fetch_all::<_, system_services::service_instance::ServiceInstanceListOutput>(
            "service.instance.list",
            &NoFilter {},
            ctx,
        ),
        fetch::<_, orca_inventory::MeshTopologyOutput>("system.topology", &NoFilter {}, ctx),
    )?;
    Ok(instances.iter().any(|s| v7(&s.id) == Some(id))
        || crate::topology::claims(&topology)
            .iter()
            .any(|(c, _)| v7(crate::source::claim_key(c)) == Some(id)))
}

#[orca_tool(
    id = "019b57ad-b38b-7185-9548-be7a596085fe",
    domain = "log",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["system.list", "system.logs", "service.instance.list", "system.topology"],
    description = "The recent orca log of this system, newest last, each line with its time and level. Another system's log, and a service's or workload's, need a copy kept on the mesh and are not built yet."
)]
async fn log_view_verb(args: LogArgs, ctx: &ToolCtx) -> anyhow::Result<LogView> {
    let members = roster(ctx).await?;
    let Some(member) = members.iter().find(|m| v7(&m.id) == Some(args.subject_id)) else {
        if names_a_service_or_workload(args.subject_id, ctx).await? {
            return not_built(
                "log.view",
                1617,
                "a service's or workload's log needs a journal copy kept on the mesh.",
            );
        }
        return Err(
            contract::OrcaError::not_found("Nothing in the fleet has this id")
                .with_code("log.unknown_subject")
                .into(),
        );
    };
    if !is_local(member) {
        return not_built(
            "log.view",
            1617,
            "another system's log needs a copy kept on the mesh; this system's log is shown here.",
        );
    }
    let subject = subject(RefKind::System, &member.id, &member.label).ok_or_else(|| {
        contract::OrcaError::internal(format!("system {} has no UUIDv7 id", member.label))
    })?;
    let tail: LogsOutput = fetch("system.logs", &Tail { tail: TAIL }, ctx).await?;
    Ok(LogView {
        title: vec![word("Logs of "), of_ref(&subject)],
        lines: entries(tail.lines),
        subject,
    })
}

#[cfg(test)]
mod tests {
    use crate::model::LogLevel;
    use system_ops::logs_tools::LogLine;

    #[test]
    fn a_json_line_keeps_its_time_message_and_level() {
        let lines: Vec<LogLine> = serde_json::from_str(
            r#"[{"level":"warn","message":"{\"timestamp\":\"2026-12-25T17:45:13Z\",\"message\":\"authorization refused\",\"detail\":\"requires admin\"}"},{"message":"plain line"}]"#,
        )
        .unwrap();
        let out = super::entries(lines);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].level, Some(LogLevel::Warn));
        assert_eq!(out[0].at, 1_798_220_713_000);
        assert_eq!(out[1].at, out[0].at);
        assert_eq!(out[1].level, None);
    }
}

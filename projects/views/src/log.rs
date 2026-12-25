use chrono::DateTime;
use derive_tool::orca_tool;
use serde::Deserialize;

use crate::args::LogArgs;
use crate::build::{id_of, of_ref, reference, txt, word};
use crate::model::{LogEntry, LogLevel, LogView, RefKind};
use crate::source::{Instances, LogQuery, Roster, TailLines, fetch, not_built};

const TAIL: usize = 200;

#[derive(Debug, Deserialize)]
struct LogJson {
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    detail: Option<String>,
}

fn level_of(raw: Option<&str>) -> LogLevel {
    match raw {
        Some("error") => LogLevel::Error,
        Some("warn") => LogLevel::Warn,
        _ => LogLevel::Info,
    }
}

#[must_use]
pub(crate) fn entries(system: &str, lines: Vec<crate::source::TailLine>) -> Vec<LogEntry> {
    let mut at = 0_i64;
    lines
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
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
                id: id_of(&format!("{system}:{at}:{i}")),
                at,
                level: level_of(line.level.as_deref()),
                text: txt(&text),
            }
        })
        .collect()
}

#[orca_tool(
    id = "019b57ad-b38b-7185-9548-be7a596085fe",
    domain = "log",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["system.list", "system.logs"],
    description = "The recent orca log of a system in the roster, newest last, each line with its time and level."
)]
async fn log_view_verb(args: LogArgs, ctx: &contract::ToolCtx) -> anyhow::Result<LogView> {
    let roster: Roster = fetch("system.list", &Instances { instances: true }, ctx).await?;
    let wanted = args.subject_id.to_string();
    let Some(member) = roster.members.into_iter().find(|m| m.id == wanted) else {
        return not_built(
            "log.view",
            1617,
            "logs are served for systems; services, workloads and mounts get theirs with their seams.",
        );
    };
    let tail: TailLines = fetch(
        "system.logs",
        &LogQuery {
            tail: TAIL,
            system_id: member.id.clone(),
        },
        ctx,
    )
    .await?;
    let subject = reference(RefKind::System, &member.id, &member.label);
    Ok(LogView {
        title: vec![word("Logs of "), of_ref(&subject)],
        lines: entries(&member.id, tail.lines),
        subject,
    })
}

#[cfg(test)]
mod tests {
    use crate::model::LogLevel;
    use crate::source::TailLine;

    #[test]
    fn a_json_line_keeps_its_time_message_and_level() {
        let lines = vec![
            TailLine {
                level: Some("warn".to_owned()),
                message: r#"{"timestamp":"2026-12-25T17:45:13Z","message":"authorization refused","detail":"requires admin"}"#.to_owned(),
            },
            TailLine {
                level: None,
                message: "plain line".to_owned(),
            },
        ];
        let out = super::entries("s", lines);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].level, LogLevel::Warn);
        assert_eq!(out[0].at, 1_798_220_713_000);
        assert_eq!(out[1].at, out[0].at);
        assert_eq!(out[1].level, LogLevel::Info);
    }
}

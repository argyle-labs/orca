//! `system.journal.read`: a typed, filtered read of the host's systemd journal.
//!
//! Every filter becomes one `--flag=value` argument to `journalctl -o json`,
//! run through the core process runner with no shell, so no filter can name a
//! path or smuggle another option. Messages pass through the logging redactor
//! before they leave the host.

use derive::orca_tool;
use plugin_toolkit::process::{Command, Output};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const JOURNALCTL: &str = "journalctl";
const DEFAULT_LINES: usize = 200;
pub const MAX_LINES: usize = 1_000;
const MAX_FILTER_LEN: usize = 256;
const MAX_TIME_LEN: usize = 64;

#[derive(
    clap::ValueEnum, Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq,
)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Emerg,
    Alert,
    Crit,
    Err,
    Warning,
    Notice,
    Info,
    Debug,
}

impl Priority {
    fn as_str(self) -> &'static str {
        match self {
            Priority::Emerg => "emerg",
            Priority::Alert => "alert",
            Priority::Crit => "crit",
            Priority::Err => "err",
            Priority::Warning => "warning",
            Priority::Notice => "notice",
            Priority::Info => "info",
            Priority::Debug => "debug",
        }
    }

    fn from_level(level: &str) -> Option<Priority> {
        Some(match level {
            "0" => Priority::Emerg,
            "1" => Priority::Alert,
            "2" => Priority::Crit,
            "3" => Priority::Err,
            "4" => Priority::Warning,
            "5" => Priority::Notice,
            "6" => Priority::Info,
            "7" => Priority::Debug,
            _ => return None,
        })
    }
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct JournalReadArgs {
    /// Only entries from this systemd unit, e.g. `systemd-logind.service`.
    #[arg(long)]
    pub unit: Option<String>,
    /// Entries at or after this time, in any form `journalctl --since` takes
    /// (`-1h`, `today`, `2026-12-01 08:00`).
    #[arg(long)]
    pub since: Option<String>,
    /// Entries at or before this time, same forms as `since`.
    #[arg(long)]
    pub until: Option<String>,
    /// Only entries at this priority or more severe.
    #[arg(long, value_enum)]
    pub priority: Option<Priority>,
    /// Only entries whose message matches this pattern (journalctl `--grep`).
    #[arg(long)]
    pub grep: Option<String>,
    /// Most recent entries to return. Default 200, clamped to [1, 1000].
    #[arg(long)]
    pub lines: Option<usize>,
    /// Only kernel messages.
    #[arg(long)]
    #[serde(default)]
    pub kernel: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    /// Microseconds since the Unix epoch.
    pub realtime_usec: u64,
    pub priority: Option<Priority>,
    pub unit: Option<String>,
    pub identifier: Option<String>,
    pub message: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct JournalReadOutput {
    /// Oldest first.
    pub entries: Vec<JournalEntry>,
    /// journalctl's own warning, e.g. that this user cannot see the system
    /// journal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

fn check_filter(
    name: &str,
    value: &str,
    max: usize,
    allowed: impl Fn(char) -> bool,
) -> anyhow::Result<()> {
    if value.is_empty() || value.len() > max || !value.chars().all(allowed) {
        anyhow::bail!("invalid {name}: {value:?}");
    }
    Ok(())
}

fn unit_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "@._:-\\".contains(c)
}

fn time_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || " :.-+".contains(c)
}

pub fn lines_cap(requested: Option<usize>) -> usize {
    requested.unwrap_or(DEFAULT_LINES).clamp(1, MAX_LINES)
}

pub fn journalctl_args(args: &JournalReadArgs) -> anyhow::Result<Vec<String>> {
    let mut argv = vec![
        "--no-pager".to_string(),
        "--quiet".to_string(),
        "--output=json".to_string(),
        format!("--lines={}", lines_cap(args.lines)),
    ];
    if let Some(unit) = &args.unit {
        check_filter("unit", unit, MAX_FILTER_LEN, unit_char)?;
        argv.push(format!("--unit={unit}"));
    }
    if let Some(since) = &args.since {
        check_filter("since", since, MAX_TIME_LEN, time_char)?;
        argv.push(format!("--since={since}"));
    }
    if let Some(until) = &args.until {
        check_filter("until", until, MAX_TIME_LEN, time_char)?;
        argv.push(format!("--until={until}"));
    }
    if let Some(priority) = args.priority {
        argv.push(format!("--priority={}", priority.as_str()));
    }
    if let Some(grep) = &args.grep {
        check_filter("grep", grep, MAX_FILTER_LEN, |c| !c.is_control())?;
        argv.push(format!("--grep={grep}"));
    }
    if args.kernel {
        argv.push("--dmesg".to_string());
    }
    Ok(argv)
}

#[derive(Deserialize)]
struct ExportRecord {
    #[serde(rename = "__REALTIME_TIMESTAMP")]
    realtime: Option<String>,
    #[serde(rename = "PRIORITY")]
    priority: Option<String>,
    #[serde(rename = "_SYSTEMD_UNIT")]
    unit: Option<String>,
    #[serde(rename = "SYSLOG_IDENTIFIER")]
    identifier: Option<String>,
    #[serde(rename = "MESSAGE")]
    message: Option<ExportMessage>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ExportMessage {
    Text(String),
    Bytes(Vec<u8>),
}

fn message_text(message: Option<ExportMessage>) -> String {
    match message {
        Some(ExportMessage::Text(text)) => text,
        Some(ExportMessage::Bytes(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        None => String::new(),
    }
}

pub fn parse_export(stdout: &[u8], cap: usize) -> Vec<JournalEntry> {
    let entries: Vec<JournalEntry> = String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<ExportRecord>(line).ok())
        .map(|record| JournalEntry {
            realtime_usec: record
                .realtime
                .and_then(|t| t.parse().ok())
                .unwrap_or_default(),
            priority: record.priority.as_deref().and_then(Priority::from_level),
            unit: record.unit,
            identifier: record.identifier,
            message: utils::scrub::redact_text(&message_text(record.message)),
        })
        .collect();
    let over = entries.len().saturating_sub(cap);
    entries.into_iter().skip(over).collect()
}

fn into_output(output: Output, cap: usize) -> anyhow::Result<JournalReadOutput> {
    let stderr = utils::scrub::redact_text(String::from_utf8_lossy(&output.stderr).trim());
    let entries = parse_export(&output.stdout, cap);
    if !output.status.success
        && entries.is_empty()
        && !stderr.is_empty()
        && !stderr.contains("No entries")
    {
        anyhow::bail!("journalctl (exit {:?}): {stderr}", output.status.code);
    }
    Ok(JournalReadOutput {
        entries,
        notice: (!stderr.is_empty()).then_some(stderr),
    })
}

pub async fn read(args: &JournalReadArgs) -> anyhow::Result<JournalReadOutput> {
    let argv = journalctl_args(args)?;
    let output = Command::new(JOURNALCTL).args(argv).output().await?;
    into_output(output, lines_cap(args.lines))
}

/// Read this host's systemd journal (or a peer's via `--peer`), filtered by
/// unit, time window, priority, and a message pattern. Returns at most 1000
/// entries, oldest first, with secrets redacted.
#[orca_tool(domain = "system.journal", verb = "read", role = "read")]
async fn system_journal_read(
    args: JournalReadArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<JournalReadOutput> {
    read(&args).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::process::ExitStatus;

    fn exited(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus {
                success: code == 0,
                code: Some(code),
            },
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn journal_read_requires_the_read_role() {
        assert_eq!(dispatch::required_role("system.journal.read"), Some("read"));
    }

    #[test]
    fn lines_are_capped_at_one_thousand() {
        assert_eq!(lines_cap(None), DEFAULT_LINES);
        assert_eq!(lines_cap(Some(0)), 1);
        assert_eq!(lines_cap(Some(50_000)), MAX_LINES);
        let argv = journalctl_args(&JournalReadArgs {
            lines: Some(50_000),
            ..Default::default()
        })
        .unwrap();
        assert!(argv.contains(&"--lines=1000".to_string()));
    }

    #[test]
    fn every_filter_is_one_flag_argument() {
        let argv = journalctl_args(&JournalReadArgs {
            unit: Some("systemd-logind.service".into()),
            since: Some("-2h".into()),
            until: Some("2026-12-01 08:00".into()),
            priority: Some(Priority::Warning),
            grep: Some("inhibit; rm -rf /".into()),
            lines: Some(10),
            kernel: true,
        })
        .unwrap();
        assert_eq!(
            argv,
            [
                "--no-pager",
                "--quiet",
                "--output=json",
                "--lines=10",
                "--unit=systemd-logind.service",
                "--since=-2h",
                "--until=2026-12-01 08:00",
                "--priority=warning",
                "--grep=inhibit; rm -rf /",
                "--dmesg",
            ]
        );
    }

    #[test]
    fn filters_that_could_name_a_path_or_option_are_refused() {
        for args in [
            JournalReadArgs {
                unit: Some("../../etc/passwd".into()),
                ..Default::default()
            },
            JournalReadArgs {
                unit: Some("x --file=/etc/shadow".into()),
                ..Default::default()
            },
            JournalReadArgs {
                since: Some("today\n--file=/x".into()),
                ..Default::default()
            },
            JournalReadArgs {
                grep: Some("a\nb".into()),
                ..Default::default()
            },
            JournalReadArgs {
                unit: Some(String::new()),
                ..Default::default()
            },
        ] {
            assert!(journalctl_args(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn export_lines_parse_into_entries() {
        let stdout = concat!(
            r#"{"__REALTIME_TIMESTAMP":"1764800000000000","PRIORITY":"6","_SYSTEMD_UNIT":"systemd-logind.service","SYSLOG_IDENTIFIER":"systemd-logind","MESSAGE":"The system will suspend now!"}"#,
            "\n",
            r#"{"__REALTIME_TIMESTAMP":"1764800000000001","PRIORITY":"4","MESSAGE":[104,105]}"#,
            "\n",
            "not json\n",
            r#"{"__REALTIME_TIMESTAMP":"1764800000000002","MESSAGE":null}"#,
            "\n",
        );
        let entries = parse_export(stdout.as_bytes(), MAX_LINES);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].realtime_usec, 1_764_800_000_000_000);
        assert_eq!(entries[0].priority, Some(Priority::Info));
        assert_eq!(entries[0].unit.as_deref(), Some("systemd-logind.service"));
        assert_eq!(entries[0].message, "The system will suspend now!");
        assert_eq!(entries[1].priority, Some(Priority::Warning));
        assert_eq!(entries[1].message, "hi");
        assert_eq!(entries[2].message, "");
    }

    #[test]
    fn parse_keeps_only_the_newest_entries_within_the_cap() {
        let stdout: String = (0..5)
            .map(|i| format!("{{\"__REALTIME_TIMESTAMP\":\"{i}\",\"MESSAGE\":\"m{i}\"}}\n"))
            .collect();
        let entries = parse_export(stdout.as_bytes(), 2);
        let messages: Vec<&str> = entries.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(messages, ["m3", "m4"]);
    }

    #[test]
    fn messages_are_redacted() {
        let stdout = r#"{"__REALTIME_TIMESTAMP":"1","MESSAGE":"login password=hunter2 ok"}"#;
        let entries = parse_export(stdout.as_bytes(), MAX_LINES);
        assert!(
            !entries[0].message.contains("hunter2"),
            "{}",
            entries[0].message
        );
    }

    #[test]
    fn a_failed_run_is_an_error_but_no_matches_is_empty() {
        assert!(
            into_output(
                exited(1, "", "Failed to open journal: permission denied"),
                10
            )
            .is_err()
        );
        let empty = into_output(exited(1, "", ""), 10).unwrap();
        assert!(empty.entries.is_empty());
        assert!(empty.notice.is_none());
        let none = into_output(exited(1, "", "-- No entries --"), 10).unwrap();
        assert!(none.entries.is_empty());
    }

    #[test]
    fn the_user_journal_hint_is_surfaced() {
        let out = into_output(
            exited(
                0,
                r#"{"__REALTIME_TIMESTAMP":"1","MESSAGE":"x"}"#,
                "Hint: You are currently not seeing messages from other users and the system.",
            ),
            10,
        )
        .unwrap();
        assert_eq!(out.entries.len(), 1);
        assert!(out.notice.unwrap().contains("other users"));
    }
}

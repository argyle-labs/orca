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
use std::time::Duration;

const JOURNALCTL: &str = "journalctl";
const DEFAULT_LINES: usize = 200;
pub const MAX_LINES: usize = 1_000;
const MAX_FILTER_LEN: usize = 256;
const MAX_TIME_LEN: usize = 64;
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024;
pub const MAX_STDOUT_BYTES: usize = MAX_LINES * (MAX_MESSAGE_BYTES + 4 * 1024);
const JOURNALCTL_BUDGET: Duration = Duration::from_secs(10);
const UNREADABLE: &str = "the system journal is not readable by orca on this host";
const NO_JOURNAL: &str = "this host has no systemd journal (journalctl is not installed)";

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive::orca_struct(args)]
#[derive(Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct JournalReadArgs {
    #[arg(long)]
    #[orca(description = "Only entries from this systemd unit, e.g. `systemd-logind.service`.")]
    pub unit: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Entries at or after this time, in any form `journalctl --since` takes (`-1h`, `today`, `2026-12-01 08:00`)."
    )]
    pub since: Option<String>,
    #[arg(long)]
    #[orca(description = "Entries at or before this time, same forms as `since`.")]
    pub until: Option<String>,
    #[arg(long, value_enum)]
    #[orca(description = "Only entries at this priority or more severe.")]
    pub priority: Option<Priority>,
    #[arg(long)]
    #[orca(description = "Only entries whose message matches this pattern (journalctl `--grep`).")]
    pub grep: Option<String>,
    #[arg(long)]
    #[orca(description = "Most recent entries to return. Default 200, clamped to [1, 1000].")]
    pub lines: Option<usize>,
    #[arg(long)]
    #[serde(default)]
    #[orca(description = "Only kernel messages.")]
    pub kernel: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    #[schemars(description = "Microseconds since the Unix epoch.")]
    pub realtime_usec: u64,
    pub priority: Option<Priority>,
    pub unit: Option<String>,
    pub identifier: Option<String>,
    pub message: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct JournalReadOutput {
    #[schemars(description = "Oldest first.")]
    pub entries: Vec<JournalEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "journalctl's own warning, e.g. that this user cannot see the system journal."
    )]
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

pub fn truncate_message(mut text: String) -> String {
    if text.len() > MAX_MESSAGE_BYTES {
        let mut end = MAX_MESSAGE_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

pub fn capped_stdout(stdout: &[u8]) -> &[u8] {
    if stdout.len() <= MAX_STDOUT_BYTES {
        return stdout;
    }
    let head = &stdout[..MAX_STDOUT_BYTES];
    match head.iter().rposition(|&b| b == b'\n') {
        Some(last) => &head[..last],
        None => &[],
    }
}

pub fn parse_export(stdout: &[u8], cap: usize) -> Vec<JournalEntry> {
    let entries: Vec<JournalEntry> = String::from_utf8_lossy(capped_stdout(stdout))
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
            message: utils::scrub::redact_text(&truncate_message(message_text(record.message))),
        })
        .collect();
    let over = entries.len().saturating_sub(cap);
    entries.into_iter().skip(over).collect()
}

fn into_output(output: Output, cap: usize) -> anyhow::Result<JournalReadOutput> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let entries = parse_export(&output.stdout, cap);
    let no_matches = stderr.trim().is_empty() || stderr.contains("No entries");
    if !output.status.success && entries.is_empty() && !no_matches {
        let denied = [
            "ermission denied",
            "Access denied",
            "No journal files were opened",
        ]
        .iter()
        .any(|needle| stderr.contains(needle));
        if denied {
            return Err(contract::OrcaError::forbidden(UNREADABLE).into());
        }
        anyhow::bail!("journalctl failed (exit {:?})", output.status.code);
    }
    let notice = stderr
        .lines()
        .find(|line| line.starts_with("Hint:"))
        .map(|hint| utils::scrub::redact_text(&truncate_message(hint.to_string())));
    Ok(JournalReadOutput { entries, notice })
}

pub async fn read(args: &JournalReadArgs) -> anyhow::Result<JournalReadOutput> {
    run_journalctl(JOURNALCTL, journalctl_args(args)?, lines_cap(args.lines)).await
}

async fn run_journalctl(
    program: &str,
    argv: Vec<String>,
    cap: usize,
) -> anyhow::Result<JournalReadOutput> {
    let output = match Command::new(program)
        .args(argv)
        .output_within(JOURNALCTL_BUDGET)
        .await
    {
        Ok(Some(output)) => output,
        Ok(None) => {
            return Err(contract::OrcaError::timeout(format!(
                "journalctl did not finish within {JOURNALCTL_BUDGET:?}"
            ))
            .into());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(contract::OrcaError::unavailable(NO_JOURNAL).into());
        }
        Err(e) => return Err(e.into()),
    };
    into_output(output, cap)
}

#[orca_tool(
    domain = "system.journal",
    verb = "read",
    role = "admin",
    description = "Read this host's systemd journal (or a peer's via `--peer`), filtered by unit, time window, priority, and a message pattern. Returns at most 1000 entries, oldest first, with secrets redacted."
)]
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

    fn kind_and_message(e: &anyhow::Error) -> Option<(contract::ErrorKind, &str)> {
        e.downcast_ref::<contract::OrcaError>()
            .map(|oe| (oe.kind, oe.message.as_str()))
    }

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
    fn journal_read_requires_the_admin_role() {
        assert_eq!(
            dispatch::required_role("system.journal.read"),
            Some("admin")
        );
    }

    #[tokio::test]
    async fn a_read_caller_is_refused_without_naming_the_role() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: contract::config::Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: dir.path().to_path_buf(),
            memory_root: dir.path().to_path_buf(),
            db_path: dir.path().join("ctx.db"),
            ports: Default::default(),
        }))
        .with_auth(contract::CallerIdentity {
            user_id: "u".into(),
            username: "u".into(),
            role: "read".into(),
            can_mutate: false,
        });
        let err = dispatch::dispatch("system.journal.read", serde_json::json!({}), &ctx)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("permission denied"), "{err}");
        assert!(!err.contains("admin"), "{err}");
    }

    #[test]
    fn long_messages_are_cut_before_redaction() {
        let long = format!("password=hunter2 {}", "é".repeat(MAX_MESSAGE_BYTES));
        let stdout = serde_json::to_string(&serde_json::json!({
            "__REALTIME_TIMESTAMP": "1",
            "MESSAGE": long,
        }))
        .unwrap();
        let entries = parse_export(stdout.as_bytes(), MAX_LINES);
        assert!(!entries[0].message.contains("hunter2"));
        assert!(entries[0].message.len() <= MAX_MESSAGE_BYTES);
        assert_eq!(truncate_message("short".into()), "short");
    }

    #[test]
    fn captured_stdout_is_capped_on_a_line_boundary() {
        let line = format!("{}\n", "x".repeat(1024));
        let big = line.repeat(MAX_STDOUT_BYTES / line.len() + 10);
        let capped = capped_stdout(big.as_bytes());
        assert!(capped.len() <= MAX_STDOUT_BYTES);
        assert!(capped.ends_with(b"x"));
        assert_eq!(capped_stdout(b"small"), b"small");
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
        let denied = into_output(
            exited(
                1,
                "",
                "Failed to open /var/log/journal/abc: Permission denied",
            ),
            10,
        )
        .unwrap_err();
        assert_eq!(
            kind_and_message(&denied),
            Some((contract::ErrorKind::Forbidden, UNREADABLE))
        );
        let other = into_output(exited(2, "", "Failed to parse /etc/x"), 10)
            .unwrap_err()
            .to_string();
        assert!(!other.contains("/etc/x"), "{other}");
        let empty = into_output(exited(1, "", ""), 10).unwrap();
        assert!(empty.entries.is_empty());
        assert!(empty.notice.is_none());
        let none = into_output(exited(1, "", "-- No entries --"), 10).unwrap();
        assert!(none.entries.is_empty());
    }

    #[tokio::test]
    async fn a_host_without_journalctl_has_no_systemd_journal() {
        let err = run_journalctl("orca-test-no-such-journalctl", Vec::new(), 1)
            .await
            .unwrap_err();
        assert_eq!(
            kind_and_message(&err),
            Some((contract::ErrorKind::Unavailable, NO_JOURNAL))
        );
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

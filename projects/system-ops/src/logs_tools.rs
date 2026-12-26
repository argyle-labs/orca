//! Read-only tail/filter/paginate over this host's daemon log.
//!
//! `system.logs` reads `~/.orca/logs/daemon.log` from the END in bounded
//! chunks so a 47 MB log never lands in memory. The verb is
//! peer-dispatchable: `orca system logs --peer <host>` runs the same read on
//! a remote host over the mesh, making it the enabling primitive for
//! diagnosing a peer whose `system.detail` is failing.
//!
//! Paging goes backwards in time: `next_cursor` is the byte offset the
//! returned window started at; pass it back as `cursor` to fetch the
//! next-older window. `None` means the start of file was reached.

use contract::config::{APP_DAEMON_JSONL_FILE, APP_LOGS_SUBDIR, APP_STATE_DIR};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};

const DEFAULT_TAIL: usize = 200;
const MIN_TAIL: usize = 1;
const MAX_TAIL: usize = 5_000;

const DEFAULT_MAX_BYTES: u64 = 4 * 1024 * 1024;
const MIN_MAX_BYTES: u64 = 64 * 1024;
const MAX_MAX_BYTES: u64 = 64 * 1024 * 1024;

const CHUNK: usize = 64 * 1024;

const MAX_ROTATED_GENERATION: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LogCursor {
    generation: u32,
    offset: u64,
}

impl LogCursor {
    fn parse(raw: &str) -> anyhow::Result<Self> {
        let invalid = || anyhow::anyhow!("invalid cursor: {raw}");
        let (generation, offset) = raw.split_once(':').map_or(Ok((0, raw)), |(g, o)| {
            g.parse::<u32>().map(|g| (g, o)).map_err(|_| invalid())
        })?;
        if generation > MAX_ROTATED_GENERATION {
            return Err(invalid());
        }
        let offset = offset.parse::<u64>().map_err(|_| invalid())?;
        Ok(Self { generation, offset })
    }

    fn render(self) -> String {
        if self.generation == 0 {
            self.offset.to_string()
        } else {
            format!("{}:{}", self.generation, self.offset)
        }
    }
}

fn generation_path(base: &str, generation: u32) -> String {
    if generation == 0 {
        base.to_owned()
    } else {
        format!("{base}.{generation}")
    }
}

fn older_generation(base: &str, generation: u32) -> Option<LogCursor> {
    let older = generation
        .checked_add(1)
        .filter(|g| *g <= MAX_ROTATED_GENERATION)?;
    let len = std::fs::metadata(generation_path(base, older)).ok()?.len();
    Some(LogCursor {
        generation: older,
        offset: len,
    })
}

/// Best-effort log severity, ordered least → most severe for the
/// minimum-level filter.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "error" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }
}

/// Strip ANSI escape sequences (`ESC [ ... m` etc.) so a color-coded level
/// token still matches.
fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Consume until a letter (the final byte of a CSI/SGR sequence).
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Best-effort severity of a log line. Matches the first uppercase level
/// token the tracing fmt subscriber emits. `None` when no token is found
/// (continuation / stack-trace lines pass level filters).
fn parse_level(line: &str) -> Option<Level> {
    let clean = strip_ansi(line);
    for tok in clean.split(|c: char| !c.is_ascii_alphabetic()) {
        match tok {
            "ERROR" => return Some(Level::Error),
            "WARN" => return Some(Level::Warn),
            "INFO" => return Some(Level::Info),
            "DEBUG" => return Some(Level::Debug),
            "TRACE" => return Some(Level::Trace),
            _ => {}
        }
    }
    None
}

fn resolve_log_path(home: &std::path::Path) -> String {
    let home = home.display();
    let logs_dir = format!("{home}/{APP_STATE_DIR}/{APP_LOGS_SUBDIR}");
    // The STRUCTURED log. This read `daemon.log` — the supervisor's
    // stdout/stderr capture — which after the stream split holds only panics
    // and early-boot output, so `system.logs` would have returned almost
    // nothing.
    format!("{logs_dir}/{APP_DAEMON_JSONL_FILE}")
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    #[schemars(
        description = "Best-effort parsed severity (`error`|`warn`|`info`|`debug`|`trace`), or `None` for lines with no recognizable level token."
    )]
    pub level: Option<String>,
    #[schemars(description = "The full raw line, trailing newline trimmed.")]
    pub message: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct LogsArgs {
    #[arg(long)]
    #[orca(
        description = "Number of most-recent lines to return. Default 200, clamped to [1, 5000]."
    )]
    pub tail: Option<usize>,
    #[arg(long)]
    #[orca(description = "Case-insensitive substring filter applied to each line.")]
    pub grep: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Minimum level to keep: one of error|warn|info|debug|trace (case-insensitive). Lines with no parseable level always pass."
    )]
    pub level: Option<String>,
    #[arg(long = "max-bytes")]
    #[orca(
        description = "Scan cap in bytes, measured back from the tail. Default 4 MiB, clamped to [64 KiB, 64 MiB]."
    )]
    pub max_bytes: Option<u64>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`, for paging further back in time — past the start of `daemon.jsonl` into its rotated `daemon.jsonl.N` files. Omit to read from the end of the current log."
    )]
    pub cursor: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LogsOutput {
    #[schemars(description = "The resolved log path that was read.")]
    pub path: String,
    #[schemars(description = "The returned window, oldest first.")]
    pub lines: Vec<LogLine>,
    #[schemars(
        description = "Cursor to pass back as `cursor` for the next-older window, continuing into the rotated `daemon.jsonl.N` files. `None` when the oldest kept log was fully read."
    )]
    pub next_cursor: Option<String>,
    #[schemars(
        description = "True if the `max_bytes` scan cap stopped the read before `tail` lines were gathered."
    )]
    pub truncated: bool,
}

/// Result of scanning the file backwards from `end`.
struct LogScan {
    /// Raw lines (no trailing newline), oldest first.
    lines: Vec<String>,
    /// Byte offset the scan started reading at (window start).
    start: u64,
    /// True if the scan stopped on the byte cap rather than reaching enough
    /// lines or the start of file.
    truncated: bool,
    /// True if byte 0 was reached.
    hit_bof: bool,
}

/// Read backwards from `end` in [`CHUNK`] steps until `want` lines are held
/// or `max_bytes` are scanned, whichever comes first.
fn scan_backwards(
    file: &mut std::fs::File,
    end: u64,
    want: usize,
    max_bytes: u64,
) -> std::io::Result<LogScan> {
    let mut pos = end;
    let mut buf: Vec<u8> = Vec::new();
    let mut scanned: u64 = 0;
    let mut truncated = false;

    loop {
        if pos == 0 {
            break;
        }
        if scanned >= max_bytes {
            truncated = true;
            break;
        }
        let step = u64::try_from(CHUNK)
            .unwrap_or(u64::MAX)
            .min(pos)
            .min(max_bytes - scanned);
        let chunk_start = pos - step;
        let mut chunk = vec![0u8; usize::try_from(step).unwrap_or(CHUNK)];
        file.seek(SeekFrom::Start(chunk_start))?;
        file.read_exact(&mut chunk)?;
        chunk.extend_from_slice(&buf);
        buf = chunk;
        pos = chunk_start;
        scanned += step;

        // Count complete lines currently buffered (newlines seen). Once we
        // have more than `want` newlines the earliest full line is settled.
        let newlines = buf
            .iter()
            .fold(0_usize, |n, &b| n + usize::from(b == b'\n'));
        if newlines > want {
            break;
        }
    }

    let hit_bof = pos == 0;
    let text = String::from_utf8_lossy(&buf);
    // Trim a single leading partial line unless we reached BOF (then the
    // first line is genuinely complete).
    let mut lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
    if !hit_bof && !lines.is_empty() {
        lines.remove(0);
    }

    // `start` is the offset of the first line we are keeping.
    let dropped_prefix = if hit_bof {
        0
    } else {
        // Bytes up to and including the first newline were dropped.
        let kept_from = buf
            .iter()
            .position(|&b| b == b'\n')
            .map_or(buf.len(), |i| i + 1);
        u64::try_from(kept_from).unwrap_or(u64::MAX)
    };
    let start = pos + dropped_prefix;

    Ok(LogScan {
        lines,
        start,
        truncated,
        hit_bof,
    })
}

fn parse_min_level(level: Option<&str>) -> anyhow::Result<Option<Level>> {
    level
        .map(|l| {
            Level::parse(l).ok_or_else(|| {
                anyhow::anyhow!("invalid level: {l} (want error|warn|info|debug|trace)")
            })
        })
        .transpose()
}

fn keep_line(line: &str, show_audit: bool, grep: Option<&str>, min_level: Option<Level>) -> bool {
    if !show_audit && contract::refusal::is_audit_record(line) {
        return false;
    }
    if let Some(g) = grep
        && !line.to_ascii_lowercase().contains(g)
    {
        return false;
    }
    !matches!((min_level, parse_level(line)), (Some(min), Some(lvl)) if lvl < min)
}

#[orca_tool(
    id = "be00a854-5c32-745d-af20-e2e448ae9e74",
    domain = "system",
    verb = "logs",
    role = "admin",
    description = "Read the orca daemon log tail on this system, filtered by level and substring and paginated by cursor.\n\nMissing log file → empty `lines` with the resolved path and `truncated=false` (a host may not have logged yet), never an error."
)]
fn system_logs(args: LogsArgs, ctx: &contract::ToolCtx) -> anyhow::Result<LogsOutput> {
    let base = resolve_log_path(&ctx.config.env.home.clone().unwrap_or_default());
    let show_audit = ctx.owner_cli() || ctx.relay_caller().is_some_and(|c| c.satisfies("admin"));

    let LogsArgs {
        tail,
        grep,
        level,
        max_bytes,
        cursor,
    } = args;
    let tail = tail.unwrap_or(DEFAULT_TAIL).clamp(MIN_TAIL, MAX_TAIL);
    let max_bytes = max_bytes
        .unwrap_or(DEFAULT_MAX_BYTES)
        .clamp(MIN_MAX_BYTES, MAX_MAX_BYTES);
    let grep = grep.as_ref().map(|g| g.to_ascii_lowercase());
    let min_level = parse_min_level(level.as_deref())?;
    let cursor = cursor.as_deref().map(LogCursor::parse).transpose()?;
    let generation = cursor.map_or(0, |c| c.generation);
    let path = generation_path(&base, generation);

    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LogsOutput {
                path,
                lines: Vec::new(),
                next_cursor: None,
                truncated: false,
            });
        }
        Err(e) => return Err(e.into()),
    };

    let file_len = file.metadata()?.len();
    let end = cursor.map_or(file_len, |c| c.offset.min(file_len));

    let scan = scan_backwards(&mut file, end, tail, max_bytes)?;

    let filtered: Vec<LogLine> = scan
        .lines
        .into_iter()
        .filter(|line| keep_line(line, show_audit, grep.as_deref(), min_level))
        .map(|line| LogLine {
            level: parse_level(&line).map(|l| l.as_str().to_owned()),
            message: line,
        })
        .collect();

    // Keep only the last `tail` lines after filtering.
    let over = filtered.len().saturating_sub(tail);
    let lines: Vec<LogLine> = filtered.into_iter().skip(over).collect();

    // `truncated` = hit the byte cap before satisfying `tail`.
    let truncated = scan.truncated && lines.len() < tail;

    let next_cursor = if scan.hit_bof {
        older_generation(&base, generation)
    } else {
        Some(LogCursor {
            generation,
            offset: scan.start,
        })
    }
    .map(LogCursor::render);

    Ok(LogsOutput {
        path,
        lines,
        next_cursor,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_log(lines: &[&str]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.log");
        let mut f = std::fs::File::create(&path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        (dir, path)
    }

    fn read_lines(path: &std::path::Path, end: u64, want: usize, max_bytes: u64) -> LogScan {
        let mut f = std::fs::File::open(path).unwrap();
        scan_backwards(&mut f, end, want, max_bytes).unwrap()
    }

    #[test]
    fn system_logs_reads_the_structured_log_not_the_stderr_capture() {
        // After the stream split the supervisor's file holds only panics and
        // early-boot output. Reading it would make `system.logs` return
        // almost nothing on a healthy daemon.
        let p = resolve_log_path(std::path::Path::new("/home/orca"));
        assert!(
            p.ends_with("daemon.jsonl"),
            "system.logs must read the structured log, got {p}"
        );
        assert!(
            !p.ends_with("daemon.log"),
            "that is the stderr capture: {p}"
        );
    }
    #[test]
    fn tail_returns_last_k_lines() {
        let all: Vec<String> = (0..100).map(|i| format!("line {i:03}")).collect();
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        let (_dir, path) = temp_log(&refs);
        let len = std::fs::metadata(&path).unwrap().len();

        let scan = read_lines(&path, len, 10, 1 << 20);
        let last10 = &scan.lines[scan.lines.len() - 10..];
        let got: Vec<&str> = last10.iter().map(String::as_str).collect();
        assert_eq!(
            got,
            vec![
                "line 090", "line 091", "line 092", "line 093", "line 094", "line 095", "line 096",
                "line 097", "line 098", "line 099",
            ]
        );
        assert!(scan.hit_bof);
        assert!(!scan.truncated);
    }

    #[test]
    fn max_bytes_truncates_and_cursor_pages_older() {
        // 200 lines of a fixed width; a tiny cap forces truncation.
        let all: Vec<String> = (0..200).map(|i| format!("row-{i:04}-padpadpad")).collect();
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        let (_dir, path) = temp_log(&refs);
        let len = std::fs::metadata(&path).unwrap().len();

        // Cap of 64 KiB is bigger than the file; use the min cap and a big
        // tail so the cap is the binding limit. Each line ~20 bytes; 64 KiB
        // covers all 200, so force with a manual small cap below MIN via the
        // scanner directly.
        let cap = 256u64;
        let first = read_lines(&path, len, 5_000, cap);
        assert!(first.truncated);
        assert!(!first.hit_bof);
        assert!(first.start > 0);
        // Newest line must be present in the first (EOF) window.
        assert_eq!(first.lines.last().unwrap(), "row-0199-padpadpad");

        // Page older using the returned start as the next window end.
        let oldest_in_first = first.lines.first().unwrap().clone();
        let idx = all.iter().position(|l| *l == oldest_in_first).unwrap();
        let second = read_lines(&path, first.start, 5_000, cap);
        assert!(second.start < first.start);
        // The older window must end just before the first window began.
        assert_eq!(second.lines.last().unwrap(), &all[idx - 1]);
    }

    fn logs_ctx(home: &std::path::Path) -> contract::ToolCtx {
        let mut config = contract::config::Config::sandboxed();
        config.env.home = Some(home.to_path_buf());
        contract::ToolCtx::new(std::sync::Arc::new(config))
    }

    fn write_log(path: &std::path::Path, lines: &[&str]) {
        let mut f = std::fs::File::create(path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    fn page(ctx: &contract::ToolCtx, cursor: Option<String>) -> LogsOutput {
        system_logs(
            LogsArgs {
                tail: Some(2),
                cursor,
                ..LogsArgs::default()
            },
            ctx,
        )
        .unwrap()
    }

    #[test]
    fn paging_continues_into_rotated_logs() {
        let home = tempfile::tempdir().unwrap();
        let base = resolve_log_path(home.path());
        let base = std::path::Path::new(&base);
        std::fs::create_dir_all(base.parent().unwrap()).unwrap();
        write_log(base, &["current 1", "current 2"]);
        write_log(&base.with_extension("jsonl.1"), &["rotated 1", "rotated 2"]);
        write_log(&base.with_extension("jsonl.2"), &["oldest 1"]);
        let ctx = logs_ctx(home.path());
        let messages = |out: &LogsOutput| -> Vec<String> {
            out.lines.iter().map(|l| l.message.clone()).collect()
        };

        let first = page(&ctx, None);
        assert_eq!(messages(&first), vec!["current 1", "current 2"]);
        let second = page(&ctx, first.next_cursor);
        assert!(second.path.ends_with("daemon.jsonl.1"), "{}", second.path);
        assert_eq!(messages(&second), vec!["rotated 1", "rotated 2"]);
        let third = page(&ctx, second.next_cursor);
        assert_eq!(messages(&third), vec!["oldest 1"]);
        assert_eq!(third.next_cursor, None);
    }

    #[test]
    fn a_bare_offset_cursor_still_reads_the_current_log() {
        assert_eq!(
            LogCursor::parse("42").unwrap(),
            LogCursor {
                generation: 0,
                offset: 42
            }
        );
        assert_eq!(LogCursor::parse("3:7").unwrap().render(), "3:7");
        assert!(LogCursor::parse("65:0").is_err());
        assert!(LogCursor::parse("x:1").is_err());
    }

    #[test]
    fn system_logs_is_admin_only() {
        assert_eq!(dispatch::required_role("system.logs"), Some("admin"));
    }

    #[test]
    fn missing_line_level_parses_none() {
        assert!(parse_level("just some text with no level").is_none());
        assert_eq!(
            parse_level("2026-01-01 ERROR boom").map(Level::as_str),
            Some("error")
        );
        assert_eq!(
            parse_level("2026-01-01 WARN hmm").map(Level::as_str),
            Some("warn")
        );
    }

    #[test]
    fn strip_ansi_reveals_level() {
        let colored = "\u{1b}[32m INFO\u{1b}[0m starting up";
        assert_eq!(parse_level(colored).map(Level::as_str), Some("info"));
    }

    #[test]
    fn level_ordering() {
        assert!(Level::Error > Level::Warn);
        assert!(Level::Warn > Level::Info);
        assert!(Level::Info > Level::Debug);
        assert!(Level::Debug > Level::Trace);
    }

    #[test]
    fn args_default_empty() {
        let a = LogsArgs::default();
        assert!(a.tail.is_none());
        assert!(a.grep.is_none());
        assert!(a.level.is_none());
        assert!(a.max_bytes.is_none());
        assert!(a.cursor.is_none());
    }

    #[test]
    fn args_deserialize_camel_case() {
        let a: LogsArgs =
            serde_json::from_str(r#"{"tail":50,"grep":"boom","level":"warn","maxBytes":131072}"#)
                .unwrap();
        assert_eq!(a.tail, Some(50));
        assert_eq!(a.grep.as_deref(), Some("boom"));
        assert_eq!(a.level.as_deref(), Some("warn"));
        assert_eq!(a.max_bytes, Some(131_072));
    }
}

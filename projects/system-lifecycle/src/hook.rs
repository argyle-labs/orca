use anyhow::Result;
use clap::Subcommand;
use serde::{Deserialize, Deserializer, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Subcommand, Debug, Clone, Copy)]
pub enum HookAction {
    #[command(about = "UserPromptSubmit: log user prompt to ~/.orca/logs/sessions/")]
    SessionStart,
    #[command(about = "Stop: log last assistant response to ~/.orca/logs/sessions/")]
    SessionStop,
    #[command(
        about = "PreToolUse:Bash: block destructive shell commands against homelab infrastructure"
    )]
    BashGuard,
    #[command(about = "PreToolUse:Bash: block commands targeting the OPNsense network router")]
    OpnsenseGuard,
    #[command(about = "PostToolUse:Write|Edit: scan written files for PII patterns")]
    PiiScan,
    #[command(about = "PreToolUse:Bash(git commit): scan staged changes for secrets")]
    SecretsScan,
    #[command(
        about = "PreToolUse:Glob: serve result from bloodhound cache if available (no-op until cache ported)"
    )]
    GlobCacheRead,
    #[command(
        about = "PostToolUse:Glob: write glob results to bloodhound cache (no-op until cache ported)"
    )]
    GlobCacheWrite,
}

pub fn cmd_hook(action: HookAction, env: &contract::config::OrcaEnv) -> Result<()> {
    let home = env.home.as_deref();
    match action {
        HookAction::BashGuard => bash_guard(),
        HookAction::OpnsenseGuard => opnsense_guard(env.router_guard_ip),
        HookAction::SessionStart => session_start(home),
        HookAction::SessionStop => session_stop(home),
        HookAction::PiiScan => pii_scan(),
        HookAction::SecretsScan => secrets_scan(),
        HookAction::GlobCacheRead | HookAction::GlobCacheWrite => Ok(()),
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct HookInput {
    #[serde(deserialize_with = "string_or_none")]
    session_id: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    cwd: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    prompt: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    transcript_path: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    hook_event_name: Option<String>,
    #[serde(deserialize_with = "tool_input_or_default")]
    tool_input: ToolInput,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ToolInput {
    #[serde(deserialize_with = "string_or_none")]
    command: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    file_path: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StringOrOther {
    Text(String),
    Other(serde::de::IgnoredAny),
}

fn string_or_none<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Option::<StringOrOther>::deserialize(d)? {
        Some(StringOrOther::Text(s)) => Some(s),
        Some(StringOrOther::Other(_)) | None => None,
    })
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ToolInputOrOther {
    Input(ToolInput),
    Other(serde::de::IgnoredAny),
}

fn tool_input_or_default<'de, D: Deserializer<'de>>(d: D) -> Result<ToolInput, D::Error> {
    Ok(match ToolInputOrOther::deserialize(d)? {
        ToolInputOrOther::Input(input) => input,
        ToolInputOrOther::Other(_) => ToolInput::default(),
    })
}

fn parse_hook_input(raw: &str) -> HookInput {
    serde_json::from_str(raw).unwrap_or_default()
}

fn read_stdin() -> HookInput {
    let mut buf = String::new();
    if std::io::stdin().read_to_string(&mut buf).is_err() {
        buf.clear();
    }
    parse_hook_input(&buf)
}

fn get_command(input: &HookInput) -> String {
    input.tool_input.command.clone().unwrap_or_default()
}

#[derive(Debug, Serialize, Deserialize)]
struct SessionRecord {
    id: String,
    session: String,
    timestamp: String,
    project: String,
    role: String,
    agent: Option<String>,
    content: String,
    important: bool,
    tags: Vec<String>,
    note: String,
}

impl SessionRecord {
    fn new(session: &str, project: String, role: &str, agent: Option<&str>, content: &str) -> Self {
        Self {
            id: utils::id::new(),
            session: session.to_owned(),
            timestamp: utils::time::now_rfc3339(),
            project,
            role: role.to_owned(),
            agent: agent.map(str::to_owned),
            content: content.to_owned(),
            important: false,
            tags: Vec::new(),
            note: String::new(),
        }
    }
}

#[derive(Debug, Serialize)]
struct StopDecision {
    #[serde(rename = "continue")]
    proceed: bool,
    #[serde(rename = "stopReason")]
    stop_reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TranscriptEntry {
    #[serde(rename = "type", deserialize_with = "string_or_none")]
    kind: Option<String>,
    message: Option<TranscriptMessage>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TranscriptMessage {
    #[serde(deserialize_with = "string_or_none")]
    role: Option<String>,
    content: Option<Vec<TranscriptBlock>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TranscriptBlock {
    #[serde(rename = "type", deserialize_with = "string_or_none")]
    kind: Option<String>,
    #[serde(deserialize_with = "string_or_none")]
    text: Option<String>,
}

fn prefix(s: &str, max_bytes: usize) -> &str {
    s.get(..s.floor_char_boundary(max_bytes)).unwrap_or(s)
}

fn log_dir(home: Option<&Path>) -> PathBuf {
    home.unwrap_or_else(|| Path::new(""))
        .join(".orca")
        .join("logs")
        .join("sessions")
}

fn session_file(home: Option<&Path>, session_short: &str, project: &str) -> PathBuf {
    let date = utils::time::now().date();
    log_dir(home).join(format!("{date}_{session_short}_{project}.jsonl"))
}

fn append_jsonl(path: &Path, record: &impl Serialize) -> Result<()> {
    use std::fs::OpenOptions;
    use std::io::Write;
    std::fs::create_dir_all(path.parent().unwrap_or(path))?;
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", serde_json::to_string(record)?)?;
    Ok(())
}

#[derive(Debug)]
pub struct HookBlocked(pub String);

impl std::fmt::Display for HookBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HookBlocked {}

fn block(message: String) -> anyhow::Error {
    HookBlocked(message).into()
}

#[must_use]
pub fn blocked_message(err: &anyhow::Error) -> Option<&str> {
    err.downcast_ref::<HookBlocked>().map(|b| b.0.as_str())
}

// ── BashGuard ─────────────────────────────────────────────────────────────────

const DESTRUCTIVE_PATTERNS: &[&str] = &[
    r"rm\s+-[a-zA-Z]*r[a-zA-Z]*f", // rm -rf, rm -fr, etc.
    r"rm\s+-[a-zA-Z]*f[a-zA-Z]*r",
    r"qm\s+destroy",
    r"pct\s+destroy",
    r"pvesm\s+remove",
    r"wipefs",
    r"mkfs\.",
    r"dd\s+if=",
    r"blkdiscard",
    r"shred\s+",
];

fn bash_guard() -> Result<()> {
    let input = read_stdin();
    let command = get_command(&input);
    if command.is_empty() {
        return Ok(());
    }

    for pattern in DESTRUCTIVE_PATTERNS {
        let re = regex::Regex::new(pattern)?;
        if re.is_match(&command) {
            return Err(block(format!(
                "BLOCKED: Destructive command detected (pattern: `{pattern}`)\n\
                 Command: {command}\n\n\
                 This command requires explicit user confirmation before running.\n\
                 State what you intend to do and why, then ask the user to approve."
            )));
        }
    }
    Ok(())
}

// ── OpnsenseGuard ─────────────────────────────────────────────────────────────

// Named-host patterns are safe to ship — "opnsense" is a public product name.
// The router's IP is deployment-private, so it is NOT hardcoded here: set
// `ORCA_ROUTER_GUARD_IP` (e.g. in your .envrc) to also guard commands that
// target the router by address. When unset, only the named patterns apply.
const OPNSENSE_PATTERNS: &[&str] = &[
    r"ssh.*opnsense",
    r"opnsense-update",
    r"curl.*opnsense",
    r"wget.*opnsense",
];

/// Build the active guard patterns: the static named-host ones plus, when an
/// `ip` is given, a pattern matching exactly that IP (not a longer one sharing
/// it as a prefix).
fn opnsense_patterns_with(ip: Option<&str>) -> Vec<String> {
    let mut pats: Vec<String> = OPNSENSE_PATTERNS.iter().map(ToString::to_string).collect();
    if let Some(ip) = ip.filter(|s| !s.is_empty()) {
        pats.push(format!(r"{}(?:[^0-9]|$)", regex::escape(ip)));
    }
    pats
}

fn opnsense_guard(router_ip: Option<std::net::IpAddr>) -> Result<()> {
    let input = read_stdin();
    let command = get_command(&input);
    if command.is_empty() {
        return Ok(());
    }

    for pattern in opnsense_patterns_with(router_ip.map(|ip| ip.to_string()).as_deref()) {
        let re = regex::Regex::new(&pattern)?;
        if re.is_match(&command) {
            return Err(block(format!(
                "OPNSENSE GUARD: Command targets the OPNsense network router.\n\
                 Command: {command}\n\n\
                 OPNsense protocol requires:\n\
                 1. State exactly what you intend to change and why\n\
                 2. Get explicit user confirmation before running\n\
                 3. Make one change at a time, verify before the next step\n\n\
                 Do not proceed until the user has confirmed this specific command."
            )));
        }
    }
    Ok(())
}

// ── Session logging ───────────────────────────────────────────────────────────

fn session_start(home: Option<&Path>) -> Result<()> {
    let input = read_stdin();
    let session_id = input.session_id.as_deref().unwrap_or("");
    let cwd = input.cwd.as_deref().unwrap_or("");
    let prompt = input.prompt.as_deref().unwrap_or("");

    if session_id.is_empty() {
        return Ok(());
    }

    let session_short = prefix(session_id, 8);
    let project = PathBuf::from(cwd)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_owned();
    let prompt_trimmed = prefix(prompt, 800);

    let record = SessionRecord::new(session_short, project.clone(), "user", None, prompt_trimmed);

    if record_is_first_of_session(&session_file(home, session_short, &project), &record)? {
        emit_capability_index(
            &mut std::io::stdout().lock(),
            input
                .hook_event_name
                .as_deref()
                .unwrap_or("UserPromptSubmit"),
            crate::capability_index::session_context(),
        )?;
    }
    Ok(())
}

fn record_is_first_of_session(path: &Path, record: &impl Serialize) -> Result<bool> {
    let first_event_of_session = !path.exists();
    append_jsonl(path, record)?;
    Ok(first_event_of_session)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HookSpecificOutput<'a> {
    hook_event_name: &'a str,
    additional_context: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HookContextOutput<'a> {
    hook_specific_output: HookSpecificOutput<'a>,
}

fn emit_capability_index(
    out: &mut impl std::io::Write,
    hook_event_name: &str,
    additional_context: String,
) -> Result<()> {
    let output = HookContextOutput {
        hook_specific_output: HookSpecificOutput {
            hook_event_name,
            additional_context,
        },
    };
    serde_json::to_writer(&mut *out, &output)?;
    out.write_all(b"\n")?;
    Ok(())
}

fn session_stop(home: Option<&Path>) -> Result<()> {
    let input = read_stdin();
    let session_id = input.session_id.as_deref().unwrap_or("");
    let transcript_path = input.transcript_path.as_deref().unwrap_or("");
    let cwd = input.cwd.as_deref().unwrap_or("");

    if session_id.is_empty() || transcript_path.is_empty() {
        return Ok(());
    }

    let session_short = prefix(session_id, 8);
    let project = PathBuf::from(cwd)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_owned();

    let content = extract_last_assistant_text(transcript_path);
    if content.is_empty() {
        return Ok(());
    }

    let record = SessionRecord::new(
        session_short,
        project.clone(),
        "assistant",
        Some("orca"),
        prefix(&content, 1200),
    );

    append_jsonl(&session_file(home, session_short, &project), &record)
}

fn extract_last_assistant_text(transcript_path: &str) -> String {
    let Ok(raw) = std::fs::read_to_string(transcript_path) else {
        return String::new();
    };
    let mut last_texts: Vec<String> = Vec::new();
    for line in raw.lines() {
        let Ok(entry) = serde_json::from_str::<TranscriptEntry>(line) else {
            continue;
        };
        if entry.kind.as_deref() != Some("assistant") {
            continue;
        }
        let Some(message) = entry.message else {
            continue;
        };
        if message.role.as_deref() != Some("assistant") {
            continue;
        }
        let texts: Vec<String> = message
            .content
            .unwrap_or_default()
            .into_iter()
            .filter(|b| b.kind.as_deref() == Some("text"))
            .filter_map(|b| b.text)
            .collect();
        if !texts.is_empty() {
            last_texts = texts;
        }
    }
    last_texts.join(" ").trim().to_owned()
}

// ── PII scanner ───────────────────────────────────────────────────────────────

const PII_PATTERNS: &[(&str, &str)] = &[
    (
        r"\+?1[-.\s]?\(?\d{3}\)?[-.\s]?\d{3}[-.\s]?\d{4}",
        "US phone number",
    ),
    (r"\b\d{3}-\d{2}-\d{4}\b", "SSN pattern"),
    (r"staging\.example\.com", "staging domain"),
    (r"re_[A-Za-z0-9]{20,}", "Resend API key"),
    (r"sk_live_[A-Za-z0-9]+", "Stripe secret key"),
    (r"pk_live_[A-Za-z0-9]+", "Stripe public key"),
    (r"Bearer [A-Za-z0-9\-_\.]{20,}", "Bearer token"),
    (r"0x[A-Fa-f0-9]{32,}", "hex secret (Turnstile/CF)"),
];

const PII_SCAN_EXCLUDES: &[&str] = &[];

fn pii_scan() -> Result<()> {
    let input = read_stdin();
    let file_path = input.tool_input.file_path.as_deref().unwrap_or("");

    if file_path.is_empty() || !Path::new(file_path).exists() {
        return Ok(());
    }

    // Excluded paths
    if PII_SCAN_EXCLUDES.iter().any(|ex| file_path.contains(ex)) {
        return Ok(());
    }

    let Ok(content) = std::fs::read_to_string(file_path) else {
        return Ok(());
    };

    let mut findings: Vec<String> = Vec::new();
    for (pattern, label) in PII_PATTERNS {
        let re = regex::Regex::new(pattern)?;
        let matches: Vec<&str> = re.find_iter(&content).take(3).map(|m| m.as_str()).collect();
        if !matches.is_empty() {
            findings.push(format!("  [{label}]: {}", matches.join(", ")));
        }
    }

    if !findings.is_empty() {
        let msg = format!(
            "\n{bar}\n\
             ⚠  PII SCANNER — POTENTIAL SENSITIVE DATA DETECTED\n\
                File: {file_path}\n\
             {bar}\n\
             {details}\n\
             Review before committing. Remove or move to GH Actions secret.\n\
             {bar}",
            bar = "━".repeat(62),
            details = findings.join("\n"),
        );
        return Err(block(msg));
    }
    Ok(())
}

#[cfg(test)]
fn matches_destructive(cmd: &str) -> bool {
    DESTRUCTIVE_PATTERNS
        .iter()
        .any(|p| regex::Regex::new(p).expect("valid pattern").is_match(cmd))
}

#[cfg(test)]
fn matches_opnsense(cmd: &str, ip: Option<&str>) -> bool {
    opnsense_patterns_with(ip)
        .iter()
        .any(|p| regex::Regex::new(p).expect("valid pattern").is_match(cmd))
}

const SECRET_PATTERNS: &[(&str, &str)] = &[
    (
        r"eyJ[A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]{20,}",
        "JWT token",
    ),
    (
        r#"[Aa]uthorization["': ]+[Bb]earer [A-Za-z0-9_.\-]{20,}"#,
        "Bearer token",
    ),
    (
        r#"[Aa][Pp][Ii][_-]?[Kk][Ee][Yy]["': =]+[A-Za-z0-9_.\-]{16,}"#,
        "API key",
    ),
    (
        r"-----BEGIN (RSA|EC|OPENSSH|PGP) PRIVATE KEY",
        "Private key",
    ),
    (
        r"[Aa][Ww][Ss]_[Aa][Cc][Cc][Ee][Ss][Ss][_-]?[Kk][Ee][Yy]",
        "AWS key",
    ),
];

fn secrets_scan() -> Result<()> {
    let input = read_stdin();
    let command = get_command(&input);
    if !command.contains("git") || !command.contains("commit") {
        return Ok(());
    }
    let stop_reason = match utils::command::new("gitleaks")
        .args(["protect", "--staged", "-v"])
        .output()
    {
        Ok(output) => gitleaks_stop_reason(&output),
        Err(_) => staged_diff_stop_reason()?,
    };
    if let Some(stop_reason) = stop_reason {
        let decision = StopDecision {
            proceed: false,
            stop_reason,
        };
        crate::console::say!("{}", serde_json::to_string(&decision)?);
    }
    Ok(())
}

fn gitleaks_stop_reason(output: &std::process::Output) -> Option<String> {
    if output.status.success() {
        return None;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let findings: String = stderr
        .lines()
        .filter(|l| {
            l.contains("RuleID") || l.contains("Secret") || l.contains("File") || l.contains("Line")
        })
        .take(10)
        .collect::<Vec<_>>()
        .join(" — ");
    Some(format!(
        "Secrets scan blocked this commit. {findings} Remove credentials before committing."
    ))
}

fn staged_diff_stop_reason() -> Result<Option<String>> {
    let Ok(diff_output) = utils::command::new("git")
        .args(["diff", "--cached"])
        .output()
    else {
        return Ok(None);
    };
    let diff = String::from_utf8_lossy(&diff_output.stdout);
    let mut detected: Vec<&str> = Vec::new();
    for (pattern, label) in SECRET_PATTERNS {
        let re = regex::Regex::new(&format!(r"^\+.*({pattern})"))?;
        if diff.lines().any(|line| re.is_match(line)) {
            detected.push(label);
        }
    }
    if detected.is_empty() {
        return Ok(None);
    }
    let detail = detected.join(", ");
    Ok(Some(format!(
        "Secrets scan blocked this commit. Detected: {detail}. \
         Remove credentials before committing. \
         Install gitleaks for comprehensive scanning: brew install gitleaks"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn capability_index_emits_hook_specific_output_json() {
        let mut out = Vec::new();
        emit_capability_index(&mut out, "SessionStart", "plex: list".to_owned()).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text,
            "{\"hookSpecificOutput\":{\"hookEventName\":\"SessionStart\",\"additionalContext\":\"plex: list\"}}\n"
        );
    }

    #[test]
    fn only_the_first_event_of_a_session_is_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions").join("s.jsonl");
        let record = SessionRecord::new("abcd1234", "proj".to_owned(), "user", None, "hi");
        assert!(record_is_first_of_session(&path, &record).unwrap());
        assert!(!record_is_first_of_session(&path, &record).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);
    }

    // ── BashGuard pattern matching ────────────────────────────────────────────

    #[test]
    fn destructive_blocks_rm_rf() {
        assert!(matches_destructive("rm -rf /tmp/foo"));
        assert!(matches_destructive("rm -fr /tmp/foo"));
        // Patterns match lowercase r/f only — uppercase variants are not in scope
        assert!(!matches_destructive("rm -Rf /etc"));
    }

    #[test]
    fn destructive_allows_safe_rm() {
        assert!(!matches_destructive("rm -f myfile.txt"));
        assert!(!matches_destructive("rm single_file"));
    }

    #[test]
    fn destructive_blocks_proxmox_commands() {
        assert!(matches_destructive("qm destroy 101"));
        assert!(matches_destructive("pct destroy 200"));
        assert!(matches_destructive("pvesm remove local:vm-101-disk-0"));
    }

    #[test]
    fn destructive_blocks_disk_wipe_commands() {
        assert!(matches_destructive("wipefs -a /dev/sda"));
        assert!(matches_destructive("mkfs.ext4 /dev/sda1"));
        assert!(matches_destructive("dd if=/dev/zero of=/dev/sda"));
        assert!(matches_destructive("blkdiscard /dev/nvme0n1"));
        assert!(matches_destructive("shred /dev/sda"));
    }

    #[test]
    fn destructive_allows_harmless_commands() {
        assert!(!matches_destructive("ls -la"));
        assert!(!matches_destructive("git status"));
        assert!(!matches_destructive("cargo build"));
        assert!(!matches_destructive("echo hello"));
    }

    // ── OpnsenseGuard pattern matching ────────────────────────────────────────

    // The configured router IP is supplied explicitly (as `ORCA_ROUTER_GUARD_IP`
    // would at runtime); a documentation-range IP stands in for the real one.
    const TEST_ROUTER_IP: Option<&str> = Some("192.0.2.1");

    #[test]
    fn opnsense_blocks_ip_access() {
        assert!(matches_opnsense("ssh admin@192.0.2.1", TEST_ROUTER_IP));
        assert!(matches_opnsense(
            "curl http://192.0.2.1/api",
            TEST_ROUTER_IP
        ));
        assert!(matches_opnsense("ping 192.0.2.1", TEST_ROUTER_IP));
    }

    #[test]
    fn opnsense_does_not_block_similar_ips() {
        // 192.0.2.10 has an extra digit — should NOT match 192.0.2.1 as a prefix
        assert!(!matches_opnsense("ping 192.0.2.10", TEST_ROUTER_IP));
        assert!(!matches_opnsense("ssh user@192.0.2.100", TEST_ROUTER_IP));
    }

    #[test]
    fn opnsense_ip_pattern_inert_when_unconfigured() {
        // With no configured IP, only named-host patterns apply.
        assert!(!matches_opnsense("ssh admin@192.0.2.1", None));
    }

    #[test]
    fn opnsense_blocks_named_target() {
        assert!(matches_opnsense("ssh root@opnsense", None));
        assert!(matches_opnsense("curl http://opnsense/api", None));
        assert!(matches_opnsense("wget http://opnsense/status", None));
        assert!(matches_opnsense("opnsense-update", None));
    }

    #[test]
    fn opnsense_allows_unrelated_commands() {
        assert!(!matches_opnsense("ping 8.8.8.8", TEST_ROUTER_IP));
        assert!(!matches_opnsense("ssh user@198.51.100.1", TEST_ROUTER_IP));
        assert!(!matches_opnsense(
            "curl https://api.example.com",
            TEST_ROUTER_IP
        ));
    }

    // ── extract_last_assistant_text ───────────────────────────────────────────

    #[test]
    fn extract_last_assistant_text_returns_empty_for_missing_file() {
        let result = extract_last_assistant_text("/tmp/__no_such_transcript_file__.jsonl");
        assert_eq!(result, "");
    }

    #[test]
    fn extract_last_assistant_text_parses_transcript() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        // One assistant turn with text content
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "The answer is 42."}
                ]
            }
        });
        writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        let result = extract_last_assistant_text(f.path().to_str().unwrap());
        assert_eq!(result, "The answer is 42.");
    }

    #[test]
    fn extract_last_assistant_text_uses_last_turn() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        // Two assistant turns — should return only the last one
        for text in ["First response.", "Second response."] {
            let entry = serde_json::json!({
                "type": "assistant",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": text}]
                }
            });
            writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        }
        let result = extract_last_assistant_text(f.path().to_str().unwrap());
        assert_eq!(result, "Second response.");
    }

    #[test]
    fn extract_last_assistant_text_skips_non_assistant_entries() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let user_entry = serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": [{"type": "text", "text": "User message"}]}
        });
        writeln!(f, "{}", serde_json::to_string(&user_entry).unwrap()).unwrap();
        let result = extract_last_assistant_text(f.path().to_str().unwrap());
        assert_eq!(result, "");
    }

    #[test]
    fn extract_last_assistant_text_skips_non_text_blocks() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "tool_use", "id": "t1", "name": "bash", "input": {}},
                    {"type": "text", "text": "Done!"}
                ]
            }
        });
        writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        let result = extract_last_assistant_text(f.path().to_str().unwrap());
        assert_eq!(result, "Done!");
    }

    #[test]
    fn extract_last_assistant_text_handles_invalid_jsonl_gracefully() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "{{bad json").unwrap();
        writeln!(f, "also not json").unwrap();
        let result = extract_last_assistant_text(f.path().to_str().unwrap());
        assert_eq!(result, "");
    }

    // ── pii patterns compile without panic ────────────────────────────────────

    #[test]
    fn pii_patterns_all_compile() {
        for (pattern, _label) in PII_PATTERNS {
            assert!(
                regex::Regex::new(pattern).is_ok(),
                "PII pattern should compile: {pattern}"
            );
        }
    }

    // ── get_command ───────────────────────────────────────────────────────────

    #[test]
    fn get_command_extracts_nested_command() {
        let input = serde_json::json!({
            "tool_input": {"command": "ls -la"}
        });
        assert_eq!(get_command(&parse_hook_input(&input.to_string())), "ls -la");
    }

    #[test]
    fn get_command_missing_returns_empty() {
        assert_eq!(get_command(&HookInput::default()), "");
        assert_eq!(
            get_command(&parse_hook_input(&serde_json::json!({}).to_string())),
            ""
        );
        assert_eq!(
            get_command(&parse_hook_input(
                &serde_json::json!({"tool_input": {}}).to_string()
            )),
            ""
        );
        // Wrong type (number, not string) also yields empty.
        assert_eq!(
            get_command(&parse_hook_input(
                &serde_json::json!({"tool_input": {"command": 42}}).to_string()
            )),
            ""
        );
    }

    #[test]
    fn non_object_tool_input_keeps_the_other_fields() {
        for tool_input in [
            serde_json::Value::Null,
            serde_json::json!("ls"),
            serde_json::json!([1, 2]),
        ] {
            let input = parse_hook_input(
                &serde_json::json!({
                    "session_id": "s1",
                    "prompt": "hello",
                    "tool_input": tool_input,
                })
                .to_string(),
            );
            assert_eq!(input.session_id.as_deref(), Some("s1"));
            assert_eq!(input.prompt.as_deref(), Some("hello"));
            assert_eq!(get_command(&input), "");
        }
    }

    // ── opnsense_patterns_with ────────────────────────────────────────────────

    #[test]
    fn opnsense_patterns_named_only_without_ip() {
        let pats = opnsense_patterns_with(None);
        assert_eq!(pats.len(), OPNSENSE_PATTERNS.len());
    }

    #[test]
    fn opnsense_patterns_empty_ip_is_ignored() {
        // An empty string is filtered out; no IP pattern is appended.
        let pats = opnsense_patterns_with(Some(""));
        assert_eq!(pats.len(), OPNSENSE_PATTERNS.len());
    }

    #[test]
    fn opnsense_patterns_appends_escaped_ip() {
        let pats = opnsense_patterns_with(Some("192.0.2.1"));
        assert_eq!(pats.len(), OPNSENSE_PATTERNS.len() + 1);
        // The dots must be regex-escaped so they match literally, not "any char".
        let ip_pat = pats.last().unwrap();
        assert!(ip_pat.contains(r"192\.0\.2\.1"));
    }

    #[test]
    fn opnsense_ip_matches_at_end_of_string() {
        // The IP followed by end-of-string (no trailing chars) still matches.
        assert!(matches_opnsense("connect 192.0.2.1", TEST_ROUTER_IP));
    }

    // ── session_file / log_dir rendering ──────────────────────────────────────

    #[test]
    fn session_file_is_under_log_dir_with_expected_shape() {
        let path = session_file(None, "abc12345", "myproject");
        // Lives directly under the sessions log dir.
        assert_eq!(path.parent().unwrap(), log_dir(None).as_path());
        let name = path.file_name().unwrap().to_str().unwrap();
        // date_session_project.jsonl
        assert!(name.ends_with("_abc12345_myproject.jsonl"));
    }

    #[test]
    fn log_dir_ends_with_sessions_path() {
        let dir = log_dir(None);
        assert!(dir.ends_with("sessions"));
        assert!(dir.to_str().unwrap().contains(".orca"));
    }

    // ── append_jsonl ──────────────────────────────────────────────────────────

    #[test]
    fn append_jsonl_creates_dirs_and_appends_lines() {
        let tmp = tempfile::tempdir().unwrap();
        // Nested path exercises the create_dir_all branch.
        let path = tmp.path().join("nested").join("log.jsonl");
        let r1 = serde_json::json!({"n": 1});
        let r2 = serde_json::json!({"n": 2});
        append_jsonl(&path, &r1).unwrap();
        append_jsonl(&path, &r2).unwrap();

        let contents = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], r#"{"n":1}"#);
        assert_eq!(lines[1], r#"{"n":2}"#);
    }

    // ── extract_last_assistant_text edge cases ────────────────────────────────

    #[test]
    fn extract_last_assistant_text_empty_content_array() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": []}
        });
        writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        assert_eq!(extract_last_assistant_text(f.path().to_str().unwrap()), "");
    }

    #[test]
    fn extract_last_assistant_text_skips_wrong_inner_role() {
        // type=assistant but message.role != assistant is skipped.
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {"role": "user", "content": [{"type": "text", "text": "nope"}]}
        });
        writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        assert_eq!(extract_last_assistant_text(f.path().to_str().unwrap()), "");
    }

    #[test]
    fn extract_last_assistant_text_joins_multiple_text_blocks() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": [
                {"type": "text", "text": "Hello"},
                {"type": "text", "text": "world"}
            ]}
        });
        writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        assert_eq!(
            extract_last_assistant_text(f.path().to_str().unwrap()),
            "Hello world"
        );
    }

    #[test]
    fn extract_last_assistant_text_earlier_turn_kept_when_last_has_no_text() {
        // A later assistant turn with only tool_use (no text) must NOT clobber
        // the earlier text turn, since last_texts only updates when non-empty.
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let with_text = serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "Keep me"}]}
        });
        let tool_only = serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": "t1", "name": "bash", "input": {}}
            ]}
        });
        writeln!(f, "{}", serde_json::to_string(&with_text).unwrap()).unwrap();
        writeln!(f, "{}", serde_json::to_string(&tool_only).unwrap()).unwrap();
        assert_eq!(
            extract_last_assistant_text(f.path().to_str().unwrap()),
            "Keep me"
        );
    }

    // ── PII pattern behaviour ─────────────────────────────────────────────────

    // Locate the label paired with a given regex source in PII_PATTERNS.
    fn pii_label(pattern_src: &str) -> &'static str {
        PII_PATTERNS
            .iter()
            .find(|(p, _)| *p == pattern_src)
            .map(|(_, l)| *l)
            .expect("pattern present")
    }

    #[test]
    fn pii_detects_us_phone_number() {
        let (pat, label) = PII_PATTERNS[0];
        assert_eq!(label, "US phone number");
        let re = regex::Regex::new(pat).unwrap();
        // Pattern requires a leading US country-code digit.
        assert!(re.is_match("call 1-415-555-0132"));
        assert!(re.is_match("+1 (415) 555-0132"));
    }

    #[test]
    fn pii_detects_ssn() {
        let re = regex::Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").unwrap();
        assert_eq!(pii_label(r"\b\d{3}-\d{2}-\d{4}\b"), "SSN pattern");
        assert!(re.is_match("ssn 123-45-6789 here"));
        assert!(!re.is_match("1234-45-6789"));
    }

    #[test]
    fn pii_detects_staging_domain_and_hex_secret() {
        let (staging_pattern, _) = PII_PATTERNS
            .iter()
            .find(|(_, label)| *label == "staging domain")
            .unwrap();
        let staging = regex::Regex::new(staging_pattern).unwrap();
        assert!(staging.is_match("https://staging.example.com/api"));
        let hex = regex::Regex::new(r"0x[A-Fa-f0-9]{32,}").unwrap();
        assert!(hex.is_match(&["0x", &"a1b2c3d4".repeat(4)].concat()));
        assert!(!hex.is_match("0xdeadbeef"));
    }

    #[test]
    fn pii_ignores_plain_text() {
        for (pattern, _label) in PII_PATTERNS {
            let re = regex::Regex::new(pattern).unwrap();
            assert!(
                !re.is_match("just some ordinary prose with no secrets"),
                "pattern {pattern} should not match plain text"
            );
        }
    }

    #[test]
    fn pii_excludes_list_is_empty() {
        // Guard: the exclude list is currently empty, so nothing is skipped.
        assert!(PII_SCAN_EXCLUDES.is_empty());
    }

    // ── extra destructive edge cases ──────────────────────────────────────────

    #[test]
    fn destructive_matches_combined_flags() {
        // Interleaved flags: rm -vrf and rm -rfv both trip the r-before-f rule.
        assert!(matches_destructive("rm -vrf /data"));
        assert!(matches_destructive("rm -rfv /data"));
    }

    #[test]
    fn destructive_dd_requires_if_argument() {
        assert!(matches_destructive("dd if=/dev/sda of=out.img"));
        // dd without an if= source is not flagged by the pattern.
        assert!(!matches_destructive("dd of=out.img bs=1M"));
    }

    #[test]
    fn pii_patterns_detect_known_secrets() {
        // Split across concat so no single literal matches the PII scanner patterns.
        let stripe_key = ["sk", "_live_", "abcdefghijklmnop"].concat();
        let bearer = ["Bearer ", "eyJhbGciOiJSUzI1NiIsInR5cCI6Ikp"].concat();
        let re_key = ["re_", "AbCdEfGhIjKlMnOpQrStUvWxYz"].concat();

        let stripe_re = regex::Regex::new(r"sk_live_[A-Za-z0-9]+").unwrap();
        assert!(stripe_re.is_match(&stripe_key));

        let bearer_re = regex::Regex::new(r"Bearer [A-Za-z0-9\-_\.]{20,}").unwrap();
        assert!(bearer_re.is_match(&bearer));

        let re_re = regex::Regex::new(r"re_[A-Za-z0-9]{20,}").unwrap();
        assert!(re_re.is_match(&re_key));
    }

    // ── pattern-set compile guards ────────────────────────────────────────────

    #[test]
    fn destructive_patterns_all_compile() {
        for pattern in DESTRUCTIVE_PATTERNS {
            regex::Regex::new(pattern).expect("destructive pattern should compile");
        }
    }

    #[test]
    fn opnsense_named_patterns_all_compile() {
        for pattern in OPNSENSE_PATTERNS {
            regex::Regex::new(pattern).expect("opnsense pattern should compile");
        }
    }

    #[test]
    fn destructive_pattern_count_is_stable() {
        // Guard against accidental additions/removals to the destructive set.
        assert_eq!(DESTRUCTIVE_PATTERNS.len(), 10);
    }

    // ── additional destructive edge cases ─────────────────────────────────────

    #[test]
    fn destructive_split_flags_do_not_match() {
        // Flags separated by a space break the contiguous `-...r...f` requirement.
        assert!(!matches_destructive("rm -r -f /data"));
        assert!(!matches_destructive("rm -f -r /data"));
    }

    #[test]
    fn destructive_only_r_or_only_f_does_not_match() {
        // A single flag alone (just -r or just -f) is not destructive by pattern.
        assert!(!matches_destructive("rm -r somedir"));
        assert!(!matches_destructive("rm -r"));
    }

    #[test]
    fn destructive_mkfs_variants_match() {
        // The `mkfs\.` pattern matches any filesystem-specific mkfs invocation.
        assert!(matches_destructive("mkfs.xfs /dev/sdb1"));
        assert!(matches_destructive("mkfs.btrfs /dev/sdc"));
        // Bare `mkfs` with no dot is not matched by the `mkfs\.` pattern.
        assert!(!matches_destructive("mkfs /dev/sda"));
    }

    #[test]
    fn destructive_shred_requires_trailing_space() {
        // Pattern is `shred\s+`, so "shred" must be followed by whitespace+arg.
        assert!(matches_destructive("shred -u file"));
        assert!(!matches_destructive("shredder"));
    }

    #[test]
    fn destructive_pvesm_and_qm_need_the_subcommand() {
        // Only the destroy/remove subcommands trip the guard.
        assert!(!matches_destructive("qm list"));
        assert!(!matches_destructive("pct list"));
        assert!(!matches_destructive("pvesm status"));
    }

    // ── additional opnsense edge cases ────────────────────────────────────────

    #[test]
    fn opnsense_ip_matches_before_non_digit_boundary() {
        // A port suffix (colon) is a non-digit boundary, so the IP still matches.
        assert!(matches_opnsense(
            "curl http://192.0.2.1:443/api",
            TEST_ROUTER_IP
        ));
        // A slash boundary too.
        assert!(matches_opnsense("http://192.0.2.1/status", TEST_ROUTER_IP));
    }

    #[test]
    fn opnsense_named_patterns_need_surrounding_context() {
        // ssh/curl/wget patterns require the "opnsense" token to appear.
        assert!(!matches_opnsense("ssh admin@otherhost", None));
        assert!(!matches_opnsense("curl http://example.com", None));
    }

    #[test]
    fn opnsense_ip_pattern_is_last_when_configured() {
        let pats = opnsense_patterns_with(Some("192.0.2.87"));
        let ip_pat = pats.last().unwrap();
        assert!(ip_pat.contains(r"192\.0\.2\.87"));
        // Every named pattern is still present ahead of the IP pattern.
        for named in OPNSENSE_PATTERNS {
            assert!(pats.iter().any(|p| p == named));
        }
    }

    #[test]
    fn opnsense_escapes_regex_metacharacters_in_ip() {
        // regex::escape ensures characters like dots are literal, not wildcards.
        let pats = opnsense_patterns_with(Some("192.0.2.1"));
        let ip_pat = pats.last().unwrap();
        let re = regex::Regex::new(ip_pat).unwrap();
        // A string that would match if dots were wildcards but shares no literal.
        assert!(!re.is_match("19200201x"));
    }

    // ── get_command additional shapes ─────────────────────────────────────────

    #[test]
    fn get_command_ignores_sibling_fields() {
        let input = serde_json::json!({
            "tool_name": "Bash",
            "tool_input": {"command": "git status", "description": "check"}
        });
        assert_eq!(
            get_command(&parse_hook_input(&input.to_string())),
            "git status"
        );
    }

    #[test]
    fn get_command_array_command_is_empty() {
        // A command supplied as an array (not a string) yields empty.
        let input = serde_json::json!({"tool_input": {"command": ["ls", "-la"]}});
        assert_eq!(get_command(&parse_hook_input(&input.to_string())), "");
    }

    // ── session_file / log_dir details ────────────────────────────────────────

    #[test]
    fn session_file_name_starts_with_date_and_has_jsonl_ext() {
        let path = session_file(None, "deadbeef", "orca");
        let name = path.file_name().unwrap().to_str().unwrap();
        // Format: YYYY-MM-DD_session_project.jsonl
        assert!(
            Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
        );
        let parts: Vec<&str> = name.trim_end_matches(".jsonl").split('_').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1], "deadbeef");
        assert_eq!(parts[2], "orca");
        // Date part looks like a dashed date.
        assert_eq!(parts[0].matches('-').count(), 2);
    }

    #[test]
    fn session_file_distinguishes_sessions_and_projects() {
        let a = session_file(None, "sess1111", "projA");
        let b = session_file(None, "sess2222", "projB");
        assert_ne!(a, b);
    }

    #[test]
    fn log_dir_layout_is_orca_logs_sessions() {
        let dir = log_dir(None);
        let s = dir.to_str().unwrap();
        assert!(s.contains(".orca"));
        assert!(s.contains("logs"));
        assert!(s.ends_with("sessions"));
    }

    // ── append_jsonl additional behaviour ─────────────────────────────────────

    #[test]
    fn append_jsonl_preserves_existing_content_on_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log.jsonl");
        append_jsonl(&path, &serde_json::json!({"first": true})).unwrap();
        // A separate call re-opens in append mode; the first line survives.
        append_jsonl(&path, &serde_json::json!({"second": true})).unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines[0], r#"{"first":true}"#);
        assert_eq!(lines[1], r#"{"second":true}"#);
    }

    #[test]
    fn append_jsonl_serializes_nested_records_compactly() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("out.jsonl");
        let record = serde_json::json!({
            "role": "user",
            "tags": ["a", "b"],
            "meta": {"n": 3}
        });
        append_jsonl(&path, &record).unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        // Single line, compact (no pretty whitespace), ends with newline.
        assert!(contents.ends_with('\n'));
        assert_eq!(contents.lines().count(), 1);
        assert!(contents.contains(r#""tags":["a","b"]"#));
        assert!(contents.contains(r#""meta":{"n":3}"#));
    }

    // ── extract_last_assistant_text additional edges ──────────────────────────

    #[test]
    fn extract_last_assistant_text_empty_file_returns_empty() {
        let f = tempfile::NamedTempFile::new().unwrap();
        assert_eq!(extract_last_assistant_text(f.path().to_str().unwrap()), "");
    }

    #[test]
    fn extract_last_assistant_text_missing_message_field() {
        // type=assistant but no message object at all is skipped safely.
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(
            f,
            "{}",
            serde_json::to_string(&serde_json::json!({"type": "assistant"})).unwrap()
        )
        .unwrap();
        assert_eq!(extract_last_assistant_text(f.path().to_str().unwrap()), "");
    }

    #[test]
    fn extract_last_assistant_text_trims_surrounding_whitespace() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "  padded  "}]}
        });
        writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        // The join+trim collapses leading/trailing whitespace around the text.
        assert_eq!(
            extract_last_assistant_text(f.path().to_str().unwrap()),
            "padded"
        );
    }

    #[test]
    fn extract_last_assistant_text_blank_lines_are_skipped() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "hi"}]}
        });
        writeln!(f).unwrap();
        writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        writeln!(f).unwrap();
        assert_eq!(
            extract_last_assistant_text(f.path().to_str().unwrap()),
            "hi"
        );
    }

    #[test]
    fn extract_last_assistant_text_text_block_missing_text_field() {
        // A text-typed block without a "text" string yields nothing for that block.
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": [{"type": "text"}]}
        });
        writeln!(f, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        assert_eq!(extract_last_assistant_text(f.path().to_str().unwrap()), "");
    }

    // ── additional PII pattern behaviour ──────────────────────────────────────

    #[test]
    fn pii_detects_stripe_public_key() {
        assert_eq!(pii_label(r"pk_live_[A-Za-z0-9]+"), "Stripe public key");
        let re = regex::Regex::new(r"pk_live_[A-Za-z0-9]+").unwrap();
        assert!(re.is_match(&["pk", "_live_", "abc123XYZ"].concat()));
        // The test-mode prefix must not match the live-key pattern.
        assert!(!re.is_match("pk_test_abc123"));
    }

    #[test]
    fn pii_detects_resend_key_requires_min_length() {
        let re = regex::Regex::new(r"re_[A-Za-z0-9]{20,}").unwrap();
        // Fewer than 20 trailing chars does not match.
        assert!(!re.is_match(&["re_", "shorttoken"].concat()));
        assert!(re.is_match(&["re_", &"a".repeat(20)].concat()));
    }

    #[test]
    fn pii_bearer_requires_min_token_length() {
        let re = regex::Regex::new(r"Bearer [A-Za-z0-9\-_\.]{20,}").unwrap();
        assert!(!re.is_match("Bearer short"));
        assert!(re.is_match(&["Bearer ", &"x".repeat(20)].concat()));
    }

    #[test]
    fn pii_hex_secret_boundary_exactly_32() {
        let re = regex::Regex::new(r"0x[A-Fa-f0-9]{32,}").unwrap();
        // Exactly 32 hex digits after 0x matches; 31 does not.
        assert!(re.is_match(&["0x", &"a".repeat(32)].concat()));
        assert!(!re.is_match(&["0x", &"a".repeat(31)].concat()));
    }

    #[test]
    fn pii_ssn_word_boundaries_enforced() {
        let re = regex::Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").unwrap();
        // Embedded in a longer digit run — word boundary fails.
        assert!(!re.is_match("123-45-67890"));
        assert!(re.is_match("123-45-6789"));
    }

    #[test]
    fn pii_pattern_label_pairs_are_unique_sources() {
        // No duplicate regex sources in the PII set.
        let mut seen = std::collections::HashSet::new();
        for (pattern, _label) in PII_PATTERNS {
            assert!(seen.insert(*pattern), "duplicate PII pattern: {pattern}");
        }
    }

    #[test]
    fn pii_find_iter_caps_matches_at_three() {
        // pii_scan takes at most 3 matches per pattern; confirm the cap logic.
        let re = regex::Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").unwrap();
        let content = "111-11-1111 222-22-2222 333-33-3333 444-44-4444";
        let matches: Vec<&str> = re.find_iter(content).take(3).map(|m| m.as_str()).collect();
        assert_eq!(matches.len(), 3);
        assert_eq!(matches[0], "111-11-1111");
    }

    // ── cmd_hook dispatch (no-op glob cache arms) ─────────────────────────────

    #[test]
    fn cmd_hook_glob_cache_read_is_noop_ok() {
        // The cache is not yet ported, so both glob arms are pure no-ops.
        assert!(cmd_hook(HookAction::GlobCacheRead, &test_env()).is_ok());
    }

    #[test]
    fn cmd_hook_glob_cache_write_is_noop_ok() {
        assert!(cmd_hook(HookAction::GlobCacheWrite, &test_env()).is_ok());
    }

    // ── read_stdin ────────────────────────────────────────────────────────────

    #[test]
    fn get_command_from_empty_object_input_is_empty() {
        assert_eq!(get_command(&HookInput::default()), "");
    }

    // ── PII scanner label coverage (remaining pairs) ──────────────────────────

    #[test]
    fn pii_label_covers_every_pattern() {
        // Every pattern source resolves to its declared label via the lookup.
        for (pattern, label) in PII_PATTERNS {
            assert_eq!(pii_label(pattern), *label);
        }
    }

    #[test]
    fn pii_detects_bearer_and_stripe_labels() {
        assert_eq!(pii_label(r"sk_live_[A-Za-z0-9]+"), "Stripe secret key");
        assert_eq!(pii_label(r"Bearer [A-Za-z0-9\-_\.]{20,}"), "Bearer token");
        assert_eq!(
            pii_label(r"0x[A-Fa-f0-9]{32,}"),
            "hex secret (Turnstile/CF)"
        );
    }

    // ── Full-body coverage via a re-exec'd child with redirected stdin ─────────
    const HOOK_CHILD_ENV: &str = "ORCA_HOOK_TEST_CHILD";

    macro_rules! run_hook {
        ($test:ident, $stdin:expr, $setup:expr, $body:expr $(,)?) => {{
            let _: fn() = $test;
            if is_hook_child(stringify!($test)) {
                let body: fn() = $body;
                body();
                return;
            }
            run_hook_child(stringify!($test), $stdin, $setup);
        }};
    }

    fn test_env() -> contract::config::OrcaEnv {
        contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool).unwrap()
    }

    fn is_hook_child(test: &str) -> bool {
        test_env().hook_test_child.as_deref() == Some(test)
    }

    fn is_blocked(result: &Result<()>) -> bool {
        result.as_ref().err().and_then(blocked_message).is_some()
    }

    fn run_hook_child(
        test: &str,
        stdin_json: &str,
        setup: impl FnOnce(&mut std::process::Command),
    ) {
        let mut tf = tempfile::NamedTempFile::new().unwrap();
        tf.write_all(stdin_json.as_bytes()).unwrap();
        tf.flush().unwrap();
        let orca_home = tempfile::tempdir().unwrap();
        let mut cmd = utils::command::new(std::env::current_exe().unwrap());
        cmd.args([
            &format!("hook::tests::{test}"),
            "--exact",
            "--test-threads=1",
        ])
        .env(HOOK_CHILD_ENV, test)
        .env("ORCA_HOME", orca_home.path())
        .env_remove("ORCA_DB_PATH")
        .stdin(std::fs::File::open(tf.path()).unwrap())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
        setup(&mut cmd);
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "hook child {test} exited {:?}; stdout:\n{stdout}\nstderr:\n{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn bash_guard_empty_stdin_is_ok() {
        run_hook!(bash_guard_empty_stdin_is_ok, "", |_| {}, || assert!(
            bash_guard().is_ok()
        ),);
    }

    #[test]
    fn opnsense_guard_empty_stdin_is_ok() {
        run_hook!(opnsense_guard_empty_stdin_is_ok, "", |_| {}, || assert!(
            opnsense_guard(test_env().router_guard_ip).is_ok()
        ),);
    }

    #[test]
    fn session_start_empty_stdin_is_ok() {
        // Empty session_id -> early return before any file is written.
        run_hook!(session_start_empty_stdin_is_ok, "", |_| {}, || assert!(
            session_start(test_env().home.as_deref()).is_ok()
        ),);
    }

    #[test]
    fn session_stop_empty_stdin_is_ok() {
        // Empty session_id/transcript_path -> early return.
        run_hook!(session_stop_empty_stdin_is_ok, "", |_| {}, || assert!(
            session_stop(test_env().home.as_deref()).is_ok()
        ),);
    }

    #[test]
    fn pii_scan_empty_stdin_is_ok() {
        // Empty file_path -> early return before any read.
        run_hook!(pii_scan_empty_stdin_is_ok, "", |_| {}, || assert!(
            pii_scan().is_ok()
        ),);
    }

    #[test]
    fn secrets_scan_empty_stdin_is_ok() {
        // Command lacks "git"/"commit" -> early return, no scanner invoked.
        run_hook!(secrets_scan_empty_stdin_is_ok, "", |_| {}, || assert!(
            secrets_scan().is_ok()
        ),);
    }

    #[test]
    fn cmd_hook_dispatches_bash_guard_empty_stdin() {
        run_hook!(
            cmd_hook_dispatches_bash_guard_empty_stdin,
            "",
            |_| {},
            || assert!(cmd_hook(HookAction::BashGuard, &test_env()).is_ok()),
        );
    }

    #[test]
    fn cmd_hook_dispatches_opnsense_guard_empty_stdin() {
        run_hook!(
            cmd_hook_dispatches_opnsense_guard_empty_stdin,
            "",
            |_| {},
            || assert!(cmd_hook(HookAction::OpnsenseGuard, &test_env()).is_ok()),
        );
    }

    #[test]
    fn cmd_hook_dispatches_session_start_empty_stdin() {
        run_hook!(
            cmd_hook_dispatches_session_start_empty_stdin,
            "",
            |_| {},
            || assert!(cmd_hook(HookAction::SessionStart, &test_env()).is_ok()),
        );
    }

    #[test]
    fn cmd_hook_dispatches_session_stop_empty_stdin() {
        run_hook!(
            cmd_hook_dispatches_session_stop_empty_stdin,
            "",
            |_| {},
            || assert!(cmd_hook(HookAction::SessionStop, &test_env()).is_ok()),
        );
    }

    #[test]
    fn cmd_hook_dispatches_pii_scan_empty_stdin() {
        run_hook!(
            cmd_hook_dispatches_pii_scan_empty_stdin,
            "",
            |_| {},
            || assert!(cmd_hook(HookAction::PiiScan, &test_env()).is_ok()),
        );
    }

    #[test]
    fn cmd_hook_dispatches_secrets_scan_empty_stdin() {
        run_hook!(
            cmd_hook_dispatches_secrets_scan_empty_stdin,
            "",
            |_| {},
            || assert!(cmd_hook(HookAction::SecretsScan, &test_env()).is_ok()),
        );
    }

    #[test]
    fn session_start_writes_prompt_record() {
        let home = tempfile::tempdir().unwrap();
        let hp = home.path().to_owned();
        let input = serde_json::json!({
            "session_id": "abcd1234ef",
            "cwd": "/home/user/myproj",
            "prompt": "hello world prompt"
        })
        .to_string();
        run_hook!(
            session_start_writes_prompt_record,
            &input,
            |c| {
                c.env("HOME", &hp);
            },
            || {
                session_start(test_env().home.as_deref()).ok();
            },
        );
        let dir = home.path().join(".orca/logs/sessions");
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
        let name = entries[0].file_name().into_string().unwrap();
        assert!(
            name.contains("_abcd1234_myproj.jsonl"),
            "unexpected file name: {name}"
        );
        let body = std::fs::read_to_string(entries[0].path()).unwrap();
        let rec: SessionRecord = serde_json::from_str(body.lines().next().unwrap()).unwrap();
        assert_eq!(rec.role, "user");
        assert_eq!(rec.content, "hello world prompt");
        assert_eq!(rec.project, "myproj");
        assert_eq!(rec.session, "abcd1234");
        assert!(!rec.important);
    }

    #[test]
    fn session_start_truncates_long_prompt_to_800() {
        let home = tempfile::tempdir().unwrap();
        let hp = home.path().to_owned();
        let long = "x".repeat(1000);
        let input = serde_json::json!({
            "session_id": "trunc123456",
            "cwd": "/p/proj",
            "prompt": long
        })
        .to_string();
        run_hook!(
            session_start_truncates_long_prompt_to_800,
            &input,
            |c| {
                c.env("HOME", &hp);
            },
            || {
                session_start(test_env().home.as_deref()).ok();
            },
        );
        let rec = first_session_record(home.path());
        assert_eq!(rec.content.len(), 800);
    }

    fn first_session_record(home: &Path) -> SessionRecord {
        let dir = home.join(".orca/logs/sessions");
        let entry = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap();
        let body = std::fs::read_to_string(entry.path()).unwrap();
        serde_json::from_str(body.lines().next().unwrap()).unwrap()
    }

    #[test]
    fn session_stop_writes_assistant_record() {
        let home = tempfile::tempdir().unwrap();
        let hp = home.path().to_owned();
        let mut transcript = tempfile::NamedTempFile::new().unwrap();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "final answer"}]}
        });
        writeln!(transcript, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        transcript.flush().unwrap();
        let input = serde_json::json!({
            "session_id": "sess9999xx",
            "transcript_path": transcript.path().to_str().unwrap(),
            "cwd": "/x/y/coolproj"
        })
        .to_string();
        run_hook!(
            session_stop_writes_assistant_record,
            &input,
            |c| {
                c.env("HOME", &hp);
            },
            || {
                session_stop(test_env().home.as_deref()).ok();
            },
        );
        let rec = first_session_record(home.path());
        assert_eq!(rec.role, "assistant");
        assert_eq!(rec.agent.as_deref(), Some("orca"));
        assert_eq!(rec.content, "final answer");
        assert_eq!(rec.project, "coolproj");
    }

    #[test]
    fn session_stop_no_assistant_text_writes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let hp = home.path().to_owned();
        let mut transcript = tempfile::NamedTempFile::new().unwrap();
        // Only a user turn -> extract yields empty -> early return, no file.
        let entry = serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": [{"type": "text", "text": "hi"}]}
        });
        writeln!(transcript, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
        transcript.flush().unwrap();
        let input = serde_json::json!({
            "session_id": "s1234567",
            "transcript_path": transcript.path().to_str().unwrap(),
            "cwd": "/a/b/proj"
        })
        .to_string();
        run_hook!(
            session_stop_no_assistant_text_writes_nothing,
            &input,
            |c| {
                c.env("HOME", &hp);
            },
            || {
                session_stop(test_env().home.as_deref()).ok();
            },
        );
        let dir = home.path().join(".orca/logs/sessions");
        assert!(!dir.exists() || std::fs::read_dir(&dir).unwrap().next().is_none());
    }

    #[test]
    fn pii_scan_clean_file_is_ok_no_block() {
        let mut tf = tempfile::NamedTempFile::new().unwrap();
        writeln!(tf, "just some ordinary prose with no secrets at all").unwrap();
        tf.flush().unwrap();
        let input = serde_json::json!({
            "tool_input": {"file_path": tf.path().to_str().unwrap()}
        })
        .to_string();
        run_hook!(
            pii_scan_clean_file_is_ok_no_block,
            &input,
            |_| {},
            || assert!(!is_blocked(&pii_scan())),
        );
    }

    #[test]
    fn pii_scan_blocks_on_detected_pii() {
        let mut tf = tempfile::NamedTempFile::new().unwrap();
        writeln!(tf, "employee ssn 123-45-6789 on file").unwrap();
        tf.flush().unwrap();
        let input = serde_json::json!({
            "tool_input": {"file_path": tf.path().to_str().unwrap()}
        })
        .to_string();
        run_hook!(pii_scan_blocks_on_detected_pii, &input, |_| {}, || assert!(
            is_blocked(&pii_scan())
        ),);
    }

    #[test]
    fn pii_scan_nonexistent_file_is_ok() {
        let input = serde_json::json!({
            "tool_input": {"file_path": "/no/such/file/xyz123.txt"}
        })
        .to_string();
        run_hook!(pii_scan_nonexistent_file_is_ok, &input, |_| {}, || assert!(
            !is_blocked(&pii_scan())
        ),);
    }

    #[test]
    fn bash_guard_blocks_destructive_command() {
        let input = serde_json::json!({
            "tool_input": {"command": "rm -rf /important/data"}
        })
        .to_string();
        run_hook!(
            bash_guard_blocks_destructive_command,
            &input,
            |_| {},
            || assert!(is_blocked(&bash_guard())),
        );
    }

    #[test]
    fn bash_guard_allows_safe_command() {
        let input = serde_json::json!({
            "tool_input": {"command": "ls -la /tmp"}
        })
        .to_string();
        run_hook!(bash_guard_allows_safe_command, &input, |_| {}, || assert!(
            !is_blocked(&bash_guard())
        ),);
    }

    #[test]
    fn opnsense_guard_blocks_named_host() {
        let input = serde_json::json!({
            "tool_input": {"command": "ssh root@opnsense uptime"}
        })
        .to_string();
        run_hook!(
            opnsense_guard_blocks_named_host,
            &input,
            |c| {
                c.env_remove("ORCA_ROUTER_GUARD_IP");
            },
            || assert!(is_blocked(&opnsense_guard(test_env().router_guard_ip))),
        );
    }

    #[test]
    fn opnsense_guard_allows_unrelated_command() {
        let input = serde_json::json!({
            "tool_input": {"command": "ls -la /tmp"}
        })
        .to_string();
        run_hook!(
            opnsense_guard_allows_unrelated_command,
            &input,
            |c| {
                c.env_remove("ORCA_ROUTER_GUARD_IP");
            },
            || assert!(!is_blocked(&opnsense_guard(test_env().router_guard_ip))),
        );
    }

    #[test]
    fn secrets_scan_git_commit_command_runs_and_returns_ok() {
        // A git-commit command enters the scanning path; running it in a fresh
        // non-repo dir keeps the outcome deterministic (no secrets to find) and
        // returns Ok whether gitleaks is present or the git-diff fallback runs.
        let dir = tempfile::tempdir().unwrap();
        let dp = dir.path().to_owned();
        let input = serde_json::json!({
            "tool_input": {"command": "git commit -m wip"}
        })
        .to_string();
        run_hook!(
            secrets_scan_git_commit_command_runs_and_returns_ok,
            &input,
            |c| {
                c.current_dir(&dp);
            },
            || assert!(!is_blocked(&secrets_scan())),
        );
    }
}

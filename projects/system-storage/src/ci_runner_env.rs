use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::runner_host::{RunnerActivity, RunnerStatusRequest};
use derive_tool::orca_tool;
use system::supervisor::Init;

use crate::autofs::{PrivilegedOp, PrivilegedResult};
use crate::ci_runner::{DEFAULT_CONFIG_DIR, config_dirs, envs, parse_registration};

pub const ENV_TOOL: &str = "ci.runner.env.set";
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 600;
const IDLE_POLL: Duration = Duration::from_secs(5);
const CONFIG_FILE: &str = "config.yaml";
const SYSTEMD_UNIT_DIRS: &[&str] = &[
    "/etc/systemd/system",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
];
const OPENRC_INIT_DIR: &str = "/etc/init.d";
const LAUNCH_AGENTS: &str = "Library/LaunchAgents";
pub const ALLOWED_KEY_PREFIXES: &[&str] = &["CI_TARGET_CACHE_", "SCCACHE_", "CARGO_TERM_"];
pub const ALLOWED_KEYS: &[&str] = &["CARGO_INCREMENTAL", "RUST_BACKTRACE", "RUST_LOG"];
pub const SECRET_KEY_MARKERS: &[&str] = &["TOKEN", "SECRET", "KEY", "PASSWORD", "CREDENTIAL"];
const UNSAFE_MODE_BITS: u32 = 0o6022;

#[derive::orca_struct(eq, description = "One `KEY=VALUE` to write into `runner.envs`.")]
pub struct EnvAssignment {
    pub key: String,
    pub value: String,
}

fn parse_assignment(s: &str) -> Result<EnvAssignment, String> {
    let (key, value) = s
        .split_once('=')
        .ok_or_else(|| format!("`{s}` is not KEY=VALUE"))?;
    Ok(EnvAssignment {
        key: key.trim().to_owned(),
        value: value.to_owned(),
    })
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct CiRunnerEnvSetArgs {
    #[arg(long = "set", value_parser = parse_assignment)]
    #[orca(skip_if = "Vec::is_empty")]
    #[orca(description = "`KEY=VALUE` to set in `runner.envs`; repeatable.")]
    pub set: Vec<EnvAssignment>,
    #[arg(long = "unset")]
    #[orca(skip_if = "Vec::is_empty")]
    #[orca(description = "Key to remove from `runner.envs`; repeatable.")]
    pub unset: Vec<String>,
    #[arg(long)]
    #[orca(
        description = "Forge endpoint the runner is registered with, as the forge plugin names it (`orca gitea list`). Its address must match the runner's registration. Without it the forge cannot be asked whether the runner is idle, so the restart is left pending."
    )]
    pub endpoint: Option<String>,
    #[arg(long)]
    #[orca(description = "Forge plugin to ask, when more than one reports runner status.")]
    pub forge: Option<String>,
    #[arg(long)]
    #[orca(
        description = "How long to wait for the forge to report the runner idle before leaving the restart pending. Default 600."
    )]
    pub idle_timeout_secs: Option<u64>,
}

impl CiRunnerEnvSetArgs {
    fn idle_timeout(&self) -> Duration {
        Duration::from_secs(self.idle_timeout_secs.unwrap_or(DEFAULT_IDLE_TIMEOUT_SECS))
    }

    fn masked(&self) -> Self {
        Self {
            set: self
                .set
                .iter()
                .map(|a| EnvAssignment {
                    key: a.key.clone(),
                    value: scrub::REDACTED.to_owned(),
                })
                .collect(),
            unset: self.unset.clone(),
            endpoint: self.endpoint.clone(),
            forge: self.forge.clone(),
            idle_timeout_secs: self.idle_timeout_secs,
        }
    }
}

#[derive::orca_struct(
    eq,
    description = "One key to write into `runner.envs`, or to remove when `value` is absent."
)]
pub struct EnvEdit {
    pub key: String,
    #[orca(optional)]
    pub value: Option<String>,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum EnvChangeKind {
    #[orca(description = "The key is new.")]
    Set,
    #[orca(description = "The key's value changes.")]
    Changed,
    #[orca(description = "The key is removed.")]
    Unset,
}

impl EnvChangeKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Changed => "changed",
            Self::Unset => "unset",
        }
    }
}

#[derive::orca_struct(
    eq,
    description = "One key that changes in `runner.envs`. Values are never reported."
)]
pub struct EnvChange {
    pub key: String,
    pub change: EnvChangeKind,
}

impl EnvChange {
    fn describe(&self) -> String {
        format!("{}: {}", self.key, self.change.label())
    }
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum RestartState {
    #[orca(description = "Nothing changed, so the runner keeps running.")]
    NotNeeded,
    #[orca(description = "The forge reported the runner idle and it was restarted.")]
    Restarted,
    #[orca(
        description = "The config is written but the runner was not restarted; it picks the change up on its next restart."
    )]
    PendingRestart,
    #[orca(description = "The forge reported the runner idle but the restart failed.")]
    Failed,
}

#[derive::orca_struct(eq)]
pub struct RunnerRestart {
    pub state: RestartState,
    #[orca(optional)]
    pub service: Option<String>,
    #[orca(skip_if = "Vec::is_empty")]
    #[orca(description = "Commands run, in order.")]
    pub steps: Vec<String>,
    #[orca(optional, description = "Why the restart is pending or failed.")]
    pub detail: Option<String>,
}

#[derive::orca_struct(eq)]
pub struct CiRunnerEnvReport {
    pub config: String,
    pub changes: Vec<EnvChange>,
    pub restart: RunnerRestart,
}

#[derive::orca_struct(verbatim, no_clone)]
#[orca(untagged)]
pub enum CiRunnerEnvSetOutput {
    Plan(Box<ExecutionPlan>),
    Report(CiRunnerEnvReport),
}

fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub fn check_key(key: &str) -> Result<()> {
    if !valid_key(key) {
        return Err(contract::OrcaError::invalid(format!(
            "`{key}` is not an environment variable name"
        ))
        .into());
    }
    let upper = key.to_ascii_uppercase();
    if SECRET_KEY_MARKERS.iter().any(|m| upper.contains(m)) {
        return Err(contract::OrcaError::forbidden(format!(
            "`{key}` looks like a secret; runner.envs never holds secrets"
        ))
        .into());
    }
    let allowed = ALLOWED_KEYS.contains(&upper.as_str())
        || ALLOWED_KEY_PREFIXES.iter().any(|p| upper.starts_with(p));
    if !allowed || upper != key {
        return Err(contract::OrcaError::forbidden(format!(
            "`{key}` is not on the runner env allowlist ({}, {})",
            ALLOWED_KEY_PREFIXES
                .iter()
                .map(|p| format!("{p}*"))
                .collect::<Vec<_>>()
                .join(", "),
            ALLOWED_KEYS.join(", ")
        ))
        .into());
    }
    Ok(())
}

pub fn edits_for<S: std::hash::BuildHasher>(
    before: &HashMap<String, String, S>,
    set: &[EnvAssignment],
    unset: &[String],
) -> Result<Vec<EnvEdit>> {
    let mut seen = BTreeSet::new();
    let keys = set
        .iter()
        .map(|a| a.key.as_str())
        .chain(unset.iter().map(String::as_str));
    for key in keys {
        check_key(key)?;
        if !seen.insert(key) {
            return Err(contract::OrcaError::invalid(format!("`{key}` is named twice")).into());
        }
    }
    let sets = set
        .iter()
        .filter(|a| before.get(&a.key) != Some(&a.value))
        .map(|a| EnvEdit {
            key: a.key.clone(),
            value: Some(a.value.clone()),
        });
    let unsets = unset
        .iter()
        .filter(|k| before.contains_key(*k))
        .map(|k| EnvEdit {
            key: k.clone(),
            value: None,
        });
    Ok(sets.chain(unsets).collect())
}

pub fn changes_of<S: std::hash::BuildHasher>(
    before: &HashMap<String, String, S>,
    edits: &[EnvEdit],
) -> Vec<EnvChange> {
    edits
        .iter()
        .map(|e| EnvChange {
            key: e.key.clone(),
            change: match (&e.value, before.contains_key(&e.key)) {
                (None, _) => EnvChangeKind::Unset,
                (Some(_), true) => EnvChangeKind::Changed,
                (Some(_), false) => EnvChangeKind::Set,
            },
        })
        .collect()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_content(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && !t.starts_with('#')
}

fn at(lines: &[String], i: usize) -> &str {
    lines.get(i).map_or("", String::as_str)
}

fn key_and_rest(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = line.trim_start().split_once(':')?;
    if !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    Some((key.trim().trim_matches(|c| c == '"' || c == '\''), rest))
}

fn key_of(line: &str) -> Option<&str> {
    key_and_rest(line).map(|(k, _)| k)
}

fn after_double_quoted(body: &str) -> Option<&str> {
    let mut escaped = false;
    let (close, _) = body.char_indices().find(|&(_, c)| {
        let closes = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        closes
    })?;
    body.get(close + 1..)
}

fn trailing_comment(rest: &str) -> Option<&str> {
    let r = rest.trim_start();
    if r.starts_with('#') {
        return Some(r);
    }
    let after = if let Some(body) = r.strip_prefix('"') {
        after_double_quoted(body)?
    } else if let Some(body) = r.strip_prefix('\'') {
        body.split_once('\'')?.1
    } else {
        return r.find(" #").and_then(|i| r.get(i + 1..));
    };
    let after = after.trim_start();
    after.starts_with('#').then_some(after)
}

fn quote(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}

struct EnvsBlock {
    entry_indent: usize,
    entries: std::ops::Range<usize>,
}

fn runner_block(lines: &[String]) -> Option<(usize, usize, usize)> {
    let start = lines
        .iter()
        .position(|l| indent(l) == 0 && key_of(l) == Some("runner"))?;
    let end = (start + 1..lines.len())
        .find(|&i| is_content(at(lines, i)) && indent(at(lines, i)) == 0)
        .unwrap_or(lines.len());
    let child = (start + 1..end)
        .map(|i| at(lines, i))
        .find(|l| is_content(l))
        .map_or(2, indent);
    Some((start, end, child))
}

fn last_content(lines: &[String], range: std::ops::Range<usize>) -> Option<usize> {
    range.rev().find(|&i| is_content(at(lines, i)))
}

fn flow_envs_rewrite(line: &str, child: usize) -> Result<Option<String>> {
    let rest = key_and_rest(line).map_or("", |(_, r)| r);
    let comment = trailing_comment(rest);
    let value = comment
        .and_then(|c| rest.strip_suffix(c))
        .unwrap_or(rest)
        .trim();
    match value {
        "" => Ok(None),
        "{}" => Ok(Some(format!(
            "{}envs:{}",
            " ".repeat(child),
            comment.map(|c| format!(" {c}")).unwrap_or_default()
        ))),
        _ => anyhow::bail!(
            "runner.envs is written inline; rewrite it as one `KEY: value` per line first"
        ),
    }
}

fn envs_block(lines: &mut Vec<String>, create: bool) -> Result<Option<EnvsBlock>> {
    if runner_block(lines).is_none() {
        if !create {
            return Ok(None);
        }
        if lines.last().is_some_and(|l| !l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("runner:".to_owned());
    }
    let Some((start, end, child)) = runner_block(lines) else {
        return Ok(None);
    };
    let found = (start + 1..end)
        .find(|&i| indent(at(lines, i)) == child && key_of(at(lines, i)) == Some("envs"));
    let envs_at = match found {
        Some(i) => {
            if let Some(line) = flow_envs_rewrite(at(lines, i), child)?
                && let Some(slot) = lines.get_mut(i)
            {
                *slot = line;
            }
            i
        }
        None if create => {
            let at_line = last_content(lines, start..end).map_or(start + 1, |i| i + 1);
            lines.insert(at_line, format!("{}envs:", " ".repeat(child)));
            at_line
        }
        None => return Ok(None),
    };
    let end = runner_block(lines).map_or(lines.len(), |(_, e, _)| e);
    let stop = (envs_at + 1..end)
        .find(|&i| is_content(at(lines, i)) && indent(at(lines, i)) <= child)
        .unwrap_or(end);
    let entry_indent = (envs_at + 1..stop)
        .map(|i| at(lines, i))
        .find(|l| is_content(l))
        .map_or(child + 2, indent);
    Ok(Some(EnvsBlock {
        entry_indent,
        entries: envs_at + 1..stop,
    }))
}

fn entry_span(lines: &[String], block: &EnvsBlock, key: &str) -> Option<(usize, usize)> {
    let start = block.entries.clone().find(|&i| {
        let line = at(lines, i);
        indent(line) == block.entry_indent && is_content(line) && key_of(line) == Some(key)
    })?;
    let next = (start + 1..block.entries.end)
        .find(|&i| is_content(at(lines, i)) && indent(at(lines, i)) <= block.entry_indent)
        .unwrap_or(block.entries.end);
    let end = last_content(lines, start..next).map_or(start + 1, |i| i + 1);
    Some((start, end))
}

fn entry_line(block: &EnvsBlock, key: &str, value: &str, comment: &str) -> String {
    format!(
        "{}{key}: {}{comment}",
        " ".repeat(block.entry_indent),
        quote(value)
    )
}

pub fn edit_envs(yaml: &str, edits: &[EnvEdit]) -> Result<String> {
    let mut lines: Vec<String> = yaml.lines().map(str::to_owned).collect();
    for edit in edits {
        let Some(block) = envs_block(&mut lines, edit.value.is_some())? else {
            continue;
        };
        let span = entry_span(&lines, &block, &edit.key);
        match (&edit.value, span) {
            (None, Some((start, end))) => {
                lines.drain(start..end);
            }
            (None, None) => {}
            (Some(value), Some((start, end))) => {
                let comment = key_and_rest(at(&lines, start))
                    .and_then(|(_, rest)| trailing_comment(rest))
                    .map(|c| format!(" {c}"))
                    .unwrap_or_default();
                let line = entry_line(&block, &edit.key, value, &comment);
                lines.splice(start..end, [line]);
            }
            (Some(value), None) => {
                let insert_at = last_content(&lines, block.entries.clone())
                    .map_or(block.entries.start, |i| i + 1);
                lines.insert(insert_at, entry_line(&block, &edit.key, value, ""));
            }
        }
    }
    let mut out = lines.join("\n");
    if yaml.ends_with('\n') || yaml.is_empty() {
        out.push('\n');
    }
    verify(yaml, &out, edits)?;
    Ok(out)
}

fn verify(before: &str, after: &str, edits: &[EnvEdit]) -> Result<()> {
    let mut want = envs(before)?;
    for e in edits {
        match &e.value {
            Some(v) => want.insert(e.key.clone(), v.clone()),
            None => want.remove(&e.key),
        };
    }
    let got = envs(after).context("the edited config no longer parses")?;
    anyhow::ensure!(
        got == want,
        "the edit would not produce the intended runner.envs; the config is left unchanged"
    );
    Ok(())
}

fn outside_envs(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if let Ok(Some(block)) = envs_block(&mut lines, false) {
        let header = block.entries.start.saturating_sub(1);
        let end = last_content(&lines, block.entries.clone()).map_or(header + 1, |i| i + 1);
        lines.drain(header..end);
    }
    lines
}

pub fn edit_only_envs(raw: &str, edits: &[EnvEdit]) -> Result<String> {
    for e in edits {
        check_key(&e.key)?;
    }
    let edited = edit_envs(raw, edits)?;
    anyhow::ensure!(
        outside_envs(raw) == outside_envs(&edited),
        "refused: the edit would change the config outside runner.envs"
    );
    Ok(edited)
}

fn safe_mode(path: &Path) -> Result<u32> {
    let meta =
        std::fs::symlink_metadata(path).with_context(|| format!("stat {}", path.display()))?;
    anyhow::ensure!(
        meta.is_file(),
        "refused: {} is not a regular file",
        path.display()
    );
    let mode = meta.mode() & 0o7777;
    anyhow::ensure!(
        mode & UNSAFE_MODE_BITS == 0,
        "refused: {} has mode {mode:o}, which is group- or world-writable or setuid/setgid",
        path.display()
    );
    Ok(mode)
}

fn locate_runner(orca_home: Option<&Path>) -> Result<PathBuf> {
    let found: Vec<PathBuf> = config_dirs(orca_home)
        .into_iter()
        .filter(|d| d.join(".runner").is_file())
        .collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => {
            Err(contract::OrcaError::not_found("no act_runner is registered on this system").into())
        }
        many => Err(contract::OrcaError::invalid(format!(
            "several runners are registered here ({}); edit one by hand",
            many.iter()
                .map(|d| d.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ))
        .into()),
    }
}

#[must_use]
pub fn find_service(dirs: &[PathBuf], suffix: &str, needle: &str) -> Option<String> {
    dirs.iter().find_map(|dir| {
        let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file())
            .collect();
        names.sort();
        names.into_iter().find_map(|p| {
            let name = p.file_name()?.to_str()?;
            if !name.ends_with(suffix) {
                return None;
            }
            let text = std::fs::read_to_string(&p).ok()?;
            text.contains(needle).then(|| name.to_owned())
        })
    })
}

fn detect_service(init: Init, config_dir: &Path, home: Option<&Path>) -> Option<String> {
    let needle = config_dir.display().to_string();
    let found = match init {
        Init::Launchd => find_service(&[home?.join(LAUNCH_AGENTS)], ".plist", &needle)
            .map(|n| n.trim_end_matches(".plist").to_owned()),
        Init::Openrc => find_service(&[PathBuf::from(OPENRC_INIT_DIR)], "", &needle),
        Init::Systemd => find_service(
            &SYSTEMD_UNIT_DIRS
                .iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>(),
            ".service",
            &needle,
        ),
        Init::Unraid | Init::Unknown => None,
    }?;
    check_service(&found).is_ok().then_some(found)
}

pub fn check_service(name: &str) -> Result<(), String> {
    if name.starts_with('-') || !crate::log_guard_root::is_runner_unit(name) {
        return Err(format!("refused: `{name}` is not a CI runner service"));
    }
    Ok(())
}

#[must_use]
pub fn restart_argv(init: Init, service: &str, uid: u32) -> Option<Vec<String>> {
    let argv = |parts: &[&str]| parts.iter().map(ToString::to_string).collect::<Vec<_>>();
    match init {
        Init::Openrc => Some(argv(&["rc-service", service, "restart"])),
        Init::Systemd => Some(argv(&["systemctl", "restart", service])),
        Init::Launchd => Some(argv(&[
            "launchctl",
            "kickstart",
            "-k",
            &format!("gui/{uid}/{service}"),
        ])),
        Init::Unraid | Init::Unknown => None,
    }
}

fn run_argv(argv: &[String]) -> Result<(), String> {
    let (program, rest) = argv.split_first().ok_or("empty command")?;
    let out = utils::command::new(program)
        .args(rest)
        .output()
        .map_err(|e| format!("`{}`: {e}", argv.join(" ")))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "`{}` exited {}: {}",
        argv.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

fn root_config_path() -> PathBuf {
    Path::new(DEFAULT_CONFIG_DIR).join(CONFIG_FILE)
}

fn rewrite_in_place(path: &Path, edits: &[EnvEdit]) -> Result<()> {
    let mode = safe_mode(path)?;
    let raw = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let edited = edit_only_envs(&raw, edits)?;
    utils::atomic::write_mode(path, edited.as_bytes(), mode)
}

#[must_use]
pub fn write_root_config(edits: &[EnvEdit]) -> PrivilegedResult {
    let path = root_config_path();
    match rewrite_in_place(&path, edits) {
        Ok(()) => PrivilegedResult {
            changed: vec![path.display().to_string()],
            ..PrivilegedResult::default()
        },
        Err(e) => PrivilegedResult {
            errors: vec![format!("{e:#}")],
            ..PrivilegedResult::default()
        },
    }
}

#[must_use]
pub fn restart_root_service() -> PrivilegedResult {
    let init = system::supervisor::detect_init();
    let result = detect_service(init, Path::new(DEFAULT_CONFIG_DIR), None)
        .ok_or_else(|| format!("no runner service definition references {DEFAULT_CONFIG_DIR}"))
        .and_then(|service| {
            restart_argv(init, &service, 0).ok_or_else(|| "no supported service manager".to_owned())
        })
        .and_then(|argv| run_argv(&argv).map(|()| argv.join(" ")));
    match result {
        Ok(step) => PrivilegedResult {
            changed: vec![step],
            restarted: true,
            ..PrivilegedResult::default()
        },
        Err(e) => PrivilegedResult {
            errors: vec![e],
            ..PrivilegedResult::default()
        },
    }
}

fn helper_outcome(r: PrivilegedResult) -> Result<Vec<String>, String> {
    if r.errors.is_empty() {
        Ok(r.changed)
    } else {
        Err(r.errors.join("; "))
    }
}

async fn write_config(path: &Path, edits: Vec<EnvEdit>) -> Result<()> {
    let meta = std::fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if is_root() || meta.uid() == rustix::process::geteuid().as_raw() {
        let path = path.to_path_buf();
        return tokio::task::spawn_blocking(move || rewrite_in_place(&path, &edits)).await?;
    }
    anyhow::ensure!(
        path == root_config_path(),
        "{} belongs to another user and is not the root runner config orca may write",
        path.display()
    );
    let op = PrivilegedOp::RunnerConfigWrite { edits };
    helper_outcome(crate::autofs::run_privileged(&op).await)
        .map(drop)
        .map_err(|e| anyhow::anyhow!(e))
}

async fn restart_service(init: Init, service: String) -> Result<Vec<String>, String> {
    if matches!(init, Init::Openrc | Init::Systemd) && !is_root() {
        return helper_outcome(crate::autofs::run_privileged(&PrivilegedOp::RunnerRestart).await);
    }
    check_service(&service)?;
    let argv = restart_argv(init, &service, rustix::process::getuid().as_raw())
        .ok_or_else(|| format!("cannot restart services under {init:?}"))?;
    tokio::task::spawn_blocking(move || run_argv(&argv).map(|()| vec![argv.join(" ")]))
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Debug, PartialEq, Eq)]
pub struct Settled {
    pub state: RestartState,
    pub steps: Vec<String>,
    pub detail: Option<String>,
}

const fn left_pending(detail: String) -> Settled {
    Settled {
        state: RestartState::PendingRestart,
        steps: Vec::new(),
        detail: Some(detail),
    }
}

pub async fn restart_when_idle<S, SF, R, RF>(
    mut status: S,
    restart: R,
    timeout: Duration,
    poll: Duration,
) -> Settled
where
    S: FnMut() -> SF,
    SF: Future<Output = Result<RunnerActivity>>,
    R: FnOnce() -> RF,
    RF: Future<Output = Result<Vec<String>, String>>,
{
    let started = Instant::now();
    loop {
        let last = match status().await {
            Ok(RunnerActivity::Idle) => {
                return match restart().await {
                    Ok(steps) => Settled {
                        state: RestartState::Restarted,
                        steps,
                        detail: None,
                    },
                    Err(e) => Settled {
                        state: RestartState::Failed,
                        steps: Vec::new(),
                        detail: Some(e),
                    },
                };
            }
            Ok(RunnerActivity::Active) => "running a job",
            Ok(RunnerActivity::Offline) => "offline",
            Err(e) => {
                return left_pending(format!(
                    "could not ask the forge whether the runner is idle: {e:#}"
                ));
            }
        };
        if started.elapsed() + poll > timeout {
            return left_pending(format!(
                "the forge still reports the runner {last} after {}s; it picks the change up on its next restart",
                timeout.as_secs()
            ));
        }
        tokio::time::sleep(poll).await;
    }
}

const fn pending(service: Option<String>, detail: String) -> RunnerRestart {
    RunnerRestart {
        state: RestartState::PendingRestart,
        service,
        steps: Vec::new(),
        detail: Some(detail),
    }
}

async fn settle(
    args: &CiRunnerEnvSetArgs,
    init: Init,
    service: Option<String>,
    runner: &crate::ci_runner::Registration,
) -> RunnerRestart {
    let Some(service) = service else {
        return pending(
            None,
            "no runner service definition references the runner's config directory".to_owned(),
        );
    };
    let Some(endpoint) = args.endpoint.clone() else {
        return pending(
            Some(service),
            "no forge endpoint given, so whether the runner is idle is unknown".to_owned(),
        );
    };
    if runner.address.trim().is_empty() {
        return pending(
            Some(service),
            "the runner's registration has no address to match the endpoint against".to_owned(),
        );
    }
    let host = match contract::runner_host::pick_runner_host(args.forge.as_deref()) {
        Ok(h) => h,
        Err(e) => return pending(Some(service), format!("{e:#}")),
    };
    let request = RunnerStatusRequest {
        endpoint,
        runner_id: runner.id,
        address: runner.address.clone(),
    };
    let status = || {
        let host = Arc::clone(&host);
        let request = request.clone();
        async move { host.runner_status(request).await.map(|s| s.activity) }
    };
    let restart_target = service.clone();
    let settled = restart_when_idle(
        status,
        || restart_service(init, restart_target),
        args.idle_timeout(),
        IDLE_POLL,
    )
    .await;
    RunnerRestart {
        state: settled.state,
        service: Some(service),
        steps: settled.steps,
        detail: settled.detail,
    }
}

fn plan(
    args: &CiRunnerEnvSetArgs,
    config: &Path,
    changes: &[EnvChange],
    service: Option<&str>,
    runner_id: i64,
) -> Result<ExecutionPlan> {
    let host = system::host_identity::display_hostname();
    let inputs: contract::JsonAny = serde_json::to_value(args.masked())?.into();
    let plan = ExecutionPlan::generic(ENV_TOOL, inputs);
    if changes.is_empty() {
        return Ok(plan
            .detailed(format!("runner.envs on {host} already matches"), Vec::new())
            .refuse(host, "nothing to change"));
    }
    let target = config.display().to_string();
    let mut steps: Vec<PlannedChange> = changes
        .iter()
        .map(|c| PlannedChange::new(target.clone(), c.change.label()).with_detail(c.describe()))
        .collect();
    steps.push(
        PlannedChange::new(service.unwrap_or("runner service (not found)"), "restart").with_detail(
            format!(
                "once the forge reports runner {runner_id} idle, waiting up to {}s; otherwise left pending",
                args.idle_timeout().as_secs()
            ),
        ),
    );
    Ok(plan.detailed(
        format!("Changes {} runner env key(s) on {host}", changes.len()),
        steps,
    ))
}

#[orca_tool(
    id = "01a2b997-1dcf-749d-b386-20d6cec0cb44",
    domain = "ci.runner.env",
    verb = "set",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "Set or remove allowlisted keys (`CI_TARGET_CACHE_*`, `SCCACHE_*`, `CARGO_TERM_*`, `CARGO_INCREMENTAL`, `RUST_BACKTRACE`, `RUST_LOG`; never a key naming a token, secret, key, password or credential) in this system's act_runner `runner.envs`, then restart the runner so jobs see them. The config is edited as text, so comments and ordering survive, and written atomically with its existing mode; a root-owned config is edited by orca's privileged helper, which takes only the key changes and refuses any edit outside `runner.envs` or a group/world-writable or setuid file. Values are never reported. The restart happens only once the forge plugin, asked through the endpoint whose address matches the runner's registration, reports the runner idle, waiting up to `idleTimeoutSecs`; a busy, offline or unknown runner is left with the restart pending. The service is the OpenRC service, systemd unit or launchd agent whose definition references the runner's config directory. `dryRun` returns the plan and changes nothing."
)]
async fn ci_runner_env_set(
    args: CiRunnerEnvSetArgs,
    ctx: &contract::ToolCtx,
) -> Result<CiRunnerEnvSetOutput> {
    if args.set.is_empty() && args.unset.is_empty() {
        return Err(
            contract::OrcaError::invalid("nothing to change; pass `set` or `unset`").into(),
        );
    }
    let dir = locate_runner(files::ops::orca_home().as_deref())?;
    let config = dir.join(CONFIG_FILE);
    let raw =
        std::fs::read_to_string(&config).with_context(|| format!("read {}", config.display()))?;
    let before = envs(&raw)?;
    let edits = edits_for(&before, &args.set, &args.unset)?;
    edit_only_envs(&raw, &edits)?;
    let changes = changes_of(&before, &edits);
    let runner = parse_registration(
        &std::fs::read_to_string(dir.join(".runner"))
            .with_context(|| format!("read {}", dir.join(".runner").display()))?,
    )?;
    let init = system::supervisor::detect_init();
    let service = detect_service(init, &dir, ctx.config.env.home.as_deref());
    if ctx.dry_run() {
        return Ok(CiRunnerEnvSetOutput::Plan(Box::new(plan(
            &args,
            &config,
            &changes,
            service.as_deref(),
            runner.id,
        )?)));
    }
    let restart = if edits.is_empty() {
        RunnerRestart {
            state: RestartState::NotNeeded,
            service,
            steps: Vec::new(),
            detail: None,
        }
    } else {
        write_config(&config, edits).await?;
        settle(&args, init, service, &runner).await
    };
    Ok(CiRunnerEnvSetOutput::Report(CiRunnerEnvReport {
        config: config.display().to_string(),
        changes,
        restart,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MINT: &str = "log:\n  level: info\nrunner:\n  file: .runner\n  capacity: 2\n  # Empty overrides the rustc-wrapper.\n  envs:\n    RUSTC_WRAPPER: \"\"\n    SCCACHE_WRAP_TIMEOUT: \"600\" # seconds\n  timeout: 3h\n  labels:\n    - \"macos:host\"\ncache:\n  enabled: true\n";

    fn set(key: &str, value: &str) -> EnvEdit {
        EnvEdit {
            key: key.to_owned(),
            value: Some(value.to_owned()),
        }
    }

    fn unset(key: &str) -> EnvEdit {
        EnvEdit {
            key: key.to_owned(),
            value: None,
        }
    }

    fn assign(key: &str, value: &str) -> EnvAssignment {
        EnvAssignment {
            key: key.to_owned(),
            value: value.to_owned(),
        }
    }

    #[test]
    fn adding_a_key_keeps_every_comment_and_line_order() {
        let out = edit_only_envs(MINT, &[set("CI_TARGET_CACHE_BUDGET_GB", "160")]).unwrap();
        assert_eq!(
            out,
            MINT.replace(
                "\"600\" # seconds\n",
                "\"600\" # seconds\n    CI_TARGET_CACHE_BUDGET_GB: \"160\"\n"
            )
        );
        assert!(out.contains("  # Empty overrides the rustc-wrapper.\n"));
    }

    #[test]
    fn changing_a_key_rewrites_only_its_line_and_keeps_its_comment() {
        let out = edit_only_envs(MINT, &[set("SCCACHE_WRAP_TIMEOUT", "900")]).unwrap();
        assert_eq!(out, MINT.replace("\"600\" # seconds", "\"900\" # seconds"));
    }

    #[test]
    fn removing_a_key_drops_only_that_entry() {
        let out = edit_only_envs(MINT, &[unset("SCCACHE_WRAP_TIMEOUT")]).unwrap();
        assert_eq!(
            out,
            MINT.replace("    SCCACHE_WRAP_TIMEOUT: \"600\" # seconds\n", "")
        );
    }

    #[test]
    fn an_unchanged_value_or_absent_key_is_no_edit() {
        let before = envs(MINT).unwrap();
        let edits = edits_for(
            &before,
            &[assign("SCCACHE_WRAP_TIMEOUT", "600")],
            &["SCCACHE_DIR".to_owned()],
        )
        .unwrap();
        assert!(edits.is_empty(), "{edits:?}");
        assert_eq!(edit_envs(MINT, &edits).unwrap(), MINT);
    }

    #[test]
    fn a_missing_envs_map_is_created_inside_runner() {
        let yaml = "runner:\n  capacity: 1\n# trailing note\ncache:\n  enabled: false\n";
        let out = edit_only_envs(yaml, &[set("RUST_LOG", "1")]).unwrap();
        assert_eq!(
            out,
            "runner:\n  capacity: 1\n  envs:\n    RUST_LOG: \"1\"\n# trailing note\ncache:\n  enabled: false\n"
        );
        let inline = edit_only_envs("runner:\n  envs: {}\n", &[set("RUST_LOG", "x\"y")]).unwrap();
        assert_eq!(
            envs(&inline).unwrap().get("RUST_LOG").map(String::as_str),
            Some("x\"y")
        );
    }

    #[test]
    fn a_config_without_runner_is_refused_rather_than_extended() {
        let yaml = "log:\n  level: info\n";
        let out = edit_envs(yaml, &[set("RUST_LOG", "1")]).unwrap();
        assert_eq!(
            out,
            "log:\n  level: info\n\nrunner:\n  envs:\n    RUST_LOG: \"1\"\n"
        );
        assert!(edit_only_envs(yaml, &[set("RUST_LOG", "1")]).is_err());
    }

    #[test]
    fn only_allowlisted_non_secret_keys_pass() {
        for ok in [
            "CI_TARGET_CACHE_BUDGET_GB",
            "SCCACHE_DIR",
            "CARGO_TERM_COLOR",
            "CARGO_INCREMENTAL",
            "RUST_BACKTRACE",
            "RUST_LOG",
        ] {
            assert!(check_key(ok).is_ok(), "{ok}");
        }
        for refused in [
            "RUSTC_WRAPPER",
            "PATH",
            "LD_PRELOAD",
            "SCCACHE_S3_KEY",
            "SCCACHE_REDIS_PASSWORD",
            "SCCACHE_GHA_TOKEN",
            "CI_TARGET_CACHE_SECRET",
            "CI_TARGET_CACHE_CREDENTIALS",
            "rust_log",
            "1BAD",
        ] {
            assert!(check_key(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn bad_or_repeated_keys_are_refused() {
        let before = HashMap::new();
        assert!(edits_for(&before, &[assign("PATH", "x")], &[]).is_err());
        assert!(
            edits_for(
                &before,
                &[assign("RUST_LOG", "x")],
                &["RUST_LOG".to_owned()]
            )
            .is_err()
        );
        assert!(parse_assignment("NOVALUE").is_err());
        assert_eq!(
            parse_assignment("RUST_LOG=b=c").unwrap(),
            assign("RUST_LOG", "b=c")
        );
    }

    #[test]
    fn the_helper_refuses_keys_outside_the_allowlist() {
        assert!(edit_only_envs(MINT, &[unset("RUSTC_WRAPPER")]).is_err());
        assert!(edit_only_envs(MINT, &[set("LD_PRELOAD", "/tmp/x.so")]).is_err());
    }

    #[test]
    fn inline_envs_with_entries_are_refused_rather_than_mangled() {
        assert!(edit_envs("runner:\n  envs: {A: \"1\"}\n", &[set("RUST_LOG", "2")]).is_err());
    }

    #[test]
    fn reports_and_plans_never_carry_values() {
        let before = envs(MINT).unwrap();
        let edits = edits_for(
            &before,
            &[
                assign("SCCACHE_WRAP_TIMEOUT", "hidden-1"),
                assign("RUST_LOG", "hidden-2"),
            ],
            &[],
        )
        .unwrap();
        let changes = changes_of(&before, &edits);
        assert_eq!(
            changes.iter().map(|c| c.change).collect::<Vec<_>>(),
            vec![EnvChangeKind::Changed, EnvChangeKind::Set]
        );
        let args = CiRunnerEnvSetArgs {
            set: vec![assign("RUST_LOG", "hidden-2")],
            ..CiRunnerEnvSetArgs::default()
        };
        let plan = plan(
            &args,
            Path::new("/x/config.yaml"),
            &changes,
            Some("act_runner"),
            7,
        )
        .unwrap();
        let shown = serde_json::to_string(&(&plan, &changes)).unwrap();
        assert!(!shown.contains("hidden-"), "{shown}");
        assert!(plan.replay.is_none());
    }

    #[test]
    fn the_helper_keeps_the_mode_and_refuses_unsafe_files() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.yaml");
        std::fs::write(&path, MINT).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        rewrite_in_place(&path, &[set("RUST_LOG", "debug")]).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o7777, 0o640);
        for unsafe_mode in [0o664, 0o646, 0o4644, 0o2644] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(unsafe_mode)).unwrap();
            assert!(
                rewrite_in_place(&path, &[set("RUST_LOG", "info")]).is_err(),
                "{unsafe_mode:o}"
            );
        }
    }

    #[test]
    fn only_runner_services_without_a_leading_dash_are_restarted() {
        assert!(check_service("act_runner").is_ok());
        assert!(check_service("me.example.gitea-runner").is_ok());
        assert!(check_service("-runner").is_err());
        assert!(check_service("--runner").is_err());
        assert!(check_service("sshd").is_err());
    }

    #[tokio::test]
    async fn a_busy_runner_is_never_restarted() {
        let restarts = AtomicUsize::new(0);
        let settled = restart_when_idle(
            || async { Ok(RunnerActivity::Active) },
            || async {
                restarts.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            Duration::from_millis(20),
            Duration::from_millis(5),
        )
        .await;
        assert_eq!(settled.state, RestartState::PendingRestart);
        assert!(settled.detail.unwrap().contains("running a job"));
        assert_eq!(restarts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn the_runner_restarts_once_it_goes_idle() {
        let polls = AtomicUsize::new(0);
        let restarts = AtomicUsize::new(0);
        let settled = restart_when_idle(
            || {
                let seen = if polls.fetch_add(1, Ordering::SeqCst) < 2 {
                    RunnerActivity::Active
                } else {
                    RunnerActivity::Idle
                };
                async move { Ok(seen) }
            },
            || async {
                restarts.fetch_add(1, Ordering::SeqCst);
                Ok(vec!["rc-service act_runner restart".to_owned()])
            },
            Duration::from_secs(5),
            Duration::from_millis(1),
        )
        .await;
        assert_eq!(settled.state, RestartState::Restarted);
        assert_eq!(restarts.load(Ordering::SeqCst), 1);
        assert_eq!(polls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_forge_that_cannot_answer_leaves_the_restart_pending_at_once() {
        let polls = AtomicUsize::new(0);
        let settled = restart_when_idle(
            || {
                polls.fetch_add(1, Ordering::SeqCst);
                async {
                    Err(anyhow::anyhow!(
                        "endpoint does not match the runner address"
                    ))
                }
            },
            || async { Ok(Vec::new()) },
            Duration::from_secs(5),
            Duration::from_millis(1),
        )
        .await;
        assert_eq!(settled.state, RestartState::PendingRestart);
        assert_eq!(polls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn each_service_manager_restarts_the_running_runner() {
        assert_eq!(
            restart_argv(Init::Openrc, "act_runner", 0).unwrap(),
            vec!["rc-service", "act_runner", "restart"]
        );
        assert_eq!(
            restart_argv(Init::Systemd, "act_runner.service", 0).unwrap(),
            vec!["systemctl", "restart", "act_runner.service"]
        );
        assert_eq!(
            restart_argv(Init::Launchd, "me.example.gitea-runner", 501).unwrap(),
            vec![
                "launchctl",
                "kickstart",
                "-k",
                "gui/501/me.example.gitea-runner"
            ]
        );
        assert!(restart_argv(Init::Unknown, "x", 0).is_none());
    }

    #[test]
    fn the_service_is_the_definition_that_names_the_config_dir() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("other.plist"),
            "<string>/elsewhere</string>",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("me.example.gitea-runner.plist.bak"),
            "<string>/srv/runner/config.yaml</string>",
        )
        .unwrap();
        assert_eq!(
            find_service(&[tmp.path().to_path_buf()], ".plist", "/srv/runner"),
            None
        );
        std::fs::write(
            tmp.path().join("me.example.gitea-runner.plist"),
            "<string>/srv/runner/config.yaml</string>",
        )
        .unwrap();
        assert_eq!(
            find_service(&[tmp.path().to_path_buf()], ".plist", "/srv/runner").as_deref(),
            Some("me.example.gitea-runner.plist")
        );
    }
}

use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use crate::log_guard::{
    AppLogPath, ContainerLog, DeletedOpen, JournalSurvey, LogAction, LogRepairItem,
    LogRepairOutcome, LogSurvey, LogSurveyRequest, SizedPath, StaleCache,
};

const JOURNALD_CONF: &str = "/etc/systemd/journald.conf";
const JOURNALD_CONF_DIR: &str = "/etc/systemd/journald.conf.d";
pub(crate) const JOURNALD_ORCA_CONF: &str = "/etc/systemd/journald.conf.d/orca.conf";
const JOURNAL_DIRS: &[&str] = &["/var/log/journal", "/run/log/journal"];
pub(crate) const VAR_LOG: &str = "/var/log";
const LOGROTATE_CONF: &str = "/etc/logrotate.conf";
const LOGROTATE_DIR: &str = "/etc/logrotate.d";
pub(crate) const LOGROTATE_ORCA: &str = "/etc/logrotate.d/orca-managed";
const PROC: &str = "/proc";
const VAR_LOG_DEPTH: usize = 3;
const APP_LOG_DEPTH: usize = 6;
const ACT_CACHE_DEPTH: usize = 8;
const ACT_CACHE_SUFFIX: &str = ".cache/actcache";
const ACT_RUNNER_STATE: &str = "/var/lib/act_runner";
const DELETED_MIN_BYTES: u64 = 1024 * 1024;
const MAX_DELETED_REPORTED: usize = 50;
const ROTATED_EXTENSIONS: &[&str] = &["gz", "xz", "bz2", "zst", "old"];
const BLOCK_BYTES: u64 = 512;

fn at(root: &Path, abs: &str) -> PathBuf {
    root.join(abs.trim_start_matches('/'))
}

fn read_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn allocated(m: &std::fs::Metadata) -> u64 {
    m.blocks().saturating_mul(BLOCK_BYTES)
}

fn file_bytes(path: &Path) -> Option<u64> {
    std::fs::symlink_metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|m| allocated(&m))
}

fn walk_files(dir: &Path, depth: usize, visit: &mut impl FnMut(&Path, &std::fs::Metadata)) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_file() {
            visit(&path, &meta);
        } else if meta.is_dir() && depth > 0 {
            walk_files(&path, depth - 1, visit);
        }
    }
}

fn tree_bytes(path: &Path, depth: usize) -> u64 {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => allocated(&m),
        Ok(m) if m.is_dir() => {
            let mut total = 0u64;
            walk_files(path, depth, &mut |_, m| {
                total = total.saturating_add(allocated(m));
            });
            total
        }
        _ => 0,
    }
}

fn sorted_conf_texts(root: &Path, main: &str, dir: &str) -> Vec<String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(at(root, dir))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "conf"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    std::iter::once(at(root, main))
        .chain(files)
        .filter_map(|p| read_text(&p))
        .collect()
}

pub(crate) fn journald_max_use(texts: &[String]) -> Option<String> {
    let mut found = None;
    for text in texts {
        let mut in_journal = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                in_journal = line == "[Journal]";
            } else if in_journal && let Some(value) = line.strip_prefix("SystemMaxUse=") {
                let value = value.trim();
                found = (!value.is_empty()).then(|| value.to_owned());
            }
        }
    }
    found
}

fn journal(root: &Path) -> Option<JournalSurvey> {
    let dirs: Vec<PathBuf> = JOURNAL_DIRS
        .iter()
        .map(|d| at(root, d))
        .filter(|d| d.is_dir())
        .collect();
    if dirs.is_empty() {
        return None;
    }
    Some(JournalSurvey {
        bytes: dirs.iter().map(|d| tree_bytes(d, VAR_LOG_DEPTH)).sum(),
        max_use: journald_max_use(&sorted_conf_texts(root, JOURNALD_CONF, JOURNALD_CONF_DIR)),
    })
}

pub(crate) fn logrotate_patterns(texts: &[String]) -> Vec<glob::Pattern> {
    let mut out = Vec::new();
    for text in texts {
        let mut depth = 0usize;
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or_default().trim();
            if depth == 0 && !line.starts_with("include") {
                out.extend(
                    line.split_whitespace()
                        .map(|t| t.trim_end_matches('{').trim_matches('"'))
                        .filter(|t| t.starts_with('/'))
                        .filter_map(|t| glob::Pattern::new(t).ok()),
                );
            }
            let opens = line.matches('{').count();
            let closes = line.matches('}').count();
            depth = depth.saturating_add(opens).saturating_sub(closes);
        }
    }
    out
}

fn logrotate_texts(root: &Path) -> Vec<String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(at(root, LOGROTATE_DIR))
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    files.sort();
    std::iter::once(at(root, LOGROTATE_CONF))
        .chain(files)
        .filter_map(|p| read_text(&p))
        .collect()
}

pub(crate) fn is_rotated_name(name: &str) -> bool {
    let path = Path::new(name);
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    ROTATED_EXTENSIONS
        .iter()
        .any(|r| ext.eq_ignore_ascii_case(r))
        || ext.bytes().all(|b| b.is_ascii_digit())
}

fn unrotated(root: &Path, min_bytes: u64) -> Vec<SizedPath> {
    let patterns = logrotate_patterns(&logrotate_texts(root));
    let base = at(root, VAR_LOG);
    let journal = at(root, "/var/log/journal");
    let mut out = Vec::new();
    walk_files(&base, VAR_LOG_DEPTH, &mut |path, meta| {
        let bytes = allocated(meta);
        if bytes < min_bytes || path.starts_with(&journal) {
            return;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            return;
        };
        let abs = format!("/{}", rel.display());
        let rotated = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_rotated_name);
        if !rotated && !patterns.iter().any(|p| p.matches(&abs)) {
            out.push(SizedPath {
                label: String::new(),
                path: abs,
                bytes,
            });
        }
    });
    out.sort_by_key(|x| std::cmp::Reverse(x.bytes));
    out
}

pub(crate) fn is_clean_abs(path: &str) -> bool {
    let p = Path::new(path);
    p.is_absolute()
        && p.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

fn app_logs(root: &Path, paths: &[AppLogPath]) -> Vec<SizedPath> {
    paths
        .iter()
        .filter(|a| is_clean_abs(&a.path))
        .map(|a| SizedPath {
            label: a.app.clone(),
            path: a.path.clone(),
            bytes: tree_bytes(&at(root, &a.path), APP_LOG_DEPTH),
        })
        .collect()
}

pub(crate) fn unit_of(cgroup: &str) -> Option<String> {
    cgroup
        .lines()
        .filter_map(|l| l.rsplit(':').next())
        .flat_map(|p| p.split('/'))
        .filter(|seg| Path::new(seg).extension().is_some_and(|e| e == "service"))
        .next_back()
        .map(str::to_owned)
}

fn deleted_open(proc_root: &Path) -> Vec<DeletedOpen> {
    let Ok(rd) = std::fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        let base = entry.path();
        let process = read_text(&base.join("comm"))
            .map(|c| c.trim().to_owned())
            .unwrap_or_default();
        let unit = read_text(&base.join("cgroup")).and_then(|c| unit_of(&c));
        let Ok(fds) = std::fs::read_dir(base.join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let target = target.to_string_lossy().into_owned();
            let Some(path) = target
                .strip_suffix(" (deleted)")
                .filter(|p| p.starts_with('/'))
            else {
                continue;
            };
            let Ok(meta) = std::fs::metadata(fd.path()) else {
                continue;
            };
            let bytes = allocated(&meta);
            if !meta.is_file()
                || meta.nlink() != 0
                || bytes < DELETED_MIN_BYTES
                || !seen.insert((meta.dev(), meta.ino()))
            {
                continue;
            }
            out.push(DeletedOpen {
                pid,
                process: process.clone(),
                unit: unit.clone(),
                path: path.to_owned(),
                bytes,
            });
        }
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.bytes));
    out.truncate(MAX_DELETED_REPORTED);
    out
}

pub(crate) fn is_act_cache_dir(dir: &str) -> bool {
    is_clean_abs(dir)
        && (Path::new(dir).ends_with(ACT_CACHE_SUFFIX)
            || Path::new(dir).starts_with(ACT_RUNNER_STATE) && dir != ACT_RUNNER_STATE)
}

fn is_cache_index(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "db")
}

fn stale_files(dir: &Path, cutoff: u64) -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    walk_files(dir, ACT_CACHE_DEPTH, &mut |path, meta| {
        let mtime = u64::try_from(meta.mtime()).unwrap_or(0);
        if mtime < cutoff && !is_cache_index(path) {
            out.push((path.to_path_buf(), allocated(meta)));
        }
    });
    out
}

fn now_secs() -> u64 {
    crate::storage_quota::now_unix().unwrap_or(0)
}

fn act_caches(root: &Path, req: &LogSurveyRequest) -> Vec<StaleCache> {
    let cutoff = now_secs().saturating_sub(req.act_cache_max_age_secs);
    req.act_caches
        .iter()
        .filter(|d| is_act_cache_dir(d))
        .filter_map(|d| {
            let stale = stale_files(&at(root, d), cutoff);
            (!stale.is_empty()).then(|| StaleCache {
                dir: d.clone(),
                bytes: stale.iter().map(|(_, b)| b).sum(),
                files: u64::try_from(stale.len()).unwrap_or(u64::MAX),
            })
        })
        .collect()
}

#[must_use]
pub fn survey(req: &LogSurveyRequest) -> LogSurvey {
    survey_at(Path::new("/"), Path::new(PROC), req)
}

pub(crate) fn survey_at(root: &Path, proc_root: &Path, req: &LogSurveyRequest) -> LogSurvey {
    let mut containers: Vec<ContainerLog> = req
        .container_logs
        .iter()
        .filter(|c| is_container_log_path(&c.file.id, &c.file.path))
        .filter_map(|c| {
            Some(ContainerLog {
                runtime: c.runtime,
                id: c.file.id.clone(),
                name: c.file.name.clone(),
                path: c.file.path.clone(),
                bytes: file_bytes(&at(root, &c.file.path))?,
                bounded: c.file.bounded,
            })
        })
        .collect();
    containers.sort_by_key(|x| std::cmp::Reverse(x.bytes));
    LogSurvey {
        containers,
        journal: journal(root),
        unrotated: unrotated(root, req.unrotated_min_bytes),
        app_logs: app_logs(root, &req.app_paths),
        deleted_open: deleted_open(proc_root),
        act_caches: act_caches(root, req),
        ..LogSurvey::default()
    }
}

pub(crate) fn is_container_log_path(id: &str, path: &str) -> bool {
    id.len() >= 12
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && is_clean_abs(path)
        && !Path::new(path).starts_with("/etc")
        && Path::new(path).extension().is_some_and(|e| e == "log")
        && Path::new(path)
            .components()
            .any(|c| c.as_os_str().to_str().is_some_and(|n| n.contains(id)))
}

pub(crate) fn is_safe_log_path(path: &str) -> bool {
    is_clean_abs(path)
        && Path::new(path).starts_with(VAR_LOG)
        && path != VAR_LOG
        && !path
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '{' | '}' | '#' | '*' | '?' | '['))
}

pub(crate) fn is_runner_unit(unit: &str) -> bool {
    unit.contains("runner")
        && !unit.is_empty()
        && unit
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@'))
}

pub(crate) fn render_logrotate(
    paths: &BTreeSet<String>,
    max_size_mb: u64,
    max_files: u64,
) -> String {
    let mut out = String::new();
    for p in paths {
        out.push_str(p);
        out.push('\n');
    }
    format!(
        "{out}{{\n    size {max_size_mb}M\n    rotate {max_files}\n    compress\n    delaycompress\n    missingok\n    notifempty\n    copytruncate\n}}\n"
    )
}

pub(crate) fn managed_logrotate_paths(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| is_safe_log_path(l))
        .map(str::to_owned)
        .collect()
}

pub(crate) fn journald_conf(max_use_mb: u64) -> String {
    format!("[Journal]\nSystemMaxUse={max_use_mb}M\n")
}

fn item(
    action: &LogAction,
    outcome: LogRepairOutcome,
    freed: u64,
    detail: String,
) -> LogRepairItem {
    LogRepairItem {
        action: action.clone(),
        outcome,
        freed_bytes: freed,
        detail,
    }
}

fn run(argv: &[&str]) -> Result<String, String> {
    let (program, rest) = argv.split_first().ok_or("empty command")?;
    let out = utils::command::new(program)
        .args(rest)
        .output()
        .map_err(|e| format!("{}: {e}", argv.join(" ")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(format!(
            "{} exited {}: {}",
            argv.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn restart_service(name: &str) -> Result<String, String> {
    let plan = system::supervisor::restart_plan(system::supervisor::detect_init(), name);
    if plan.is_empty() {
        return Err(format!("no supported init system to restart {name}"));
    }
    for argv in &plan {
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        run(&argv)?;
    }
    Ok(format!("restarted {name}"))
}

fn truncate(id: &str, path: &str) -> Result<u64, String> {
    if !is_container_log_path(id, path) {
        return Err(format!("refused: {path} is not a container log"));
    }
    let before = file_bytes(Path::new(path)).ok_or("not a regular file any more")?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|f| f.set_len(0))
        .map_err(|e| format!("truncate {path}: {e}"))?;
    Ok(before)
}

async fn write(path: &str, contents: &str) -> Result<(), String> {
    crate::autofs::write_atomic(path, contents, Some(0o644))
        .await
        .map_err(|e| format!("write {path}: {e}"))
}

async fn rotate(paths: &[String], max_size_mb: u64, max_files: u64) -> Result<String, String> {
    if let Some(bad) = paths.iter().find(|p| !is_safe_log_path(p)) {
        return Err(format!(
            "refused: {bad} is not a plain file path under {VAR_LOG}"
        ));
    }
    if !Path::new(LOGROTATE_DIR).is_dir() {
        return Err(format!(
            "{LOGROTATE_DIR} does not exist; install logrotate first"
        ));
    }
    let mut all =
        managed_logrotate_paths(&read_text(Path::new(LOGROTATE_ORCA)).unwrap_or_default());
    all.extend(paths.iter().cloned());
    write(
        LOGROTATE_ORCA,
        &render_logrotate(&all, max_size_mb, max_files),
    )
    .await?;
    Ok(format!("{LOGROTATE_ORCA} rotates {} file(s)", all.len()))
}

fn prune_act_cache(dir: &str, max_age_hours: u64) -> Result<u64, String> {
    if !is_act_cache_dir(dir) {
        return Err(format!("refused: {dir} is not an act_runner cache"));
    }
    let cutoff = now_secs().saturating_sub(max_age_hours.saturating_mul(3600));
    let mut freed = 0u64;
    for (path, bytes) in stale_files(Path::new(dir), cutoff) {
        if std::fs::remove_file(&path).is_ok() {
            freed = freed.saturating_add(bytes);
        }
    }
    Ok(freed)
}

fn restart_idle_runner(unit: &str) -> Result<String, String> {
    if !is_runner_unit(unit) {
        return Err(format!("refused: {unit} is not a CI runner unit"));
    }
    restart_service(unit)
}

fn outcome(action: &LogAction, result: Result<(u64, String), String>) -> LogRepairItem {
    match result {
        Ok((freed, detail)) => item(action, LogRepairOutcome::Done, freed, detail),
        Err(e) if e.starts_with("refused") => item(action, LogRepairOutcome::Skipped, 0, e),
        Err(e) => item(action, LogRepairOutcome::Failed, 0, e),
    }
}

async fn run_action(action: &LogAction) -> LogRepairItem {
    let result = match action {
        LogAction::TruncateContainerLog { id, path, .. } => {
            truncate(id, path).map(|b| (b, format!("truncated {path} in place")))
        }
        LogAction::CapJournal { max_use_mb } => {
            match write(JOURNALD_ORCA_CONF, &journald_conf(*max_use_mb)).await {
                Ok(()) => restart_service("systemd-journald")
                    .map(|_| (0, format!("journald capped at {max_use_mb}M"))),
                Err(e) => Err(e),
            }
        }
        LogAction::VacuumJournal { max_use_mb } => {
            run(&["journalctl", &format!("--vacuum-size={max_use_mb}M")]).map(|d| (0, d))
        }
        LogAction::RotateLogs {
            paths,
            max_size_mb,
            max_files,
        } => rotate(paths, *max_size_mb, *max_files)
            .await
            .map(|d| (0, d)),
        LogAction::PruneActCache { dir, max_age_hours } => prune_act_cache(dir, *max_age_hours)
            .map(|b| {
                (
                    b,
                    format!("removed cache files older than {max_age_hours}h"),
                )
            }),
        LogAction::RestartIdleRunner { unit } => restart_idle_runner(unit).map(|d| (0, d)),
        LogAction::SetEngineLogDefaults { .. }
        | LogAction::RestartEngine { .. }
        | LogAction::RecreateContainer { .. }
        | LogAction::LowerAppLogLevel { .. } => {
            Err("refused: this repair runs through its runtime or app provider".to_owned())
        }
    };
    outcome(action, result)
}

pub async fn execute_privileged(actions: Vec<LogAction>) -> Vec<LogRepairItem> {
    let mut out = Vec::with_capacity(actions.len());
    for action in actions {
        out.push(run_action(&action).await);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_guard::ContainerLogRef;
    use container_runtime::{ContainerLogFile, RuntimeKind};

    fn put(root: &Path, abs: &str, body: &str) {
        let p = at(root, abs);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn id(c: char) -> String {
        std::iter::repeat_n(c, 64).collect()
    }

    #[test]
    fn the_survey_sizes_the_log_files_the_runtime_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = id('a');
        let path = format!("/srv/engine/{a}/{a}-json.log");
        put(root, &path, &"x".repeat(8192));
        let req = LogSurveyRequest {
            container_logs: vec![ContainerLogRef {
                runtime: RuntimeKind::Docker,
                file: ContainerLogFile {
                    id: a.clone(),
                    name: "bazarr".into(),
                    path: path.clone(),
                    bounded: false,
                },
            }],
            ..LogSurveyRequest::default()
        };
        let s = survey_at(root, &root.join("proc"), &req);
        assert_eq!(s.containers.len(), 1);
        assert!(s.containers[0].bytes >= 8192);
        assert!(!s.containers[0].bounded);
    }

    #[test]
    fn only_a_container_log_naming_its_id_can_be_truncated() {
        let a = id('b');
        assert!(is_container_log_path(
            &a,
            &format!("/var/lib/docker/containers/{a}/{a}-json.log")
        ));
        assert!(is_container_log_path(
            &a,
            &format!("/var/lib/containers/storage/overlay-containers/{a}/userdata/ctr.log")
        ));
        assert!(!is_container_log_path(
            &a,
            &format!("/var/lib/docker/containers/{a}/config.v2.json")
        ));
        assert!(!is_container_log_path(&a, "/var/log/syslog.log"));
        assert!(!is_container_log_path(&a, &format!("/etc/{a}.log")));
        assert!(!is_container_log_path(
            &a,
            &format!("/var/lib/x/../../etc/{a}.log")
        ));
        assert!(!is_container_log_path("zz", "/var/lib/zz.log"));
    }

    #[test]
    fn the_last_journald_setting_wins_and_only_inside_journal() {
        let texts = vec![
            "[Journal]\n#SystemMaxUse=\n".to_owned(),
            "[Other]\nSystemMaxUse=9G\n".to_owned(),
        ];
        assert_eq!(journald_max_use(&texts), None);
        let capped = vec![
            "[Journal]\nSystemMaxUse=4G\n".to_owned(),
            "[Journal]\nSystemMaxUse=1G\n".to_owned(),
        ];
        assert_eq!(journald_max_use(&capped).as_deref(), Some("1G"));
    }

    #[test]
    fn logrotate_coverage_reads_paths_outside_blocks() {
        let texts = vec![
            "include /etc/logrotate.d\n/var/log/wtmp {\n    monthly\n}\n".to_owned(),
            "/var/log/nginx/*.log\n/var/log/app.log {\n  daily\n  postrotate\n    /usr/bin/true\n  endscript\n}\n".to_owned(),
        ];
        let p = logrotate_patterns(&texts);
        let hit = |s: &str| p.iter().any(|g| g.matches(s));
        assert!(hit("/var/log/wtmp"));
        assert!(hit("/var/log/nginx/access.log"));
        assert!(hit("/var/log/app.log"));
        assert!(!hit("/usr/bin/true"));
        assert!(!hit("/etc/logrotate.d"));
    }

    #[test]
    fn an_uncovered_big_var_log_file_is_reported_and_rotated_copies_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "/var/log/big.log", &"x".repeat(16384));
        put(root, "/var/log/big.log.1", &"x".repeat(16384));
        put(root, "/var/log/old.log.gz", &"x".repeat(16384));
        put(root, "/var/log/covered.log", &"x".repeat(16384));
        put(root, "/etc/logrotate.d/c", "/var/log/covered.log {\n}\n");
        let found = unrotated(root, 4096);
        let paths: Vec<&str> = found.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["/var/log/big.log"]);
    }

    #[test]
    fn a_systemd_cgroup_names_its_service() {
        assert_eq!(
            unit_of("0::/system.slice/act_runner.service\n").as_deref(),
            Some("act_runner.service")
        );
        assert_eq!(
            unit_of("0::/user.slice/user-1000.slice/session-3.scope\n"),
            None
        );
    }

    #[test]
    fn logrotate_paths_must_be_plain_files_under_var_log() {
        assert!(is_safe_log_path("/var/log/app/out.log"));
        assert!(!is_safe_log_path("/var/log"));
        assert!(!is_safe_log_path("/var/log/../etc/shadow"));
        assert!(!is_safe_log_path("/etc/shadow"));
        assert!(!is_safe_log_path("/var/log/a b"));
        assert!(!is_safe_log_path("/var/log/x{"));
    }

    #[test]
    fn act_cache_dirs_are_recognised_by_shape() {
        assert!(is_act_cache_dir("/home/runner/.cache/actcache"));
        assert!(is_act_cache_dir("/var/lib/act_runner/cache"));
        assert!(!is_act_cache_dir("/var/lib/act_runner"));
        assert!(!is_act_cache_dir("/home/runner"));
        assert!(!is_act_cache_dir("/home/runner/../x/.cache/actcache"));
    }

    #[test]
    fn runner_units_are_plain_names_that_say_runner() {
        assert!(is_runner_unit("act_runner.service"));
        assert!(is_runner_unit("gitea-runner@1.service"));
        assert!(!is_runner_unit("docker.service"));
        assert!(!is_runner_unit("runner; rm -rf /"));
    }

    #[test]
    fn the_managed_logrotate_file_round_trips_its_paths() {
        let paths: BTreeSet<String> = ["/var/log/a.log".to_owned(), "/var/log/b.log".to_owned()]
            .into_iter()
            .collect();
        let text = render_logrotate(&paths, 50, 3);
        assert!(text.contains("copytruncate"));
        assert!(text.contains("size 50M"));
        assert_eq!(managed_logrotate_paths(&text), paths);
    }

    #[test]
    fn rotated_names_are_recognised_by_extension() {
        assert!(is_rotated_name("syslog.1"));
        assert!(is_rotated_name("syslog.2.GZ"));
        assert!(!is_rotated_name("syslog"));
        assert!(!is_rotated_name("app.log"));
    }

    #[test]
    fn stale_act_cache_files_are_found_and_the_index_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("blob"), "x").unwrap();
        std::fs::write(dir.path().join("bolt.db"), "x").unwrap();
        let stale = stale_files(dir.path(), u64::MAX);
        let names: Vec<_> = stale.iter().map(|(p, _)| p.file_name().unwrap()).collect();
        assert_eq!(names, vec!["blob"]);
        assert!(stale_files(dir.path(), 0).is_empty());
    }
}

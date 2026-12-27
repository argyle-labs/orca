use crate::managed_mounts::{ManagedMount, ordered_sources};
use crate::source_election::{Election, RemountAggression, Transition, elect, transition};
use plugin_toolkit::storage::{
    MountEntry, MountHealth, RecoveryAction, mount_table, mount_table_of, probe_health,
    probe_source,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

fn net_fstypes() -> Vec<String> {
    let mut set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for b in plugin_toolkit::storage::backends() {
        set.extend(b.net_fstypes());
    }
    set.into_iter().collect()
}

pub const MAP_FILE: &str = "/etc/auto.orca";
const TIMEOUT_SECS: u32 = 0;

const HEADER: &str =
    "# managed by orca — do not edit; source of truth is the managed_mounts store\n";
const BLOCK_BEGIN: &str = "# >>> orca managed (autofs) >>>";
const BLOCK_END: &str = "# <<< orca managed (autofs) <<<";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutofsInit {
    Systemd,
    OpenRc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWrite {
    pub path: String,
    pub contents: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PrivilegedOp {
    Apply {
        writes: Vec<FileWrite>,
        #[serde(default)]
        keep_secret_files: Vec<String>,
        init: AutofsInit,
    },
    Unmount {
        targets: Vec<String>,
    },
    Mount {
        mounts: Vec<crate::mount_exec::MountReq>,
        #[serde(default)]
        keep_secret_files: Vec<String>,
    },
    Reload {
        init: AutofsInit,
    },
    SecretFiles {
        files: Vec<crate::mount_exec::SecretFile>,
        #[serde(default)]
        keep_secret_files: Vec<String>,
    },
    SetShareMode {
        path: String,
        mode: u32,
        #[serde(default)]
        recursive: bool,
    },
    SetShareOwner {
        path: String,
        uid: u32,
        gid: u32,
        #[serde(default)]
        recursive: bool,
    },
    LogSurvey {
        request: crate::log_guard::LogSurveyRequest,
    },
    LogRepair {
        actions: Vec<crate::log_guard::LogAction>,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrivilegedResult {
    pub changed: Vec<String>,
    pub restarted: bool,
    pub errors: Vec<String>,
    #[serde(default)]
    pub deferred: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_survey: Option<Box<crate::log_guard::LogSurvey>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_repair: Vec<crate::log_guard::LogRepairItem>,
}

pub fn render_map(mounts: &[ManagedMount]) -> String {
    let mut lines: Vec<String> = mounts
        .iter()
        .filter(|m| m.enabled && m.kind == "network_share")
        .map(map_line)
        .collect();
    lines.sort();

    let mut map = String::from(HEADER);
    for line in &lines {
        map.push_str(line);
        map.push('\n');
    }
    map
}

#[must_use]
pub fn master_line() -> String {
    format!("/-  {MAP_FILE} --timeout={TIMEOUT_SECS}")
}

fn managed_targets(mounts: &[ManagedMount]) -> Vec<String> {
    mounts
        .iter()
        .filter(|m| m.enabled && m.kind == "network_share")
        .map(|m| m.target.clone())
        .collect()
}

fn map_line(m: &ManagedMount) -> String {
    let opts = autofs_options(m);
    let locations = ordered_sources(&m.source, m.failover_sources.as_deref()).join(" ");
    format!("{}  {}  {}", m.target, opts, locations)
}

#[must_use]
pub fn render_map_elected<S: std::hash::BuildHasher>(
    mounts: &[ManagedMount],
    elected: &std::collections::HashMap<String, String, S>,
) -> String {
    let mut lines: Vec<String> = mounts
        .iter()
        .filter(|m| m.enabled && m.kind == "network_share")
        .filter_map(|m| elected.get(&m.target).map(|src| map_line_for(m, src)))
        .collect();
    lines.sort();

    let mut map = String::from(HEADER);
    for line in &lines {
        map.push_str(line);
        map.push('\n');
    }
    map
}

fn map_line_for(m: &ManagedMount, source: &str) -> String {
    let opts = autofs_options(m);
    format!("{}  {}  {}", m.target, opts, source)
}

fn autofs_options(m: &ManagedMount) -> String {
    let rendered = render_backend_options(&m.backend, m.fstype.as_str(), m.options.as_deref());
    strip_fstab_only(&m.fstype, &rendered)
}

fn render_backend_options(backend: &str, fstype: &str, options: Option<&str>) -> String {
    use plugin_toolkit::storage::{
        NormalizedSpec, OptionSet, SecretRef, backend as lookup, render_option_set,
    };
    lookup(backend).map_or_else(
        || {
            options
                .map(str::to_owned)
                .map(|o| render_option_set(&OptionSet::Raw { options: Some(o) }))
                .unwrap_or_default()
        },
        |b| {
            let normalized = NormalizedSpec {
                backend: backend.to_owned(),
                target: String::new(),
                fstype: fstype.to_owned(),
                source: String::new(),
                failover_sources: Vec::new(),
                options: OptionSet::Raw {
                    options: options.map(str::to_owned),
                },
                credential: None::<SecretRef>,
                secret_file: None,
                remount_policy: None,
                enabled: true,
            };
            b.render_options(&normalized)
        },
    )
}

fn strip_fstab_only(fstype: &str, rendered: &str) -> String {
    let mut parts = vec![format!("fstype={fstype}")];
    parts.extend(
        rendered
            .split(',')
            .map(str::trim)
            .filter(|o| !o.is_empty() && !is_fstab_only(o))
            .map(str::to_owned),
    );
    format!("-{}", parts.join(","))
}

fn is_fstab_only(opt: &str) -> bool {
    let key = opt.split('=').next().unwrap_or(opt);
    key.starts_with("x-systemd")
        || matches!(key, "_netdev" | "nofail" | "auto" | "noauto" | "comment")
}

fn is_ancestor_or_equal(mountpoint: &str, target: &str) -> bool {
    let a = mountpoint.trim_end_matches('/');
    let t = target.trim_end_matches('/');
    a == t || (t.starts_with(a) && t.as_bytes().get(a.len()) == Some(&b'/'))
}

fn master_mountpoint(line: &str) -> Option<&str> {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    t.split_whitespace().next()
}

fn registers_our_map(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return false;
    }
    t.split_whitespace().any(|field| field == MAP_FILE)
}

#[must_use]
pub fn merge_master(existing: &str, managed_targets: &[String]) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut in_block = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed == BLOCK_BEGIN {
            in_block = true;
            continue;
        }
        if trimmed == BLOCK_END {
            in_block = false;
            continue;
        }
        if in_block {
            continue;
        }
        if let Some(mp) = master_mountpoint(line)
            && managed_targets.iter().any(|t| is_ancestor_or_equal(mp, t))
        {
            continue;
        }
        if registers_our_map(line) {
            continue;
        }
        kept.push(line);
    }

    let mut out = String::new();
    while matches!(kept.last(), Some(l) if l.trim().is_empty()) {
        kept.pop();
    }
    for line in kept {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(BLOCK_BEGIN);
    out.push('\n');
    out.push_str(&master_line());
    out.push('\n');
    out.push_str(BLOCK_END);
    out.push('\n');
    out
}

#[must_use]
pub fn retire_master(existing: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut in_block = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed == BLOCK_BEGIN {
            in_block = true;
            continue;
        }
        if trimmed == BLOCK_END {
            in_block = false;
            continue;
        }
        if in_block || registers_our_map(line) {
            continue;
        }
        kept.push(line);
    }
    while matches!(kept.last(), Some(l) if l.trim().is_empty()) {
        kept.pop();
    }
    let mut out = String::new();
    for line in kept {
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[must_use]
pub fn detect_master_file() -> &'static str {
    if Path::new("/etc/autofs/auto.master").exists() {
        "/etc/autofs/auto.master"
    } else {
        "/etc/auto.master"
    }
}

#[must_use]
pub fn detect_init() -> AutofsInit {
    if Path::new("/run/systemd/system").exists() {
        AutofsInit::Systemd
    } else {
        AutofsInit::OpenRc
    }
}

fn is_allowed_write(path: &str) -> bool {
    path == MAP_FILE
        || path == "/etc/auto.master"
        || path == "/etc/autofs/auto.master"
        || plugin_toolkit::storage::is_valid_secret_file_path(path)
}

#[derive(Debug, Clone, Default)]
pub struct ApplyOutcome {
    pub changed: Vec<String>,
    pub reloaded: bool,
    pub errors: Vec<String>,
}

pub async fn plan(mounts: &[ManagedMount]) -> PrivilegedOp {
    plan_with_map(mounts, render_map(mounts)).await
}

async fn plan_with_map(mounts: &[ManagedMount], map: String) -> PrivilegedOp {
    let master_path = detect_master_file();
    let existing_master = tokio::fs::read_to_string(master_path)
        .await
        .unwrap_or_default();
    let master = merge_master(&existing_master, &managed_targets(mounts));

    let mut writes = Vec::new();
    for (path, contents) in [(MAP_FILE, map), (master_path, master)] {
        let on_disk = tokio::fs::read_to_string(path).await.unwrap_or_default();
        if on_disk != contents {
            writes.push(FileWrite {
                path: path.to_owned(),
                contents,
                mode: None,
            });
        }
    }

    PrivilegedOp::Apply {
        writes,
        keep_secret_files: Vec::new(),
        init: detect_init(),
    }
}

pub async fn apply(mounts: &[ManagedMount]) -> ApplyOutcome {
    apply_op(plan(mounts).await).await
}

pub async fn apply_elected<S: std::hash::BuildHasher + Sync>(
    mounts: &[ManagedMount],
    elected: &std::collections::HashMap<String, String, S>,
) -> ApplyOutcome {
    apply_op(plan_with_map(mounts, render_map_elected(mounts, elected)).await).await
}

async fn apply_op(op: PrivilegedOp) -> ApplyOutcome {
    match op {
        PrivilegedOp::Apply { ref writes, .. } if writes.is_empty() => ApplyOutcome::default(),
        op @ (PrivilegedOp::Apply { .. }
        | PrivilegedOp::Unmount { .. }
        | PrivilegedOp::Mount { .. }
        | PrivilegedOp::Reload { .. }
        | PrivilegedOp::SecretFiles { .. }
        | PrivilegedOp::SetShareMode { .. }
        | PrivilegedOp::SetShareOwner { .. }
        | PrivilegedOp::LogSurvey { .. }
        | PrivilegedOp::LogRepair { .. }) => {
            let r = run_privileged(&op).await;
            ApplyOutcome {
                changed: r.changed,
                reloaded: r.restarted,
                errors: r.errors,
            }
        }
    }
}

pub async fn retire_direct_map() -> ApplyOutcome {
    let master_path = detect_master_file();
    let existing = tokio::fs::read_to_string(master_path)
        .await
        .unwrap_or_default();
    let retired = retire_master(&existing);
    if retired == existing {
        return ApplyOutcome::default();
    }
    apply_op(PrivilegedOp::Apply {
        writes: vec![FileWrite {
            path: master_path.to_owned(),
            contents: retired,
            mode: None,
        }],
        keep_secret_files: Vec::new(),
        init: detect_init(),
    })
    .await
}

pub async fn run_privileged(op: &PrivilegedOp) -> PrivilegedResult {
    let refused = |e: String| PrivilegedResult {
        errors: vec![e],
        ..Default::default()
    };
    let payload = match serde_json::to_vec(op) {
        Ok(v) => v,
        Err(e) => return refused(format!("serialize op: {e}")),
    };
    let call = utils::privileged::PrivilegedCall::helper(
        "storage-apply",
        payload,
        utils::privileged::STORAGE_APPLY_TIMEOUT,
    );
    match utils::privileged::run(call).await {
        Ok(out) if out.success => serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            refused(format!(
                "parse helper output: {e}: {}",
                String::from_utf8_lossy(&out.stdout).trim()
            ))
        }),
        Ok(out) => refused(format!(
            "helper exit {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => refused(format!("run sudo helper: {e}")),
    }
}

pub async fn execute_privileged(op: PrivilegedOp) -> PrivilegedResult {
    plugin_toolkit::storage::install_reference_drivers();
    match op {
        PrivilegedOp::Apply { writes, init, .. } => apply_writes(&writes, init).await,
        PrivilegedOp::Unmount { targets } => {
            crate::mount_exec::adopt_orphaned_descendants();
            release_mounts(&targets).await
        }
        PrivilegedOp::Mount {
            mounts,
            keep_secret_files,
        } => {
            crate::mount_exec::adopt_orphaned_descendants();
            let mut res = mount_all(&host_runner(), &mounts, MOUNT_BUDGET).await;
            reap_orphan_secret_files(&keep_secret_files, &mut res).await;
            res
        }
        PrivilegedOp::Reload { init } => {
            let mut res = PrivilegedResult::default();
            match restart_autofs(init).await {
                Ok(()) => res.restarted = true,
                Err(e) => res.errors.push(format!("reload autofs: {e}")),
            }
            res
        }
        PrivilegedOp::SecretFiles {
            files,
            keep_secret_files,
        } => materialize_secret_files(&files, &keep_secret_files).await,
        PrivilegedOp::SetShareMode {
            path,
            mode,
            recursive,
        } => set_share_mode(&path, mode, recursive),
        PrivilegedOp::SetShareOwner {
            path,
            uid,
            gid,
            recursive,
        } => set_share_owner(&path, uid, gid, recursive),
        PrivilegedOp::LogSurvey { request } => PrivilegedResult {
            log_survey: Some(Box::new(crate::log_guard_root::survey(&request))),
            ..PrivilegedResult::default()
        },
        PrivilegedOp::LogRepair { actions } => PrivilegedResult {
            log_repair: crate::log_guard_root::execute_privileged(actions).await,
            ..PrivilegedResult::default()
        },
    }
}

async fn apply_writes(writes: &[FileWrite], init: AutofsInit) -> PrivilegedResult {
    let mut res = PrivilegedResult::default();
    for w in writes {
        if !is_allowed_write(&w.path) {
            res.errors
                .push(format!("refused non-allowlisted path: {}", w.path));
            continue;
        }
        match write_atomic(&w.path, &w.contents, w.mode).await {
            Ok(()) => res.changed.push(w.path.clone()),
            Err(e) => res.errors.push(format!("write {}: {e}", w.path)),
        }
    }
    if !res.changed.is_empty() {
        match restart_autofs(init).await {
            Ok(()) => res.restarted = true,
            Err(e) => res.errors.push(format!("restart autofs: {e}")),
        }
    }
    res
}

const MOUNT_BUDGET: Duration = Duration::from_secs(
    utils::privileged::ROOT_STORAGE_APPLY_TIMEOUT
        .as_secs()
        .saturating_sub(15),
);

fn host_runner() -> Result<crate::mount_exec::MountRunner, String> {
    crate::mount_exec::MountRunner::host().map_err(|e| e.to_string())
}

async fn release_mounts(targets: &[String]) -> PrivilegedResult {
    let mut res = PrivilegedResult::default();
    let runner = host_runner();
    for t in targets {
        let released = match &runner {
            Ok(r) => r.umount(t).await.map_err(|e| e.to_string()),
            Err(e) => Err(e.clone()),
        };
        match released {
            Ok(()) => res.changed.push(t.clone()),
            Err(e) => res.errors.push(format!("release {t}: {e}")),
        }
    }
    if let Ok(r) = &runner {
        r.reap_exited_children();
    }
    res
}

fn refused_mount(
    m: &crate::mount_exec::MountReq,
    why: &str,
) -> Result<(), crate::mount_exec::MountError> {
    m.check_secret_file()?;
    Err(crate::mount_exec::MountError::Failed(why.to_owned()))
}

async fn mount_all(
    runner: &Result<crate::mount_exec::MountRunner, String>,
    mounts: &[crate::mount_exec::MountReq],
    budget: Duration,
) -> PrivilegedResult {
    use crate::mount_exec::MountError;
    let started = std::time::Instant::now();
    let mut res = PrivilegedResult::default();
    for m in mounts {
        let mounted = match runner {
            Ok(r) if started.elapsed() + r.worst_case_mount() > budget => Err(MountError::Busy(
                "deferred: this apply ran out of time".to_owned(),
            )),
            Ok(r) => r.mount(m).await,
            Err(e) => refused_mount(m, e),
        };
        match mounted {
            Ok(()) => res.changed.push(m.target.clone()),
            Err(MountError::Busy(why)) => {
                tracing::debug!(target = %m.target, "{why}");
                res.deferred.push(m.target.clone());
            }
            Err(MountError::Failed(e)) => res
                .errors
                .push(format!("mount {} from {}: {e}", m.target, m.source)),
        }
    }
    if let Ok(r) = runner {
        r.reap_exited_children();
    }
    res
}

async fn materialize_secret_files(
    files: &[crate::mount_exec::SecretFile],
    keep_secret_files: &[String],
) -> PrivilegedResult {
    let mut res = PrivilegedResult::default();
    for f in files {
        match crate::mount_exec::materialize_secret_file(f).await {
            Ok(()) => res.changed.push(f.path.clone()),
            Err(e) => res.errors.push(e),
        }
    }
    reap_orphan_secret_files(keep_secret_files, &mut res).await;
    res
}

fn set_share_mode(path: &str, mode: u32, recursive: bool) -> PrivilegedResult {
    let mut res = PrivilegedResult::default();
    if !is_allowed_share_mode(mode) {
        res.errors.push(format!(
            "refused unsafe mode {mode:#o}: must be <= 0o777, no setuid/setgid/sticky, owner rwx"
        ));
    } else if !is_allowed_share_path(path) {
        res.errors.push(format!(
            "refused path outside a managed share subtree (/mnt/user/<share>/…): {path}"
        ));
    } else {
        match set_mode_tree(path, mode, recursive) {
            Ok(n) => {
                res.changed.push(path.to_owned());
                tracing::info!(path = %path, mode = format!("{mode:#o}"), entries = n, "share mode repaired");
            }
            Err(e) => res.errors.push(format!("chmod {path}: {e}")),
        }
    }
    res
}

fn set_share_owner(path: &str, uid: u32, gid: u32, recursive: bool) -> PrivilegedResult {
    let mut res = PrivilegedResult::default();
    if !is_allowed_share_owner(uid, gid) {
        res.errors.push(format!(
            "refused unsafe owner {uid}:{gid}: a repair never chowns a share to root"
        ));
    } else if !is_allowed_share_path(path) {
        res.errors.push(format!(
            "refused path outside a managed share subtree (/mnt/user/<share>/…): {path}"
        ));
    } else {
        match set_owner_tree(path, uid, gid, recursive) {
            Ok(n) => {
                res.changed.push(path.to_owned());
                tracing::info!(path = %path, uid, gid, entries = n, "share ownership repaired");
            }
            Err(e) => res.errors.push(format!("chown {path}: {e}")),
        }
    }
    res
}

const fn is_allowed_share_owner(uid: u32, gid: u32) -> bool {
    uid != 0 && gid != 0
}

fn set_owner_tree(path: &str, uid: u32, gid: u32, recursive: bool) -> std::io::Result<usize> {
    let mut changed = 0usize;
    std::os::unix::fs::lchown(path, Some(uid), Some(gid))?;
    changed += 1;
    let meta = std::fs::symlink_metadata(path)?;
    if recursive && meta.file_type().is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let child = entry.path();
            let child_str = child.to_string_lossy().to_string();
            let child_meta = std::fs::symlink_metadata(&child)?;
            if child_meta.file_type().is_dir() {
                changed += set_owner_tree(&child_str, uid, gid, true)?;
            } else {
                std::os::unix::fs::lchown(&child, Some(uid), Some(gid))?;
                changed += 1;
            }
        }
    }
    Ok(changed)
}

const fn is_allowed_share_mode(mode: u32) -> bool {
    mode <= 0o777 && (mode & 0o700) == 0o700
}

fn is_allowed_share_path(path: &str) -> bool {
    path_under_share_root(path, SHARE_ROOT)
}

fn path_under_share_root(path: &str, root: &str) -> bool {
    let (Ok(canon), Ok(root_canon)) = (std::fs::canonicalize(path), std::fs::canonicalize(root))
    else {
        return false;
    };
    let Ok(rel) = canon.strip_prefix(&root_canon) else {
        return false;
    };
    let mut comps = rel.components();
    let Some(std::path::Component::Normal(_)) = comps.next() else {
        return false;
    };
    rel.components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
}

const SHARE_ROOT: &str = "/mnt/user";

fn set_mode_tree(path: &str, mode: u32, recursive: bool) -> std::io::Result<usize> {
    use std::os::unix::fs::PermissionsExt;
    let mut changed = 0usize;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(0);
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    changed += 1;
    if recursive && meta.is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let child = entry.path();
            let child_meta = std::fs::symlink_metadata(&child)?;
            if child_meta.file_type().is_symlink() {
                continue;
            }
            let child_str = child.to_string_lossy();
            changed += set_mode_tree(&child_str, mode, true)?;
        }
    }
    Ok(changed)
}

pub(crate) async fn write_atomic(
    path: &str,
    contents: &str,
    mode: Option<u32>,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let p = Path::new(path);
    if let Some(dir) = p.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let tmp = format!("{path}.orca.tmp");
    tokio::fs::remove_file(&tmp).await.ok();
    let mut open = tokio::fs::OpenOptions::new();
    open.write(true).create_new(true);
    if let Some(m) = mode {
        open.mode(m);
    }
    let mut f = open.open(&tmp).await?;
    let written = async {
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(m))
                .await?;
        }
        f.write_all(contents.as_bytes()).await?;
        f.sync_all().await?;
        drop(f);
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if let Err(e) = written {
        tokio::fs::remove_file(&tmp).await.ok();
        return Err(e);
    }
    if let Some(dir) = p.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        tokio::fs::File::open(dir).await?.sync_all().await?;
    }
    Ok(())
}

async fn reap_orphan_secret_files(keep: &[String], res: &mut PrivilegedResult) {
    reap_orphan_secret_files_in(plugin_toolkit::storage::SECRET_FILE_DIR, keep, res).await;
    reap_legacy_secret_file_dir(res).await;
}

async fn reap_legacy_secret_file_dir(res: &mut PrivilegedResult) {
    let legacy = plugin_toolkit::storage::LEGACY_SECRET_FILE_DIR;
    match tokio::fs::remove_dir_all(legacy).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => res
            .errors
            .push(format!("remove legacy secret-file dir {legacy}: {e}")),
    }
}

async fn reap_orphan_secret_files_in(dir: &str, keep: &[String], res: &mut PrivilegedResult) {
    use plugin_toolkit::storage::is_valid_secret_file_path;

    let kept: std::collections::HashSet<&str> = keep.iter().map(String::as_str).collect();

    let Ok(mut rd) = tokio::fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = rd.next_entry().await {
        let path = entry.path();
        let Some(path_str) = path.to_str() else {
            continue;
        };
        let name = entry.file_name();
        let synth = format!(
            "{}/{}",
            plugin_toolkit::storage::SECRET_FILE_DIR,
            name.to_string_lossy()
        );
        if is_valid_secret_file_path(&synth)
            && !kept.contains(path_str)
            && let Err(e) = tokio::fs::remove_file(&path).await
        {
            res.errors.push(format!("reap secret-file {path_str}: {e}"));
        }
    }
}

async fn restart_autofs(init: AutofsInit) -> Result<(), String> {
    let (bin, args): (&str, &[&str]) = match init {
        AutofsInit::Systemd => ("systemctl", &["restart", "autofs"]),
        AutofsInit::OpenRc => ("rc-service", &["autofs", "restart"]),
    };
    let out = Command::from(utils::command::new(bin))
        .args(args)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "exit {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

#[derive(Debug, Clone, Default)]
pub struct RecoverOutcome {
    pub recovered: Vec<String>,
    pub still_stale: Vec<String>,
    pub healthy: Vec<String>,
    pub errors: Vec<String>,
    pub no_stale_found: bool,
}

pub async fn probe(target: &str, health_timeout: Duration) -> MountHealth {
    let target = target.to_owned();
    tokio::task::spawn_blocking(move || probe_health(&target, health_timeout))
        .await
        .unwrap_or(MountHealth::Error)
}

pub async fn probe_stale(targets: &[String], health_timeout: Duration) -> Vec<String> {
    let table = mount_table().unwrap_or_default();
    let mut stale = Vec::new();
    for target in targets {
        let needs_recovery = matches!(
            probe(target, health_timeout).await,
            MountHealth::Stale | MountHealth::Timeout | MountHealth::Missing
        ) || target_absent_from_table(&table, target);
        if needs_recovery {
            stale.push(target.clone());
        }
    }
    stale
}

pub(crate) fn target_absent_from_table(table: &[MountEntry], target: &str) -> bool {
    !table
        .iter()
        .any(|e| crate::mount_guard::same_path(&e.mountpoint, target))
}

pub async fn target_has_no_mount(target: &str) -> bool {
    let target = target.to_owned();
    tokio::task::spawn_blocking(move || {
        target_absent_from_table(&mount_table().unwrap_or_default(), &target)
    })
    .await
    .unwrap_or(false)
}

pub async fn current_source_for_target(target: &str) -> Option<String> {
    let target = target.to_owned();
    let fstypes = net_fstypes();
    tokio::task::spawn_blocking(move || {
        let fstype_refs: Vec<&str> = fstypes.iter().map(String::as_str).collect();
        mount_table_of(&fstype_refs)
            .ok()?
            .into_iter()
            .find(|e| e.mountpoint == target)
            .map(|e| e.source)
    })
    .await
    .ok()
    .flatten()
}

pub async fn elect_live_source(m: &ManagedMount, probe_timeout: Duration) -> Election {
    let sources = ordered_sources(&m.source, m.failover_sources.as_deref());
    let fstype = m.fstype.clone();
    let mut live = std::collections::HashSet::new();
    for src in &sources {
        let (s, f) = (src.clone(), fstype.clone());
        let ok = tokio::task::spawn_blocking(move || probe_source(&s, &f, probe_timeout))
            .await
            .unwrap_or(false);
        if ok {
            live.insert(src.clone());
        }
    }
    elect(&sources, |s| live.contains(s))
}

pub(crate) async fn is_busy(target: &str) -> bool {
    match Command::from(utils::command::new("fuser"))
        .args(["-sm", "--", target])
        .output()
        .await
    {
        Ok(out) => out.status.success(),
        Err(_) => true,
    }
}

pub async fn reconcile_source(
    m: &ManagedMount,
    aggression: RemountAggression,
    probe_timeout: Duration,
) -> (Transition, Vec<String>) {
    let mut errors = Vec::new();
    let sources = ordered_sources(&m.source, m.failover_sources.as_deref());
    let election = elect_live_source(m, probe_timeout).await;
    let current = current_source_for_target(&m.target).await;
    let trans = transition(&sources, current.as_deref(), &election);

    match &trans {
        Transition::Unchanged | Transition::EmptyTarget => {}
        Transition::Mount { .. } | Transition::Degrade { .. } | Transition::FailBack { .. } => {
            let busy = is_busy(&m.target).await;
            match (aggression, busy) {
                (_, false) => {
                    errors.extend(remount_to_elected(&m.target, probe_timeout).await);
                }
                (RemountAggression::Safe, true) => {}
                (RemountAggression::Force, true) => {
                    errors.extend(force_remount_to_elected(&m.target, probe_timeout).await);
                }
            }
        }
    }
    (trans, errors)
}

pub async fn kick(targets: &[String], probe_timeout: Duration) {
    for t in targets {
        let _health = probe(t, probe_timeout).await;
    }
}

async fn remount_to_elected(target: &str, probe_timeout: Duration) -> Vec<String> {
    let targets = vec![target.to_owned()];
    let r = run_privileged(&PrivilegedOp::Unmount {
        targets: targets.clone(),
    })
    .await;
    kick(&targets, probe_timeout).await;
    r.errors
}

async fn force_remount_to_elected(target: &str, probe_timeout: Duration) -> Vec<String> {
    remount_to_elected(target, probe_timeout).await
}

pub async fn force_reload() -> Vec<String> {
    run_privileged(&PrivilegedOp::Reload {
        init: detect_init(),
    })
    .await
    .errors
}

async fn force_and_retrigger(
    target: &str,
    allow_reload: bool,
    health_timeout: Duration,
) -> (bool, Vec<String>) {
    let mut errors = Vec::new();
    let one = |t: &str| vec![t.to_owned()];

    let missing_or_no_entry = matches!(probe(target, health_timeout).await, MountHealth::Missing)
        || target_has_no_mount(target).await;
    if allow_reload && missing_or_no_entry {
        errors.extend(force_reload().await);
        if matches!(probe(target, health_timeout).await, MountHealth::Ok)
            && !target_has_no_mount(target).await
        {
            return (true, errors);
        }
    }

    let r = run_privileged(&PrivilegedOp::Unmount {
        targets: one(target),
    })
    .await;
    errors.extend(r.errors);
    if matches!(probe(target, health_timeout).await, MountHealth::Ok) {
        return (true, errors);
    }

    if allow_reload {
        errors.extend(force_reload().await);
    }
    let recovered = matches!(probe(target, health_timeout).await, MountHealth::Ok);
    (recovered, errors)
}

pub async fn recover(targets: &[String], health_timeout: Duration) -> RecoverOutcome {
    let guard = crate::mount_guard::host_view(
        &crate::mount_guard::host_ledger_path(),
        crate::mount_guard::unix_now(),
    );
    recover_unless_held(&guard, targets, health_timeout).await
}

async fn recover_unless_held(
    guard: &crate::mount_guard::GuardView,
    targets: &[String],
    health_timeout: Duration,
) -> RecoverOutcome {
    let mut out = RecoverOutcome::default();

    for target in targets {
        if let Err(held) = guard.admits(target) {
            out.errors
                .push(format!("recover {target}: held, left untouched: {held}"));
            continue;
        }
        match probe(target, health_timeout).await.recovery_action() {
            RecoveryAction::Leave => out.healthy.push(target.clone()),
            RecoveryAction::Indeterminate => out.errors.push(format!(
                "probe {target}: indeterminate health, left untouched"
            )),
            RecoveryAction::Recover => {
                let (recovered, errs) = force_and_retrigger(target, true, health_timeout).await;
                out.errors.extend(errs);
                if recovered {
                    out.recovered.push(target.clone());
                } else {
                    out.still_stale.push(target.clone());
                }
            }
        }
    }

    out.no_stale_found = out.recovered.is_empty() && out.still_stale.is_empty();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_mode_guard_rejects_escalating_and_lockout_modes() {
        assert!(is_allowed_share_mode(0o777));
        assert!(is_allowed_share_mode(0o775));
        assert!(is_allowed_share_mode(0o755));
        assert!(is_allowed_share_mode(0o700));
        assert!(!is_allowed_share_mode(0o4777));
        assert!(!is_allowed_share_mode(0o2777));
        assert!(!is_allowed_share_mode(0o1777));
        assert!(!is_allowed_share_mode(0o077));
        assert!(!is_allowed_share_mode(0o000));
        assert!(!is_allowed_share_mode(0o477));
    }

    #[cfg(unix)]
    #[test]
    fn share_path_guard_accepts_subtree_rejects_root_traversal_and_escape() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let root_str = root.path().to_str().unwrap();
        let share = root.path().join("data");
        std::fs::create_dir_all(share.join("photos")).unwrap();
        assert!(path_under_share_root(share.to_str().unwrap(), root_str));
        assert!(path_under_share_root(
            share.join("photos").to_str().unwrap(),
            root_str
        ));
        assert!(!path_under_share_root(root_str, root_str));
        let escape = format!("{root_str}/data/../../etc");
        assert!(!path_under_share_root(&escape, root_str));
        let outside = tempfile::tempdir().unwrap();
        let evil = share.join("evil");
        symlink(outside.path(), &evil).unwrap();
        assert!(!path_under_share_root(evil.to_str().unwrap(), root_str));
        assert!(!path_under_share_root(
            share.join("nope").to_str().unwrap(),
            root_str
        ));
    }

    #[cfg(unix)]
    #[test]
    fn set_mode_tree_recurses_but_never_follows_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("f");
        std::fs::write(&file, b"x").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret");
        std::fs::write(&outside_file, b"y").unwrap();
        std::fs::set_permissions(&outside_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&outside_file, sub.join("link")).unwrap();

        let n = set_mode_tree(dir.path().to_str().unwrap(), 0o777, true).unwrap();
        assert!(n >= 3, "root + sub + file all changed");
        for p in [dir.path(), sub.as_path(), file.as_path()] {
            let m = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(m, 0o777, "{p:?} should be 0o777");
        }
        let outside_mode = std::fs::metadata(&outside_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(outside_mode, 0o600, "symlink target must not be chmod'd");
    }

    #[test]
    fn set_mode_tree_non_recursive_touches_only_root() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let n = set_mode_tree(dir.path().to_str().unwrap(), 0o755, false).unwrap();
        assert_eq!(n, 1, "only the root entry changed");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600,
            "child untouched when non-recursive"
        );
    }

    fn mount(name: &str, source: &str, failover: Option<&str>) -> ManagedMount {
        ManagedMount {
            name: name.into(),
            backend: "nfs".into(),
            kind: "network_share".into(),
            source: source.into(),
            failover_sources: failover.map(str::to_owned),
            target: format!("/mnt/{name}"),
            fstype: "nfs4".into(),
            options: Some("_netdev,nofail,x-systemd.automount,vers=4.2,hard,nconnect=4".into()),
            credential: None,
            remount_policy: None,
            routes: utils::route::Routes::default(),
            enabled: true,
        }
    }

    fn entry(mountpoint: &str, fstype: &str, source: &str) -> MountEntry {
        MountEntry {
            source: source.into(),
            mountpoint: mountpoint.into(),
            fstype: fstype.into(),
            options: Vec::new(),
        }
    }

    #[test]
    fn target_absent_when_no_mount_table_entry() {
        let table = vec![
            entry("/mnt/backups", "autofs", "/etc/auto.orca"),
            entry("/mnt/backups", "nfs4", "10.0.0.10:/mnt/user/backups"),
        ];
        assert!(
            target_absent_from_table(&table, "/mnt/data"),
            "bare-dir mountpoint with no table entry must read as absent"
        );
    }

    #[test]
    fn target_present_with_autofs_trigger_only() {
        let table = vec![entry("/mnt/data", "autofs", "/etc/auto.orca")];
        assert!(!target_absent_from_table(&table, "/mnt/data"));
    }

    #[test]
    fn target_present_with_real_mount() {
        let table = vec![entry("/mnt/data", "nfs4", "10.0.0.10:/mnt/user/data")];
        assert!(!target_absent_from_table(&table, "/mnt/data"));
        assert!(!target_absent_from_table(&table, "/mnt/data/"));
    }

    #[test]
    fn map_line_lists_ordered_sources_and_strips_fstab_only_opts() {
        let m = mount(
            "data",
            "primary:/srv/pool/data",
            Some("secondary:/srv/pool/data"),
        );
        assert_eq!(
            map_line(&m),
            "/mnt/data  -fstype=nfs4,vers=4.2,hard,nconnect=4  \
             primary:/srv/pool/data secondary:/srv/pool/data"
        );
    }

    fn elected(pairs: &[(&str, &str)]) -> std::collections::HashMap<String, String> {
        pairs
            .iter()
            .map(|(t, s)| (t.to_string(), s.to_string()))
            .collect()
    }

    #[test]
    fn map_line_for_pins_single_elected_source() {
        let m = mount(
            "data",
            "primary:/srv/pool/data",
            Some("secondary:/srv/pool/data"),
        );
        assert_eq!(
            map_line_for(&m, "secondary:/srv/pool/data"),
            "/mnt/data  -fstype=nfs4,vers=4.2,hard,nconnect=4  secondary:/srv/pool/data"
        );
    }

    #[test]
    fn render_map_elected_writes_only_elected_source() {
        let m = mount("data", "primary:/d", Some("secondary:/d"));
        let map = render_map_elected(&[m], &elected(&[("/mnt/data", "primary:/d")]));
        let body: Vec<&str> = map.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(body.len(), 1);
        assert!(body[0].ends_with("primary:/d"));
        assert!(!body[0].contains("secondary"));
    }

    #[test]
    fn render_map_elected_omits_mounts_with_no_live_source() {
        let up = mount("up", "primary:/u", None);
        let down = mount("down", "primary:/x", None);
        let map = render_map_elected(&[up, down], &elected(&[("/mnt/up", "primary:/u")]));
        let body: Vec<&str> = map.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(body.len(), 1);
        assert!(body[0].starts_with("/mnt/up"));
    }

    #[test]
    fn render_map_elected_empty_is_header_only() {
        let m = mount("x", "primary:/x", None);
        assert_eq!(render_map_elected(&[m], &elected(&[])), HEADER);
    }

    #[test]
    fn merge_master_evicts_duplicate_direct_map_registration() {
        let existing = format!("/net\t-hosts\n/-  {MAP_FILE} --timeout=60\n");
        let out = merge_master(&existing, &[]);
        assert_eq!(out.matches(MAP_FILE).count(), 1);
        assert!(out.contains("/net\t-hosts"));
        assert!(out.contains(BLOCK_BEGIN));
    }

    #[test]
    fn registers_our_map_matches_only_map_registrations() {
        assert!(registers_our_map(&format!("/-  {MAP_FILE} --timeout=60")));
        assert!(registers_our_map(&format!("/-\t{MAP_FILE}")));
        assert!(!registers_our_map("/net\t-hosts"));
        assert!(!registers_our_map(&format!("# /-  {MAP_FILE}")));
        assert!(!registers_our_map(""));
    }

    #[test]
    fn render_map_sorts_enabled_network_shares_and_skips_others() {
        let mut disabled = mount("off", "primary:/o", None);
        disabled.enabled = false;
        let mut disk = mount("disk", "primary:/d", None);
        disk.kind = "disk_storage".into();
        let mounts = vec![
            mount("zeta", "primary:/z", None),
            mount("alpha", "primary:/a", Some("secondary:/a")),
            disabled,
            disk,
        ];
        let rendered = render_map(&mounts);
        let body: Vec<&str> = rendered.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(body.len(), 2);
        assert!(body[0].starts_with("/mnt/alpha"));
        assert!(body[1].starts_with("/mnt/zeta"));
    }

    #[test]
    fn targets_are_arbitrary_direct_map_keys() {
        let mut a = mount("a", "primary:/exports/a", None);
        a.target = "/mnt/data".into();
        let mut b = mount("b", "primary:/exports/b", None);
        b.target = "/mnt/pool/data".into();
        let mut c = mount("c", "primary:/exports/c", None);
        c.target = "/nfs/mnt/data".into();
        let rendered = render_map(&[a, b, c]);
        let keys: Vec<&str> = rendered
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split("  ").next().unwrap())
            .collect();
        assert_eq!(keys, ["/mnt/data", "/mnt/pool/data", "/nfs/mnt/data"]);
    }

    #[test]
    fn ancestor_matching_respects_component_boundaries() {
        assert!(is_ancestor_or_equal("/mnt/pool", "/mnt/pool/data"));
        assert!(is_ancestor_or_equal("/mnt/pool", "/mnt/pool"));
        assert!(is_ancestor_or_equal("/mnt/pool/", "/mnt/pool/data"));
        assert!(!is_ancestor_or_equal("/mnt/poolX", "/mnt/pool/data"));
        assert!(!is_ancestor_or_equal("/mnt/pool", "/mnt/poolside"));
    }

    #[test]
    fn merge_master_takes_over_shadowing_entry_and_preserves_foreign() {
        let existing = "\
/misc\t/etc/autofs/auto.misc
/net\t-hosts
/mnt/pool  /etc/autofs/auto.pool  --timeout=60 --ghost
";
        let out = merge_master(existing, &["/mnt/pool/data".to_owned()]);
        assert!(out.contains("/misc\t/etc/autofs/auto.misc"));
        assert!(out.contains("/net\t-hosts"));
        assert!(
            !out.contains("/etc/autofs/auto.pool"),
            "shadowing entry evicted"
        );
        assert!(out.contains(BLOCK_BEGIN));
        assert!(out.contains(&master_line()));
        assert!(out.contains(BLOCK_END));
    }

    #[test]
    fn merge_master_is_idempotent() {
        let targets = vec!["/mnt/pool/data".to_owned()];
        let once = merge_master("/net\t-hosts\n", &targets);
        let twice = merge_master(&once, &targets);
        assert_eq!(once, twice);
    }

    #[test]
    fn merge_master_replaces_old_block_not_duplicates() {
        let targets = vec!["/mnt/data".to_owned()];
        let first = merge_master("", &targets);
        let again = merge_master(&first, &targets);
        assert_eq!(first, again);
        assert_eq!(again.matches(BLOCK_BEGIN).count(), 1);
    }

    #[test]
    fn retire_master_strips_orca_block_and_preserves_foreign() {
        let targets = vec!["/mnt/data".to_owned()];
        let owned = merge_master("/net\t-hosts\n", &targets);
        assert!(owned.contains(MAP_FILE) && owned.contains(BLOCK_BEGIN));
        let retired = retire_master(&owned);
        assert!(!retired.contains(BLOCK_BEGIN), "orca block gone");
        assert!(!retired.contains(MAP_FILE), "direct map gone");
        assert!(retired.contains("/net"), "foreign line preserved");
    }

    #[test]
    fn retire_master_drops_bare_direct_map_registration_outside_block() {
        let retired = retire_master("/net\t-hosts\n/-  /etc/auto.orca --timeout=0\n");
        assert!(!retired.contains(MAP_FILE), "bare direct map dropped");
        assert!(retired.contains("/net"));
    }

    #[test]
    fn retire_master_is_noop_when_no_orca_ownership() {
        let foreign = "/net\t-hosts\n/misc\t/etc/auto.misc\n";
        assert_eq!(retire_master(foreign), foreign);
    }

    #[test]
    fn retire_master_then_merge_round_trips() {
        let targets = vec!["/mnt/data".to_owned()];
        let owned = merge_master("", &targets);
        let retired = retire_master(&owned);
        assert_eq!(retire_master(&retired), retired, "retire is idempotent");
    }

    #[test]
    fn allowlist_rejects_arbitrary_paths() {
        assert!(is_allowed_write(MAP_FILE));
        assert!(is_allowed_write("/etc/auto.master"));
        assert!(is_allowed_write("/etc/autofs/auto.master"));
        assert!(!is_allowed_write("/etc/passwd"));
        assert!(!is_allowed_write("/etc/auto.master.d/../../shadow"));
    }

    #[test]
    fn privileged_op_roundtrips_json() {
        let op = PrivilegedOp::Apply {
            writes: vec![FileWrite {
                path: MAP_FILE.into(),
                contents: "x".into(),
                mode: None,
            }],
            keep_secret_files: Vec::new(),
            init: AutofsInit::OpenRc,
        };
        let s = serde_json::to_string(&op).unwrap();
        assert_eq!(serde_json::from_str::<PrivilegedOp>(&s).unwrap(), op);
    }

    #[test]
    fn reload_op_roundtrips_json() {
        for init in [AutofsInit::Systemd, AutofsInit::OpenRc] {
            let op = PrivilegedOp::Reload { init };
            let s = serde_json::to_string(&op).unwrap();
            assert_eq!(serde_json::from_str::<PrivilegedOp>(&s).unwrap(), op);
        }
    }

    fn autofs_options_raw(fstype: &str, options: Option<&str>) -> String {
        strip_fstab_only(fstype, &render_backend_options("nfs", fstype, options))
    }

    #[test]
    fn autofs_options_bare_fstype_when_no_options() {
        assert_eq!(autofs_options_raw("nfs4", None), "-fstype=nfs4");
    }

    #[test]
    fn autofs_options_empty_string_options_yields_bare_fstype() {
        assert_eq!(autofs_options_raw("nfs4", Some("")), "-fstype=nfs4");
    }

    #[test]
    fn autofs_options_keeps_real_opts_and_drops_fstab_only() {
        assert_eq!(
            autofs_options_raw(
                "nfs4",
                Some("_netdev,nofail,x-systemd.automount,vers=4.2,hard,nconnect=4,noauto,auto")
            ),
            "-fstype=nfs4,vers=4.2,hard,nconnect=4"
        );
    }

    #[test]
    fn autofs_options_trims_whitespace_around_opts() {
        assert_eq!(
            autofs_options_raw("cifs", Some(" ro , vers=3.0 ")),
            "-fstype=cifs,ro,vers=3.0"
        );
    }

    #[test]
    fn autofs_options_drops_empty_segments_from_double_commas() {
        assert_eq!(
            autofs_options_raw("nfs", Some("ro,,rw")),
            "-fstype=nfs,ro,rw"
        );
    }

    #[test]
    fn autofs_options_drops_comment_option() {
        assert_eq!(
            autofs_options_raw("nfs", Some("comment=x-gvfs-show,ro")),
            "-fstype=nfs,ro"
        );
    }

    #[test]
    fn is_fstab_only_recognizes_systemd_and_fstab_opts() {
        assert!(is_fstab_only("_netdev"));
        assert!(is_fstab_only("nofail"));
        assert!(is_fstab_only("auto"));
        assert!(is_fstab_only("noauto"));
        assert!(is_fstab_only("comment=foo"));
        assert!(is_fstab_only("x-systemd.automount"));
        assert!(is_fstab_only("x-systemd.idle-timeout=60"));
    }

    #[test]
    fn is_fstab_only_passes_real_mount_opts() {
        assert!(!is_fstab_only("vers=4.2"));
        assert!(!is_fstab_only("hard"));
        assert!(!is_fstab_only("nconnect=4"));
        assert!(!is_fstab_only("ro"));
    }

    #[test]
    fn master_line_points_at_map_file_with_timeout() {
        assert_eq!(
            master_line(),
            format!("/-  {MAP_FILE} --timeout={TIMEOUT_SECS}")
        );
    }

    #[test]
    fn master_line_renders_persistent_timeout() {
        assert_eq!(TIMEOUT_SECS, 0);
        assert_eq!(master_line(), format!("/-  {MAP_FILE} --timeout=0"));
    }

    #[test]
    fn master_mountpoint_extracts_first_field() {
        assert_eq!(master_mountpoint("/misc\t/etc/auto.misc"), Some("/misc"));
        assert_eq!(
            master_mountpoint("  /mnt/pool  /etc/auto.pool --ghost"),
            Some("/mnt/pool")
        );
    }

    #[test]
    fn master_mountpoint_none_for_blank_and_comment() {
        assert_eq!(master_mountpoint(""), None);
        assert_eq!(master_mountpoint("   "), None);
        assert_eq!(master_mountpoint("# a comment"), None);
        assert_eq!(master_mountpoint("   # indented comment"), None);
    }

    #[test]
    fn render_map_empty_input_is_header_only() {
        assert_eq!(render_map(&[]), HEADER);
    }

    #[test]
    fn render_map_all_disabled_is_header_only() {
        let mut m = mount("x", "primary:/x", None);
        m.enabled = false;
        assert_eq!(render_map(&[m]), HEADER);
    }

    #[test]
    fn render_map_starts_with_header_and_ends_with_newline() {
        let rendered = render_map(&[mount("a", "primary:/a", None)]);
        assert!(rendered.starts_with(HEADER));
        assert!(rendered.ends_with('\n'));
    }

    #[test]
    fn map_line_joins_multiline_failover_sources() {
        let m = mount(
            "data",
            "primary:/srv/data",
            Some("secondary:/srv/data\ntertiary:/srv/data\n"),
        );
        assert_eq!(
            map_line(&m),
            "/mnt/data  -fstype=nfs4,vers=4.2,hard,nconnect=4  \
             primary:/srv/data secondary:/srv/data tertiary:/srv/data"
        );
    }

    #[test]
    fn map_line_single_source_when_no_failover() {
        let mut m = mount("solo", "primary:/s", None);
        m.options = None;
        assert_eq!(map_line(&m), "/mnt/solo  -fstype=nfs4  primary:/s");
    }

    #[test]
    fn merge_master_empty_input_yields_only_block() {
        let out = merge_master("", &[]);
        assert!(out.starts_with(BLOCK_BEGIN));
        assert!(out.contains(&master_line()));
        assert!(out.trim_end().ends_with(BLOCK_END));
        assert_eq!(out.matches(BLOCK_BEGIN).count(), 1);
    }

    #[test]
    fn merge_master_trims_trailing_blank_foreign_lines() {
        let out = merge_master("/net\t-hosts\n\n\n", &[]);
        assert!(out.contains(&format!("/net\t-hosts\n{BLOCK_BEGIN}")));
    }

    #[test]
    fn merge_master_no_managed_targets_keeps_all_foreign() {
        let existing = "/mnt/pool  /etc/auto.pool\n/misc  /etc/auto.misc\n";
        let out = merge_master(existing, &[]);
        assert!(out.contains("/mnt/pool  /etc/auto.pool"));
        assert!(out.contains("/misc  /etc/auto.misc"));
    }

    #[test]
    fn merge_master_evicts_exact_and_ancestor_shadows_keeps_descendant() {
        let existing = "/mnt  /etc/auto.mnt\n/mnt/pool  /etc/auto.pool\n/mnt/pool/data  /etc/auto.data\n/keep  -hosts\n";
        let out = merge_master(existing, &["/mnt/pool".to_owned()]);
        assert!(!out.contains("/etc/auto.mnt"));
        assert!(!out.contains("/etc/auto.pool"));
        assert!(out.contains("/etc/auto.data"));
        assert!(out.contains("/keep  -hosts"));
    }

    #[test]
    fn unmount_op_roundtrips_json() {
        let op = PrivilegedOp::Unmount {
            targets: vec!["/mnt/a".into(), "/mnt/b".into()],
        };
        let s = serde_json::to_string(&op).unwrap();
        assert!(s.contains("\"op\":\"unmount\""));
        assert_eq!(serde_json::from_str::<PrivilegedOp>(&s).unwrap(), op);
    }

    #[test]
    fn privileged_result_default_is_empty() {
        let r = PrivilegedResult::default();
        assert!(r.changed.is_empty() && r.errors.is_empty() && !r.restarted);
    }

    #[test]
    fn init_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&AutofsInit::Systemd).unwrap(),
            "\"systemd\""
        );
        assert_eq!(
            serde_json::to_string(&AutofsInit::OpenRc).unwrap(),
            "\"open_rc\""
        );
    }

    #[test]
    fn detect_master_file_returns_a_known_path() {
        assert!(matches!(
            detect_master_file(),
            "/etc/autofs/auto.master" | "/etc/auto.master"
        ));
    }

    #[test]
    fn detect_init_returns_a_variant() {
        assert!(matches!(
            detect_init(),
            AutofsInit::Systemd | AutofsInit::OpenRc
        ));
    }

    #[tokio::test]
    async fn write_atomic_creates_parent_and_leaves_no_tmp() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("deep/nested/auto.orca");
        let path = target.to_str().unwrap().to_owned();
        write_atomic(&path, "body\n", None).await.unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "body\n");
        assert!(!Path::new(&format!("{path}.orca.tmp")).exists());
    }

    #[tokio::test]
    async fn write_atomic_overwrites_existing() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("f");
        std::fs::write(&target, "old").unwrap();
        write_atomic(target.to_str().unwrap(), "new", None)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
    }

    #[test]
    fn allowlist_accepts_valid_secret_file_rejects_traversal() {
        use plugin_toolkit::storage::secret_file_path;
        assert!(is_allowed_write(&secret_file_path("/mnt/media")));
        assert!(is_allowed_write(MAP_FILE));
        assert!(!is_allowed_write("/etc/orca/secret-files/../../shadow"));
        assert!(!is_allowed_write("/etc/orca/secret-files/sub/x.secret"));
        assert!(!is_allowed_write("/etc/shadow"));
    }

    #[tokio::test]
    async fn write_atomic_secret_temp_is_never_wider_than_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("mnt_media.secret");
        let path = target.to_str().unwrap();
        std::fs::write(format!("{path}.orca.tmp"), "stale").unwrap();
        std::fs::set_permissions(
            format!("{path}.orca.tmp"),
            std::fs::Permissions::from_mode(0o666),
        )
        .unwrap();
        write_atomic(path, "password=p\n", Some(0o600))
            .await
            .unwrap();
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "password=p\n");
        assert!(!Path::new(&format!("{path}.orca.tmp")).exists());
    }

    #[tokio::test]
    async fn write_atomic_enforces_0600_on_secret_file() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("mnt_media.secret");
        let path = target.to_str().unwrap();
        write_atomic(path, "username=svc\npassword=p\n", Some(0o600))
            .await
            .unwrap();
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "secret-file must be 0600");
        assert!(!Path::new(&format!("{path}.orca.tmp")).exists());
    }

    #[tokio::test]
    async fn reap_removes_orphan_secret_but_keeps_declared_and_foreign() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap().to_owned();
        let kept = tmp.path().join("mnt_keep.secret");
        let orphan = tmp.path().join("mnt_gone.secret");
        let foreign = tmp.path().join("README.txt");
        std::fs::write(&kept, "username=a\npassword=b\n").unwrap();
        std::fs::write(&orphan, "username=x\npassword=y\n").unwrap();
        std::fs::write(&foreign, "not ours").unwrap();

        let keep = [kept.to_str().unwrap().to_owned()];
        let mut res = PrivilegedResult::default();
        reap_orphan_secret_files_in(&dir, &keep, &mut res).await;

        assert!(kept.exists(), "declared secret-file must survive");
        assert!(!orphan.exists(), "orphan secret-file must be reaped");
        assert!(foreign.exists(), "foreign file must be left alone");
        assert!(
            res.errors.is_empty(),
            "clean reap has no errors: {:?}",
            res.errors
        );
    }

    #[tokio::test]
    async fn execute_privileged_refuses_non_allowlisted_path() {
        let op = PrivilegedOp::Apply {
            writes: vec![FileWrite {
                path: "/etc/passwd".into(),
                contents: "x".into(),
                mode: None,
            }],
            keep_secret_files: Vec::new(),
            init: AutofsInit::OpenRc,
        };
        let res = execute_privileged(op).await;
        assert!(res.changed.is_empty());
        assert!(!res.restarted, "no restart when nothing written");
        assert!(
            res.errors
                .iter()
                .any(|e| e.contains("refused non-allowlisted"))
        );
    }

    #[test]
    fn managed_targets_keeps_only_enabled_network_shares() {
        let mut disabled = mount("off", "primary:/o", None);
        disabled.enabled = false;
        let mut disk = mount("disk", "primary:/d", None);
        disk.kind = "disk_storage".into();
        let mounts = vec![
            mount("alpha", "primary:/a", None),
            mount("beta", "primary:/b", None),
            disabled,
            disk,
        ];
        let targets = managed_targets(&mounts);
        assert_eq!(targets, vec!["/mnt/alpha", "/mnt/beta"]);
    }

    #[test]
    fn managed_targets_empty_when_nothing_enabled_network() {
        let mut disk = mount("disk", "primary:/d", None);
        disk.kind = "disk_storage".into();
        assert!(managed_targets(&[disk]).is_empty());
    }

    #[test]
    fn render_backend_options_unregistered_none_is_empty() {
        assert_eq!(render_backend_options("no_such_backend", "nfs4", None), "");
    }

    #[test]
    fn render_backend_options_unregistered_renders_raw_verbatim() {
        assert_eq!(
            render_backend_options("no_such_backend", "nfs4", Some("ro,vers=4.2")),
            "ro,vers=4.2"
        );
    }

    #[test]
    fn strip_fstab_only_all_fstab_opts_leaves_bare_fstype() {
        assert_eq!(
            strip_fstab_only("nfs4", "_netdev,nofail,x-systemd.automount,auto,noauto"),
            "-fstype=nfs4"
        );
    }

    #[test]
    fn strip_fstab_only_empty_rendered_is_bare_fstype() {
        assert_eq!(strip_fstab_only("cifs", ""), "-fstype=cifs");
    }

    #[test]
    fn net_fstypes_is_sorted_deduped_and_stable() {
        let a = net_fstypes();
        assert_eq!(a, net_fstypes());
        let mut sorted = a.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(a, sorted);
    }

    #[test]
    fn is_ancestor_or_equal_trailing_slash_on_target() {
        assert!(is_ancestor_or_equal("/mnt/pool", "/mnt/pool/"));
        assert!(is_ancestor_or_equal("/mnt/pool/", "/mnt/pool/"));
    }

    #[test]
    fn is_ancestor_or_equal_deeply_nested_descendant() {
        assert!(is_ancestor_or_equal("/mnt/pool", "/mnt/pool/a/b/c"));
        assert!(!is_ancestor_or_equal("/mnt/pool/a", "/mnt/pool/ab/c"));
    }

    #[test]
    fn map_line_for_no_options_is_bare_fstype() {
        let mut m = mount("solo", "primary:/s", Some("secondary:/s"));
        m.options = None;
        assert_eq!(
            map_line_for(&m, "primary:/s"),
            "/mnt/solo  -fstype=nfs4  primary:/s"
        );
    }

    #[test]
    fn render_map_elected_sorts_by_target() {
        let zeta = mount("zeta", "primary:/z", None);
        let alpha = mount("alpha", "primary:/a", None);
        let map = render_map_elected(
            &[zeta, alpha],
            &elected(&[("/mnt/zeta", "primary:/z"), ("/mnt/alpha", "primary:/a")]),
        );
        let body: Vec<&str> = map.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(body.len(), 2);
        assert!(body[0].starts_with("/mnt/alpha"));
        assert!(body[1].starts_with("/mnt/zeta"));
    }

    #[test]
    fn render_map_elected_skips_disabled_and_non_network() {
        let mut disabled = mount("off", "primary:/o", None);
        disabled.enabled = false;
        let mut disk = mount("disk", "primary:/d", None);
        disk.kind = "disk_storage".into();
        let map = render_map_elected(
            &[disabled, disk],
            &elected(&[("/mnt/off", "primary:/o"), ("/mnt/disk", "primary:/d")]),
        );
        assert_eq!(map, HEADER);
    }

    #[test]
    fn merge_master_drops_stale_orca_block_content() {
        let existing = format!(
            "/net\t-hosts\n{BLOCK_BEGIN}\n/-  {MAP_FILE} --timeout=999\nstale junk\n{BLOCK_END}\n"
        );
        let out = merge_master(&existing, &[]);
        assert!(!out.contains("stale junk"), "stale block content dropped");
        assert!(!out.contains("--timeout=999"), "stale registration dropped");
        assert_eq!(out.matches(BLOCK_BEGIN).count(), 1);
        assert_eq!(out.matches(MAP_FILE).count(), 1);
        assert!(out.contains("/net\t-hosts"));
    }

    #[test]
    fn retire_master_trims_trailing_blank_lines() {
        let retired = retire_master("/net\t-hosts\n\n\n");
        assert_eq!(retired, "/net\t-hosts\n");
    }

    #[test]
    fn retire_master_empty_input_is_empty() {
        assert_eq!(retire_master(""), "");
    }

    #[tokio::test]
    async fn apply_op_empty_writes_is_clean_noop() {
        let op = PrivilegedOp::Apply {
            writes: Vec::new(),
            keep_secret_files: Vec::new(),
            init: AutofsInit::OpenRc,
        };
        let out = apply_op(op).await;
        assert!(out.changed.is_empty());
        assert!(!out.reloaded);
        assert!(out.errors.is_empty());
    }

    #[test]
    fn apply_outcome_default_is_empty() {
        let o = ApplyOutcome::default();
        assert!(o.changed.is_empty() && !o.reloaded && o.errors.is_empty());
    }

    #[test]
    fn recover_outcome_default_is_empty() {
        let o = RecoverOutcome::default();
        assert!(o.recovered.is_empty());
        assert!(o.still_stale.is_empty());
        assert!(o.healthy.is_empty());
        assert!(o.errors.is_empty());
        assert!(!o.no_stale_found);
    }

    #[test]
    fn file_write_omits_none_mode_and_emits_some_mode() {
        let none = FileWrite {
            path: MAP_FILE.into(),
            contents: "x".into(),
            mode: None,
        };
        let s = serde_json::to_string(&none).unwrap();
        assert!(!s.contains("mode"), "None mode must be skipped: {s}");
        assert_eq!(serde_json::from_str::<FileWrite>(&s).unwrap(), none);

        let some = FileWrite {
            path: MAP_FILE.into(),
            contents: "x".into(),
            mode: Some(0o600),
        };
        let s = serde_json::to_string(&some).unwrap();
        assert!(s.contains("\"mode\":384"), "0o600 == 384: {s}");
        assert_eq!(serde_json::from_str::<FileWrite>(&s).unwrap(), some);
    }

    #[test]
    fn apply_op_deserializes_without_keep_secret_files() {
        let json = format!(
            "{{\"op\":\"apply\",\"writes\":[{{\"path\":\"{MAP_FILE}\",\"contents\":\"x\"}}],\"init\":\"systemd\"}}"
        );
        let op: PrivilegedOp = serde_json::from_str(&json).unwrap();
        match op {
            PrivilegedOp::Apply {
                writes,
                keep_secret_files,
                init,
            } => {
                assert_eq!(writes.len(), 1);
                assert!(keep_secret_files.is_empty(), "defaulted to empty");
                assert_eq!(init, AutofsInit::Systemd);
            }
            other @ (PrivilegedOp::Unmount { .. }
            | PrivilegedOp::Mount { .. }
            | PrivilegedOp::Reload { .. }
            | PrivilegedOp::SecretFiles { .. }
            | PrivilegedOp::SetShareMode { .. }
            | PrivilegedOp::SetShareOwner { .. }
            | PrivilegedOp::LogSurvey { .. }
            | PrivilegedOp::LogRepair { .. }) => panic!("expected Apply, got {other:?}"),
        }
    }

    #[test]
    fn mount_op_roundtrips_json_with_defaulted_keep_set() {
        let op = PrivilegedOp::Mount {
            mounts: vec![crate::mount_exec::MountReq {
                source: "primary:/srv/data".into(),
                target: "/mnt/data".into(),
                fstype: "nfs4".into(),
                options: "vers=4.2,hard".into(),
                secret_file: None,
            }],
            keep_secret_files: Vec::new(),
        };
        let s = serde_json::to_string(&op).unwrap();
        assert!(s.contains("\"op\":\"mount\""));
        assert_eq!(serde_json::from_str::<PrivilegedOp>(&s).unwrap(), op);
    }

    #[tokio::test]
    async fn reap_orphan_secret_files_in_absent_dir_is_noop() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("does/not/exist");
        let mut res = PrivilegedResult::default();
        reap_orphan_secret_files_in(missing.to_str().unwrap(), &[], &mut res).await;
        assert!(res.errors.is_empty(), "absent dir yields no errors");
    }

    #[test]
    fn target_absent_from_table_empty_table_is_absent() {
        assert!(target_absent_from_table(&[], "/mnt/data"));
    }

    #[test]
    fn init_deserializes_snake_case() {
        assert_eq!(
            serde_json::from_str::<AutofsInit>("\"systemd\"").unwrap(),
            AutofsInit::Systemd
        );
        assert_eq!(
            serde_json::from_str::<AutofsInit>("\"open_rc\"").unwrap(),
            AutofsInit::OpenRc
        );
        assert!(serde_json::from_str::<AutofsInit>("\"openrc\"").is_err());
    }

    #[test]
    fn privileged_result_roundtrips_with_errors_and_changes() {
        let r = PrivilegedResult {
            changed: vec!["/mnt/a".into(), "/mnt/b".into()],
            restarted: true,
            errors: vec!["mount /mnt/c: boom".into()],
            deferred: vec!["/mnt/d".into()],
            ..PrivilegedResult::default()
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"restarted\":true"));
        assert!(s.contains("boom"));
        let back: PrivilegedResult = serde_json::from_str(&s).unwrap();
        assert_eq!(back.changed, r.changed);
        assert_eq!(back.errors, r.errors);
        assert_eq!(back.deferred, r.deferred);
        assert!(back.restarted);
        let older: PrivilegedResult =
            serde_json::from_str(r#"{"changed":[],"restarted":false,"errors":[]}"#).unwrap();
        assert!(older.deferred.is_empty());
    }

    #[test]
    fn mount_op_roundtrips_with_secret_file_and_keep_set() {
        let op = PrivilegedOp::Mount {
            mounts: vec![crate::mount_exec::MountReq {
                source: "//host/share".into(),
                target: "/mnt/media".into(),
                fstype: "cifs".into(),
                options: "rw,vers=3.0".into(),
                secret_file: Some(crate::mount_exec::SecretFile {
                    path: "/etc/orca/secret-files/mnt_media.secret".into(),
                    contents: "username=svc\npassword=p\n".into(),
                }),
            }],
            keep_secret_files: vec!["/etc/orca/secret-files/mnt_media.secret".into()],
        };
        let s = serde_json::to_string(&op).unwrap();
        assert!(s.contains("\"op\":\"mount\""));
        assert_eq!(serde_json::from_str::<PrivilegedOp>(&s).unwrap(), op);
    }

    #[test]
    fn apply_op_serializes_keep_secret_files_when_present() {
        let op = PrivilegedOp::Apply {
            writes: Vec::new(),
            keep_secret_files: vec!["/etc/orca/secret-files/mnt_x.secret".into()],
            init: AutofsInit::Systemd,
        };
        let s = serde_json::to_string(&op).unwrap();
        assert!(s.contains("mnt_x.secret"));
        assert_eq!(serde_json::from_str::<PrivilegedOp>(&s).unwrap(), op);
    }

    #[tokio::test]
    async fn reap_legacy_secret_file_dir_absent_is_clean() {
        let mut res = PrivilegedResult::default();
        reap_legacy_secret_file_dir(&mut res).await;
        assert!(
            res.errors.is_empty(),
            "absent legacy dir yields no error: {:?}",
            res.errors
        );
    }

    #[tokio::test]
    async fn held_targets_are_never_recovered() {
        let tmp = tempfile::tempdir().unwrap();
        let wedged = tmp.path().join("wedged").to_str().unwrap().to_owned();
        let healthy = tmp.path().to_str().unwrap().to_owned();
        let guard = crate::mount_guard::GuardView {
            wedged: [(
                crate::mount_guard::norm_path(&wedged),
                vec![crate::mount_guard::StuckChild {
                    pid: 9,
                    state: Some('D'),
                }],
            )]
            .into(),
            ..crate::mount_guard::GuardView::default()
        };
        let out = recover_unless_held(
            &guard,
            &[wedged.clone(), healthy.clone()],
            Duration::from_secs(1),
        )
        .await;
        assert_eq!(out.healthy, [healthy]);
        assert!(out.recovered.is_empty() && out.still_stale.is_empty());
        assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
        assert!(out.errors[0].contains("held, left untouched: wedged"));
    }

    fn mount_req(target: &str) -> crate::mount_exec::MountReq {
        crate::mount_exec::MountReq {
            source: "//host/share".into(),
            target: target.to_owned(),
            fstype: "cifs".into(),
            options: String::new(),
            secret_file: None,
        }
    }

    #[tokio::test]
    async fn mounts_past_the_apply_budget_are_deferred_not_failed() {
        let tmp = tempfile::tempdir().unwrap();
        let runner = crate::mount_exec::MountRunner::rig(tmp.path());
        let res = mount_all(
            &Ok(runner),
            &[mount_req("/mnt/a"), mount_req("/mnt/b")],
            Duration::ZERO,
        )
        .await;
        assert_eq!(res.deferred, ["/mnt/a", "/mnt/b"]);
        assert!(res.errors.is_empty() && res.changed.is_empty());
        let refused = mount_all(
            &Err("no runner".to_owned()),
            &[mount_req("/mnt/a")],
            MOUNT_BUDGET,
        )
        .await;
        assert!(refused.deferred.is_empty());
        assert_eq!(
            refused.errors,
            ["mount /mnt/a from //host/share: no runner"]
        );
    }

    #[tokio::test]
    async fn target_has_no_mount_true_for_bogus_path() {
        assert!(target_has_no_mount("/orca/definitely/not/mounted/xyz").await);
    }

    #[tokio::test]
    async fn current_source_for_target_none_for_bogus_path() {
        assert!(
            current_source_for_target("/orca/definitely/not/mounted/xyz")
                .await
                .is_none()
        );
    }

    #[test]
    fn recover_outcome_clone_preserves_fields() {
        let o = RecoverOutcome {
            recovered: vec!["/mnt/a".into()],
            still_stale: vec!["/mnt/b".into()],
            healthy: vec!["/mnt/c".into()],
            errors: vec!["e".into()],
            no_stale_found: false,
        };
        let c = o.clone();
        assert_eq!(c.recovered, o.recovered);
        assert_eq!(c.still_stale, o.still_stale);
        assert_eq!(c.healthy, o.healthy);
        assert_eq!(c.errors, o.errors);
    }

    #[tokio::test]
    async fn reap_absent_dir_is_noop() {
        let mut res = PrivilegedResult::default();
        reap_orphan_secret_files_in("/no/such/orca/reap/dir", &[], &mut res).await;
        assert!(res.errors.is_empty());
    }

    #[tokio::test]
    async fn reap_removes_orphan_secret_file_keeps_foreign_and_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap().to_owned();

        let orphan = tmp.path().join("mnt_data.secret");
        std::fs::write(&orphan, b"secret").unwrap();
        let kept = tmp.path().join("mnt_media.secret");
        std::fs::write(&kept, b"secret").unwrap();
        let foreign = tmp.path().join("notes.txt");
        std::fs::write(&foreign, b"hello").unwrap();

        let keep = vec![kept.to_str().unwrap().to_owned()];
        let mut res = PrivilegedResult::default();
        reap_orphan_secret_files_in(&dir, &keep, &mut res).await;

        assert!(!orphan.exists(), "orphan secret-file must be reaped");
        assert!(kept.exists(), "kept secret-file must survive");
        assert!(foreign.exists(), "foreign file must never be touched");
        assert!(res.errors.is_empty(), "no errors on a clean reap: {res:?}");
    }

    #[tokio::test]
    async fn execute_privileged_unmount_records_error_for_unmounted_target() {
        let op = PrivilegedOp::Unmount {
            targets: vec!["/orca/definitely/not/mounted/xyz".into()],
        };
        let res = execute_privileged(op).await;
        assert!(res.changed.is_empty(), "nothing was actually released");
        assert!(!res.restarted, "Unmount never restarts autofs");
        assert_eq!(res.errors.len(), 1, "one release error collected: {res:?}");
        assert!(res.errors[0].contains("release /orca/definitely/not/mounted/xyz"));
    }

    #[tokio::test]
    async fn execute_privileged_mount_records_secret_file_refusal() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("media").to_str().unwrap().to_owned();
        let op = PrivilegedOp::Mount {
            mounts: vec![crate::mount_exec::MountReq {
                source: "//host/share".into(),
                target,
                fstype: "cifs".into(),
                options: "rw".into(),
                secret_file: Some(crate::mount_exec::SecretFile {
                    path: "/etc/orca/secret-files/../../shadow".into(),
                    contents: "username=x\npassword=y\n".into(),
                }),
            }],
            keep_secret_files: Vec::new(),
        };
        let res = execute_privileged(op).await;
        assert!(res.changed.is_empty(), "no mount succeeded");
        assert_eq!(res.errors.len(), 1, "one mount error: {res:?}");
        assert!(
            res.errors[0].contains("non-allowlisted secret-file path"),
            "refusal surfaced: {:?}",
            res.errors
        );
    }

    #[tokio::test]
    async fn execute_privileged_reload_reports_restart_or_error() {
        let res = execute_privileged(PrivilegedOp::Reload {
            init: AutofsInit::Systemd,
        })
        .await;
        assert!(res.changed.is_empty(), "Reload writes nothing");
        assert!(
            res.restarted ^ !res.errors.is_empty(),
            "exactly one of restarted / errored: {res:?}"
        );
        if !res.restarted {
            assert!(res.errors[0].contains("reload autofs"));
        }
    }

    #[tokio::test]
    async fn elect_live_source_empty_when_all_sources_down() {
        let m = mount("down", "192.0.2.1:/srv/x", None);
        let election = elect_live_source(&m, Duration::from_millis(150)).await;
        assert_eq!(election, Election::Empty);
    }

    #[tokio::test]
    async fn probe_stale_flags_all_unmounted_targets() {
        let targets = vec![
            "/orca/not/mounted/a".to_owned(),
            "/orca/not/mounted/b".to_owned(),
        ];
        let stale = probe_stale(&targets, Duration::from_millis(150)).await;
        assert_eq!(stale, targets, "both unmounted targets need recovery");
    }

    #[tokio::test]
    async fn probe_returns_health_for_bogus_path() {
        let h = probe("/orca/not/mounted/probe", Duration::from_millis(150)).await;
        assert_ne!(h, MountHealth::Ok, "unmounted path must not probe healthy");
    }

    #[tokio::test]
    async fn recover_empty_targets_finds_no_stale() {
        let out = recover(&[], Duration::from_millis(150)).await;
        assert!(out.recovered.is_empty());
        assert!(out.still_stale.is_empty());
        assert!(out.healthy.is_empty());
        assert!(out.errors.is_empty());
        assert!(
            out.no_stale_found,
            "an empty sweep reports no stale mounts found"
        );
    }

    #[tokio::test]
    async fn recover_healthy_target_is_classified_healthy_not_recovered() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().to_str().unwrap().to_owned();
        let out = recover(std::slice::from_ref(&target), Duration::from_millis(500)).await;
        assert_eq!(out.healthy, vec![target], "existing dir is healthy");
        assert!(
            out.recovered.is_empty(),
            "a healthy target is never recovered"
        );
        assert!(out.still_stale.is_empty());
        assert!(
            out.errors.is_empty(),
            "healthy sweep records no errors: {out:?}"
        );
        assert!(
            out.no_stale_found,
            "no recovered and no still-stale => no stale found"
        );
    }

    #[tokio::test]
    async fn plan_empty_mounts_is_apply_with_empty_keep_set_and_concrete_init() {
        let op = plan(&[]).await;
        match op {
            PrivilegedOp::Apply {
                keep_secret_files,
                init,
                ..
            } => {
                assert!(
                    keep_secret_files.is_empty(),
                    "the autofs apply path never reaps secret-files"
                );
                assert!(matches!(init, AutofsInit::Systemd | AutofsInit::OpenRc));
            }
            other @ (PrivilegedOp::Unmount { .. }
            | PrivilegedOp::Mount { .. }
            | PrivilegedOp::Reload { .. }
            | PrivilegedOp::SecretFiles { .. }
            | PrivilegedOp::SetShareMode { .. }
            | PrivilegedOp::SetShareOwner { .. }
            | PrivilegedOp::LogSurvey { .. }
            | PrivilegedOp::LogRepair { .. }) => panic!("expected Apply, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn plan_network_mount_is_apply_and_delegates_map_body_to_render_map() {
        let m = mount("data", "primary:/srv/data", Some("secondary:/srv/data"));
        let op = plan(std::slice::from_ref(&m)).await;
        match op {
            PrivilegedOp::Apply {
                writes,
                keep_secret_files,
                init,
            } => {
                assert!(keep_secret_files.is_empty());
                assert!(matches!(init, AutofsInit::Systemd | AutofsInit::OpenRc));
                assert!(
                    writes.iter().all(|w| is_allowed_write(&w.path)),
                    "plan only proposes allowlisted writes: {:?}",
                    writes.iter().map(|w| &w.path).collect::<Vec<_>>()
                );
                if let Some(w) = writes.iter().find(|w| w.path == MAP_FILE) {
                    assert_eq!(w.contents, render_map(std::slice::from_ref(&m)));
                    assert!(w.contents.contains("/mnt/data  -fstype=nfs4"));
                    assert!(w.contents.contains("primary:/srv/data secondary:/srv/data"));
                    assert!(w.mode.is_none(), "map file carries no explicit mode");
                }
            }
            other @ (PrivilegedOp::Unmount { .. }
            | PrivilegedOp::Mount { .. }
            | PrivilegedOp::Reload { .. }
            | PrivilegedOp::SecretFiles { .. }
            | PrivilegedOp::SetShareMode { .. }
            | PrivilegedOp::SetShareOwner { .. }
            | PrivilegedOp::LogSurvey { .. }
            | PrivilegedOp::LogRepair { .. }) => panic!("expected Apply, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn run_privileged_never_reaches_real_sudo_in_tests() {
        let r = run_privileged(&PrivilegedOp::Unmount {
            targets: vec!["/orca/not/mounted/xyz".into()],
        })
        .await;
        assert_eq!(r.errors.len(), 1, "{r:?}");
        assert!(
            r.errors[0].contains("refused in test builds"),
            "{:?}",
            r.errors
        );
        assert!(!r.restarted);
        assert!(r.changed.is_empty());
    }

    #[tokio::test]
    async fn run_privileged_sends_the_op_to_the_storage_apply_helper() {
        use utils::privileged::testing::{Recorder, with_exec};
        let rec = Recorder::new(utils::privileged::PrivilegedOutput {
            success: true,
            stdout: br#"{"changed":[],"restarted":true,"errors":[]}"#.to_vec(),
            ..Default::default()
        });
        let op = PrivilegedOp::Unmount {
            targets: vec!["/orca/x".into()],
        };
        let r = with_exec(std::sync::Arc::<Recorder>::clone(&rec), run_privileged(&op)).await;
        assert!(r.restarted, "{r:?}");
        let calls = rec.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].argv[1..], ["admin", "storage-apply"]);
        assert_eq!(calls[0].stdin, serde_json::to_vec(&op).unwrap());
    }

    #[tokio::test]
    async fn run_privileged_surfaces_a_helper_failure() {
        use utils::privileged::testing::{Recorder, with_exec};
        let rec = Recorder::new(utils::privileged::PrivilegedOutput {
            success: false,
            status: "exit status: 1".into(),
            stderr: b"sudo: a password is required".to_vec(),
            ..Default::default()
        });
        let r = with_exec(
            rec,
            run_privileged(&PrivilegedOp::Unmount {
                targets: vec!["/orca/x".into()],
            }),
        )
        .await;
        assert!(r.errors[0].contains("a password is required"), "{r:?}");
        assert!(!r.restarted);
    }

    #[tokio::test]
    async fn force_reload_surfaces_helper_errors_without_a_grant() {
        let errors = force_reload().await;
        assert!(!errors.is_empty(), "{errors:?}");
    }

    #[tokio::test]
    async fn force_and_retrigger_missing_target_never_recovers() {
        let (recovered, errors) =
            force_and_retrigger("/orca/not/mounted/xyz", true, Duration::from_millis(150)).await;
        assert!(!recovered, "an unmountable path can never be recovered");
        assert!(
            !errors.is_empty(),
            "the failed privileged escalations are collected: {errors:?}"
        );
    }

    #[tokio::test]
    async fn recover_missing_target_is_still_stale_not_healthy() {
        let target = "/orca/not/mounted/xyz".to_owned();
        let out = recover(std::slice::from_ref(&target), Duration::from_millis(150)).await;
        assert!(out.healthy.is_empty(), "a missing target is not healthy");
        assert!(
            out.recovered.is_empty(),
            "an unmountable target is never recovered"
        );
        assert_eq!(
            out.still_stale,
            vec![target],
            "the missing target is reported still-stale: {out:?}"
        );
        assert!(
            !out.no_stale_found,
            "a still-stale target means stale was found"
        );
    }

    #[tokio::test]
    async fn reconcile_source_all_down_force_policy_is_empty_target() {
        let m = mount("down", "192.0.2.1:/srv/x", Some("192.0.2.2:/srv/x"));
        let (trans, errors) =
            reconcile_source(&m, RemountAggression::Force, Duration::from_millis(150)).await;
        assert_eq!(trans, Transition::EmptyTarget);
        assert!(
            errors.is_empty(),
            "EmptyTarget attempts no remount: {errors:?}"
        );
    }

    #[tokio::test]
    async fn reconcile_source_all_down_is_empty_target_with_no_errors() {
        let m = mount("down", "192.0.2.1:/srv/x", Some("192.0.2.2:/srv/x"));
        let (trans, errors) =
            reconcile_source(&m, RemountAggression::Safe, Duration::from_millis(150)).await;
        assert_eq!(trans, Transition::EmptyTarget);
        assert!(
            errors.is_empty(),
            "EmptyTarget performs no remount, so no errors: {errors:?}"
        );
    }

    #[test]
    fn a_repair_never_chowns_a_share_to_root() {
        assert!(!is_allowed_share_owner(0, 0));
        assert!(!is_allowed_share_owner(0, 100));
        assert!(!is_allowed_share_owner(34, 0));
    }

    #[test]
    fn real_service_owners_are_allowed() {
        assert!(is_allowed_share_owner(34, 34));
        assert!(is_allowed_share_owner(99, 100));
    }

    #[test]
    fn owner_repair_refuses_a_path_outside_a_managed_share() {
        assert!(!is_allowed_share_path("/etc"));
        assert!(!is_allowed_share_path("/mnt/user"));
    }
}

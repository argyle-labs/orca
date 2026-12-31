use anyhow::{Context, Result};
use contract::config::{APP_NAME, APP_PKI_DIR, APP_STATE_DIR};
use std::path::{Path, PathBuf};

const COMMIT_MSG_GUARD: &str = include_str!("templates/commit_msg_block_coauthor.sh");

const PRE_PUSH_GATE: &str = include_str!("templates/pre_push_ci_gate.sh");

#[derive::orca_struct(verbatim, no_clone)]
pub struct InstallReport {
    pub done: Vec<String>,
    pub skipped: Vec<String>,
    pub errors: Vec<String>,
}

impl InstallReport {
    pub(crate) const fn new() -> Self {
        Self {
            done: vec![],
            skipped: vec![],
            errors: vec![],
        }
    }

    pub(crate) fn ok(&mut self, msg: impl Into<String>) {
        self.done.push(msg.into());
    }

    pub(crate) fn skip(&mut self, msg: impl Into<String>) {
        self.skipped.push(msg.into());
    }

    pub(crate) fn err(&mut self, msg: impl Into<String>) {
        self.errors.push(msg.into());
    }

    pub fn print(&self) {
        for s in &self.done {
            crate::console::say!("  ✓ {s}");
        }
        for s in &self.skipped {
            crate::console::say!("  - {s}");
        }
        for s in &self.errors {
            crate::console::say!("  ✗ {s}");
        }
    }

    #[must_use]
    pub const fn success(&self) -> bool {
        self.errors.is_empty()
    }
}

#[derive(Debug, Clone, Default)]
pub struct InstallEnv {
    pub home: Option<PathBuf>,
    pub path: Option<std::ffi::OsString>,
    pub token: Option<utils::secret::Secret<String>>,
    pub daemon_url: String,
}

impl InstallEnv {
    #[must_use]
    pub fn from_env(env: &contract::config::OrcaEnv) -> Self {
        Self {
            home: env.home.clone(),
            path: env.path.clone(),
            token: env.token.clone(),
            daemon_url: dispatch::cli::local_daemon_url(env),
        }
    }

    pub(crate) fn home_dir(&self) -> Result<PathBuf> {
        self.home.clone().context("cannot determine home directory")
    }

    fn command(&self, program: &str) -> std::process::Command {
        let mut cmd = utils::command::new(program);
        if let Some(path) = &self.path {
            cmd.env("PATH", path);
        }
        cmd
    }
}

#[must_use]
pub fn cmd_install_report(env: &contract::config::OrcaEnv) -> InstallReport {
    install_report(&InstallEnv::from_env(env))
}

fn install_report(env: &InstallEnv) -> InstallReport {
    let home = match env.home_dir() {
        Ok(h) => h,
        Err(e) => {
            let mut r = InstallReport::new();
            r.err(format!("cannot determine home directory: {e}"));
            return r;
        }
    };
    let mut report = InstallReport::new();
    step_install_binary(&home, &mut report);
    step_reap_stale_mcp_serve(&home, &mut report);
    step_vault_dirs(&home, &mut report);
    step_config_docs(&home, &mut report);
    step_pki_init(&home, &mut report);
    step_cli_client_cert(env, &home, &mut report);
    step_git_hooks(env, &mut report);
    step_global_commit_guard(env, &home, &mut report);
    crate::agent_hosts::materialize_all(env, &home, &mut report);
    report
}

#[must_use]
pub fn cmd_uninstall_report(env: &contract::config::OrcaEnv) -> InstallReport {
    uninstall_report(&InstallEnv::from_env(env))
}

fn uninstall_report(env: &InstallEnv) -> InstallReport {
    let home = match env.home_dir() {
        Ok(h) => h,
        Err(e) => {
            let mut r = InstallReport::new();
            r.err(format!("cannot determine home directory: {e}"));
            return r;
        }
    };
    let mut report = InstallReport::new();
    crate::agent_hosts::remove_all(env, &home, &mut report);
    step_remove_binary(&home, &mut report);
    report
}

fn step_install_binary(home: &Path, report: &mut InstallReport) {
    let dest = install_bin_path(home);
    let src = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            report.err(format!("binary: cannot resolve current exe: {e}"));
            return;
        }
    };

    if dest == src {
        report.skip(format!("binary: already at {}", dest.display()));
        return;
    }

    let Some(bin_dir) = dest.parent() else {
        report.err(format!("binary: {} has no parent dir", dest.display()));
        return;
    };
    if let Err(e) = std::fs::create_dir_all(bin_dir) {
        report.err(format!("binary: cannot create ~/.local/bin: {e}"));
        return;
    }

    if is_symlink(&dest) {
        if let Err(e) = std::fs::remove_file(&dest) {
            report.err(format!(
                "binary: cannot replace symlink at {}: {e}",
                dest.display()
            ));
            return;
        }
        report.ok(format!(
            "binary: removed stale symlink at {}",
            dest.display()
        ));
    }

    match std::fs::copy(&src, &dest) {
        Ok(_) => {
            set_executable(&dest);
            report.ok(format!("binary: installed to {}", dest.display()));
        }
        Err(e) => report.err(format!("binary: copy failed: {e}")),
    }
}

fn step_reap_stale_mcp_serve(home: &Path, report: &mut InstallReport) {
    let dest = install_bin_path(home);
    let boundary = if let Ok(mtime) = std::fs::metadata(&dest).and_then(|m| m.modified()) {
        if let Ok(since) = mtime.duration_since(std::time::UNIX_EPOCH) {
            since.as_secs()
        } else {
            report.skip("reap: installed binary mtime precedes the epoch; skipped");
            return;
        }
    } else {
        report.skip(format!(
            "reap: no installed binary at {} yet",
            dest.display()
        ));
        return;
    };

    let outcome = crate::sysadmin::reap_stale_mcp_serve(boundary);
    if outcome.killed.is_empty() {
        report.skip(format!(
            "reap: no stale mcp-serve ({} current spared)",
            outcome.spared
        ));
    } else {
        let pids = outcome
            .killed
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        report.ok(format!(
            "reap: signalled {} stale mcp-serve [{pids}] ({} current spared)",
            outcome.killed.len(),
            outcome.spared
        ));
    }
}

fn step_vault_dirs(home: &Path, report: &mut InstallReport) {
    let vault = home.join(APP_STATE_DIR);
    let dirs = [vault.join("memory"), vault.join("logs/sessions")];
    for dir in &dirs {
        match std::fs::create_dir_all(dir) {
            Ok(()) => report.ok(format!("vault dir: {}", dir.display())),
            Err(e) => report.err(format!("vault dir {}: {e}", dir.display())),
        }
    }
}

fn step_config_docs(home: &Path, report: &mut InstallReport) {
    let vault = home.join(APP_STATE_DIR);
    if let Err(e) = std::fs::create_dir_all(&vault) {
        report.err(format!(
            "config docs: mkdir {} failed: {e}",
            vault.display()
        ));
        return;
    }
    for filename in contract::config::docs::list_filenames() {
        let Some(contents) = contract::config::docs::get(&filename) else {
            report.err(format!("config docs: {filename} vanished from embed"));
            continue;
        };
        let dest = vault.join(&filename);
        match std::fs::write(&dest, contents) {
            Ok(()) => report.ok(format!("config doc: {}", dest.display())),
            Err(e) => report.err(format!("config doc {}: {e}", dest.display())),
        }
    }
}

fn step_pki_init(home: &Path, report: &mut InstallReport) {
    let pki_dir = home.join(APP_STATE_DIR).join(APP_PKI_DIR);
    let already = pki::ca_cert_path(&pki_dir).exists() && pki::server_cert_path(&pki_dir).exists();
    match pki::init(&pki_dir) {
        Ok(()) if already => {
            report.skip(format!("pki: already initialized at {}", pki_dir.display()));
        }
        Ok(()) => report.ok(format!("pki: initialized at {}", pki_dir.display())),
        Err(e) => report.err(format!("pki: init failed: {e}")),
    }
}

fn step_cli_client_cert(env: &InstallEnv, home: &Path, report: &mut InstallReport) {
    let pki_dir = home.join(APP_STATE_DIR).join(APP_PKI_DIR);
    if pki::cli_client_cert_path(&pki_dir).exists() && pki::cli_client_key_path(&pki_dir).exists() {
        report.skip(format!(
            "pki/cli: client cert already present at {}",
            pki::cli_client_cert_path(&pki_dir).display()
        ));
        return;
    }
    let host_cn = local_hostname(env);
    match pki::issue_cli_client_cert(&pki_dir, &host_cn) {
        Ok(_) => report.ok(format!(
            "pki/cli: issued client cert cli.{host_cn} at {}",
            pki::cli_client_cert_path(&pki_dir).display()
        )),
        Err(e) => report.err(format!("pki/cli: issue failed: {e}")),
    }
}

fn step_git_hooks(env: &InstallEnv, report: &mut InstallReport) {
    let repo_root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .and_then(|p| find_git_root(&p))
        .or_else(|| std::env::current_dir().ok().and_then(|p| find_git_root(&p)));

    let Some(root) = repo_root else {
        report.skip("git hooks: not inside an orca git repo — skipped".to_owned());
        return;
    };

    let hooks_dir = root.join(".githooks");
    if !hooks_dir.exists() {
        report.skip("git hooks: .githooks not present — skipped".to_owned());
        return;
    }

    let mut git = env.command("git");
    git.args([
        "-C",
        root.to_str().unwrap_or("."),
        "config",
        "core.hooksPath",
        ".githooks",
    ]);

    match utils::cmd::run_checked(&mut git, "git config core.hooksPath") {
        Ok(_) => {
            report.ok("git hooks: core.hooksPath = .githooks".to_owned());
        }
        Err(e) => {
            report.err(format!("git hooks: {e}"));
        }
    }
}

fn step_global_commit_guard(env: &InstallEnv, home: &Path, report: &mut InstallReport) {
    let default_dir = home.join(".config/git/hooks");

    let existing = env
        .command("git")
        .args(["config", "--global", "core.hooksPath"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty());

    let (hooks_dir, set_path) = resolve_hooks_dir(home, existing, default_dir);

    if let Err(e) = std::fs::create_dir_all(&hooks_dir) {
        report.err(format!(
            "commit guard: mkdir {} failed: {e}",
            hooks_dir.display()
        ));
        return;
    }

    let hook_path = hooks_dir.join("commit-msg");
    if hook_path.exists()
        && let Ok(current) = std::fs::read_to_string(&hook_path)
        && !current.contains("Global git commit-msg guard")
    {
        report.skip(format!(
            "commit guard: {} already exists (not orca's) — left untouched",
            hook_path.display()
        ));
        return;
    }

    if let Err(e) = std::fs::write(&hook_path, COMMIT_MSG_GUARD) {
        report.err(format!(
            "commit guard: write {} failed: {e}",
            hook_path.display()
        ));
        return;
    }
    set_executable(&hook_path);

    materialize_pre_push_gate(&hooks_dir, report);

    if !set_path {
        report.ok(format!(
            "commit guard: installed at {} (existing core.hooksPath)",
            hook_path.display()
        ));
        return;
    }

    let mut git = env.command("git");
    git.args([
        "config",
        "--global",
        "core.hooksPath",
        &hooks_dir.to_string_lossy(),
    ]);
    match utils::cmd::run_checked(&mut git, "git config --global core.hooksPath") {
        Ok(_) => report.ok(format!(
            "commit guard: installed + global core.hooksPath = {}",
            hooks_dir.display()
        )),
        Err(e) => report.err(format!("commit guard: {e}")),
    }
}

fn materialize_pre_push_gate(hooks_dir: &Path, report: &mut InstallReport) {
    let hook_path = hooks_dir.join("pre-push");
    if hook_path.exists()
        && let Ok(current) = std::fs::read_to_string(&hook_path)
        && !current.contains("Global git pre-push gate")
    {
        report.skip(format!(
            "pre-push gate: {} already exists (not orca's) — left untouched",
            hook_path.display()
        ));
        return;
    }
    if let Err(e) = std::fs::write(&hook_path, PRE_PUSH_GATE) {
        report.err(format!(
            "pre-push gate: write {} failed: {e}",
            hook_path.display()
        ));
        return;
    }
    set_executable(&hook_path);
    report.ok(format!(
        "pre-push gate: installed at {}",
        hook_path.display()
    ));
}

fn resolve_hooks_dir(
    home: &Path,
    existing: Option<String>,
    default_dir: PathBuf,
) -> (PathBuf, bool) {
    existing.map_or((default_dir, true), |p| {
        let expanded = p
            .strip_prefix("~/")
            .map_or_else(|| PathBuf::from(&p), |rest| home.join(rest));
        (expanded, false)
    })
}

fn find_git_root(start: &Path) -> Option<PathBuf> {
    let mut dir = start.to_path_buf();
    loop {
        if dir.join(".git").exists() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

fn step_remove_binary(home: &Path, report: &mut InstallReport) {
    let bin = install_bin_path(home);
    if !bin.exists() {
        report.skip(format!("binary: not found at {}", bin.display()));
        return;
    }
    match std::fs::remove_file(&bin) {
        Ok(()) => report.ok(format!("binary: removed {}", bin.display())),
        Err(e) => report.err(format!("binary: remove failed: {e}")),
    }
}

pub(crate) fn install_bin_path(home: &Path) -> PathBuf {
    home.join(format!(".local/bin/{APP_NAME}"))
}

pub(crate) fn is_symlink(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
}

fn local_hostname(env: &InstallEnv) -> String {
    env.command("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

pub(crate) fn force_symlink(src: &Path, dest: &Path, report: &mut InstallReport, label: &str) {
    if is_symlink(dest) {
        drop(std::fs::remove_file(dest));
    }

    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(src, dest);
    #[cfg(not(unix))]
    let result: std::io::Result<()> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "symlinks not supported on this platform",
    ));

    match result {
        Ok(()) => report.ok(format!("{label}: {} → {}", dest.display(), src.display())),
        Err(e) => report.err(format!("{label}: symlink failed: {e}")),
    }
}

#[cfg(unix)]
fn set_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        drop(std::fs::set_permissions(path, perms));
    }
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    const GIT_REPO_ENV: &[&str] = &[
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ];

    #[test]
    fn install_bin_path_is_local_bin_appname() {
        let home = Path::new("/home/u");
        assert_eq!(
            install_bin_path(home),
            PathBuf::from(format!("/home/u/.local/bin/{APP_NAME}"))
        );
    }

    #[test]
    fn install_bin_path_always_has_parent() {
        assert!(install_bin_path(Path::new("/home/u")).parent().is_some());
    }

    #[test]
    fn home_dir_reads_home_env() {
        let env = InstallEnv {
            home: Some(PathBuf::from("/tmp/some-home")),
            ..InstallEnv::default()
        };
        assert_eq!(env.home_dir().unwrap(), PathBuf::from("/tmp/some-home"));
    }

    #[test]
    fn is_symlink_false_for_missing() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!is_symlink(&tmp.path().join("nope")));
    }

    #[test]
    fn is_symlink_false_for_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f");
        std::fs::write(&f, b"x").unwrap();
        assert!(!is_symlink(&f));
    }

    #[cfg(unix)]
    #[test]
    fn is_symlink_true_for_link() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        std::fs::write(&target, b"x").unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(is_symlink(&link));
    }

    #[cfg(unix)]
    #[test]
    fn is_symlink_true_for_broken_link() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("broken");
        std::os::unix::fs::symlink(tmp.path().join("gone"), &link).unwrap();
        assert!(is_symlink(&link));
    }

    #[test]
    fn find_git_root_finds_dot_git_at_start() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(find_git_root(&root), Some(root.clone()));
    }

    #[test]
    fn find_git_root_walks_up_from_nested() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir(root.join(".git")).unwrap();
        let nested = root.join("a/b/c");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(find_git_root(&nested), Some(root));
    }

    #[test]
    fn find_git_root_none_when_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a/b");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(find_git_root(&dir), None);
    }

    #[test]
    fn resolve_hooks_dir_none_uses_default_and_sets() {
        let home = Path::new("/home/u");
        let default = PathBuf::from("/home/u/.config/git/hooks");
        let (dir, set) = resolve_hooks_dir(home, None, default.clone());
        assert_eq!(dir, default);
        assert!(set);
    }

    #[test]
    fn resolve_hooks_dir_expands_tilde() {
        let home = Path::new("/home/u");
        let (dir, set) =
            resolve_hooks_dir(home, Some("~/myhooks".to_owned()), PathBuf::from("/def"));
        assert_eq!(dir, PathBuf::from("/home/u/myhooks"));
        assert!(!set);
    }

    #[test]
    fn resolve_hooks_dir_absolute_kept_verbatim() {
        let home = Path::new("/home/u");
        let (dir, set) = resolve_hooks_dir(
            home,
            Some("/etc/githooks".to_owned()),
            PathBuf::from("/def"),
        );
        assert_eq!(dir, PathBuf::from("/etc/githooks"));
        assert!(!set);
    }

    #[test]
    fn report_new_is_empty_and_successful() {
        let r = InstallReport::new();
        assert!(r.done.is_empty() && r.skipped.is_empty() && r.errors.is_empty());
        assert!(r.success());
    }

    #[test]
    fn report_collects_by_category() {
        let mut r = InstallReport::new();
        r.ok("a");
        r.ok("b");
        r.skip("s");
        r.err("e");
        assert_eq!(r.done, vec!["a", "b"]);
        assert_eq!(r.skipped, vec!["s"]);
        assert_eq!(r.errors, vec!["e"]);
    }

    #[test]
    fn report_success_false_when_errors_present() {
        let mut r = InstallReport::new();
        r.skip("only skipped");
        assert!(r.success());
        r.err("boom");
        assert!(!r.success());
    }

    #[cfg(unix)]
    #[test]
    fn force_symlink_creates_link() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        let dest = tmp.path().join("dest");
        let mut report = InstallReport::new();
        force_symlink(&src, &dest, &mut report, "lbl");
        assert!(is_symlink(&dest));
        assert_eq!(std::fs::read_link(&dest).unwrap(), src);
        assert_eq!(report.done.len(), 1);
        assert!(report.errors.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn force_symlink_replaces_existing_link() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("old");
        let new = tmp.path().join("new");
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&new).unwrap();
        let dest = tmp.path().join("dest");
        std::os::unix::fs::symlink(&old, &dest).unwrap();
        let mut report = InstallReport::new();
        force_symlink(&new, &dest, &mut report, "lbl");
        assert_eq!(std::fs::read_link(&dest).unwrap(), new);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn local_hostname_nonempty() {
        assert!(
            !local_hostname(&InstallEnv::from_env(
                &contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool).unwrap()
            ))
            .is_empty()
        );
    }

    #[test]
    fn resolve_hooks_dir_bare_tilde_not_expanded() {
        let (dir, set) = resolve_hooks_dir(
            Path::new("/home/u"),
            Some("~".to_owned()),
            PathBuf::from("/def"),
        );
        assert_eq!(dir, PathBuf::from("~"));
        assert!(!set);
    }

    #[cfg(unix)]
    #[test]
    fn set_executable_sets_0755() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("bin");
        std::fs::write(&f, b"#!/bin/sh\n").unwrap();
        set_executable(&f);
        let mode = std::fs::metadata(&f).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn set_executable_missing_file_is_noop() {
        set_executable(Path::new("/nonexistent/orca/path/xyz"));
    }

    #[test]
    fn report_print_runs() {
        let mut r = InstallReport::new();
        r.ok("done");
        r.skip("skipped");
        r.err("errored");
        r.print();
    }

    #[test]
    fn vault_dirs_creates_memory_and_logs_sessions() {
        let home = tempfile::tempdir().unwrap();
        let mut report = InstallReport::new();
        step_vault_dirs(home.path(), &mut report);

        let vault = home.path().join(APP_STATE_DIR);
        assert!(vault.join("memory").is_dir());
        assert!(vault.join("logs/sessions").is_dir());
        assert!(report.errors.is_empty());
        assert_eq!(report.done.len(), 2);
    }

    #[test]
    fn vault_dirs_idempotent_on_second_run() {
        let home = tempfile::tempdir().unwrap();
        let mut r1 = InstallReport::new();
        step_vault_dirs(home.path(), &mut r1);
        let mut r2 = InstallReport::new();
        step_vault_dirs(home.path(), &mut r2);
        assert!(r2.errors.is_empty());
        assert_eq!(r2.done.len(), 2);
    }

    #[test]
    fn config_docs_materialized_to_vault_with_embedded_content() {
        let home = tempfile::tempdir().unwrap();
        let mut report = InstallReport::new();
        step_config_docs(home.path(), &mut report);

        let vault = home.path().join(APP_STATE_DIR);
        let filenames = contract::config::docs::list_filenames();
        assert!(!filenames.is_empty(), "expected embedded config docs");
        for filename in &filenames {
            let dest = vault.join(filename);
            assert!(dest.is_file(), "{filename} must be written");
            let embedded = contract::config::docs::get(filename).unwrap();
            assert_eq!(
                std::fs::read_to_string(&dest).unwrap(),
                embedded,
                "{filename} content must match the embedded source"
            );
        }
        assert!(report.errors.is_empty());
        assert_eq!(report.done.len(), filenames.len());
    }

    #[test]
    fn config_docs_overwrite_stale_content_on_rerun() {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join(APP_STATE_DIR);
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(vault.join("DELEGATION.md"), "STALE").unwrap();

        let mut report = InstallReport::new();
        step_config_docs(home.path(), &mut report);

        let written = std::fs::read_to_string(vault.join("DELEGATION.md")).unwrap();
        assert_eq!(
            written,
            contract::config::docs::get("DELEGATION.md").unwrap()
        );
        assert!(report.errors.is_empty());
    }

    #[test]
    fn reap_skips_when_no_installed_binary() {
        let home = tempfile::tempdir().unwrap();
        let mut report = InstallReport::new();
        step_reap_stale_mcp_serve(home.path(), &mut report);
        assert!(
            report
                .skipped
                .iter()
                .any(|m| m.contains("no installed binary"))
        );
        assert!(report.done.is_empty());
        assert!(report.errors.is_empty());
    }

    #[test]
    fn install_binary_copies_current_exe_to_local_bin() {
        let home = tempfile::tempdir().unwrap();
        let mut report = InstallReport::new();
        step_install_binary(home.path(), &mut report);

        let dest = install_bin_path(home.path());
        assert!(dest.is_file(), "binary must be copied into ~/.local/bin");
        assert!(!is_symlink(&dest), "installed binary must be a real file");
        assert!(report.errors.is_empty());
        assert!(report.done.iter().any(|m| m.contains("installed to")));
    }

    #[cfg(unix)]
    #[test]
    fn install_binary_replaces_stale_symlink() {
        let home = tempfile::tempdir().unwrap();
        let dest = install_bin_path(home.path());
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let artifact = home.path().join("artifact");
        std::fs::write(&artifact, "artifact bytes").unwrap();
        std::os::unix::fs::symlink(&artifact, &dest).unwrap();

        let mut report = InstallReport::new();
        step_install_binary(home.path(), &mut report);

        assert!(!is_symlink(&dest));
        assert!(dest.is_file());
        assert_eq!(
            std::fs::read_to_string(&artifact).unwrap(),
            "artifact bytes",
            "fs::copy must not follow the stale symlink into the artifact"
        );
        assert!(
            report
                .done
                .iter()
                .any(|m| m.contains("removed stale symlink"))
        );
    }

    #[test]
    fn pki_init_then_reports_already_on_second_run() {
        let home = tempfile::tempdir().unwrap();
        let mut r1 = InstallReport::new();
        step_pki_init(home.path(), &mut r1);
        assert!(
            r1.errors.is_empty(),
            "pki init should succeed: {:?}",
            r1.errors
        );
        assert!(r1.done.iter().any(|m| m.contains("pki: initialized")));

        let pki_dir = home.path().join(APP_STATE_DIR).join(APP_PKI_DIR);
        assert!(pki::ca_cert_path(&pki_dir).exists());
        assert!(pki::server_cert_path(&pki_dir).exists());

        let mut r2 = InstallReport::new();
        step_pki_init(home.path(), &mut r2);
        assert!(r2.skipped.iter().any(|m| m.contains("already initialized")));
    }

    #[test]
    fn cli_client_cert_issued_then_skipped_when_present() {
        let home = tempfile::tempdir().unwrap();
        let mut init = InstallReport::new();
        step_pki_init(home.path(), &mut init);
        assert!(init.errors.is_empty());

        let mut r1 = InstallReport::new();
        step_cli_client_cert(
            &InstallEnv::from_env(
                &contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool).unwrap(),
            ),
            home.path(),
            &mut r1,
        );
        assert!(
            r1.errors.is_empty(),
            "issue should succeed: {:?}",
            r1.errors
        );
        assert!(r1.done.iter().any(|m| m.contains("issued client cert")));

        let pki_dir = home.path().join(APP_STATE_DIR).join(APP_PKI_DIR);
        assert!(pki::cli_client_cert_path(&pki_dir).exists());
        assert!(pki::cli_client_key_path(&pki_dir).exists());

        let mut r2 = InstallReport::new();
        step_cli_client_cert(
            &InstallEnv::from_env(
                &contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool).unwrap(),
            ),
            home.path(),
            &mut r2,
        );
        assert!(r2.skipped.iter().any(|m| m.contains("already present")));
    }

    #[test]
    fn remove_binary_skips_when_absent() {
        let home = tempfile::tempdir().unwrap();
        let mut report = InstallReport::new();
        step_remove_binary(home.path(), &mut report);
        assert!(report.skipped.iter().any(|m| m.contains("not found")));
    }

    #[test]
    fn remove_binary_removes_present_file() {
        let home = tempfile::tempdir().unwrap();
        let bin = install_bin_path(home.path());
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, b"orca").unwrap();

        let mut report = InstallReport::new();
        step_remove_binary(home.path(), &mut report);
        assert!(!bin.exists());
        assert!(report.done.iter().any(|m| m.contains("removed")));
    }

    #[cfg(unix)]
    #[test]
    fn pre_push_gate_materializes_executable() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let mut report = InstallReport::new();
        materialize_pre_push_gate(tmp.path(), &mut report);

        let hook = tmp.path().join("pre-push");
        assert!(hook.is_file());
        let mode = std::fs::metadata(&hook).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert!(
            report
                .done
                .iter()
                .any(|m| m.contains("pre-push gate: installed"))
        );
    }

    #[test]
    fn pre_push_gate_embeds_branch_freshness_guard() {
        assert!(PRE_PUSH_GATE.contains("prepush_freshness_guard"));
        assert!(PRE_PUSH_GATE.contains("merge-base --is-ancestor"));
        assert!(PRE_PUSH_GATE.contains("ORCA_PREPUSH_SKIP_FRESH"));
        let calls = PRE_PUSH_GATE.matches("prepush_freshness_guard").count();
        assert!(calls >= 2, "guard must be defined AND called");
    }

    #[test]
    fn pre_push_gate_never_prints_the_remote() {
        let leaks: Vec<&str> = PRE_PUSH_GATE
            .lines()
            .filter(|l| l.contains("echo") && l.contains("$remote"))
            .collect();
        assert!(leaks.is_empty(), "remote may carry a token: {leaks:?}");
    }

    #[test]
    fn pre_push_gate_leaves_foreign_hook_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let hook = tmp.path().join("pre-push");
        std::fs::write(&hook, "#!/bin/sh\n# operator's own pre-push\n").unwrap();

        let mut report = InstallReport::new();
        materialize_pre_push_gate(tmp.path(), &mut report);
        assert_eq!(
            std::fs::read_to_string(&hook).unwrap(),
            "#!/bin/sh\n# operator's own pre-push\n"
        );
        assert!(report.skipped.iter().any(|m| m.contains("not orca's")));
    }

    #[test]
    fn pre_push_gate_refreshes_its_own_prior_version() {
        let tmp = tempfile::tempdir().unwrap();
        let hook = tmp.path().join("pre-push");
        std::fs::write(&hook, "#!/bin/sh\n# Global git pre-push gate (old)\n").unwrap();

        let mut report = InstallReport::new();
        materialize_pre_push_gate(tmp.path(), &mut report);
        assert_eq!(std::fs::read_to_string(&hook).unwrap(), PRE_PUSH_GATE);
        assert!(report.done.iter().any(|m| m.contains("installed")));
    }

    #[cfg(unix)]
    struct GateRepo {
        tmp: tempfile::TempDir,
        remote: PathBuf,
        work: PathBuf,
        hook: PathBuf,
    }

    #[cfg(unix)]
    impl GateRepo {
        fn new() -> Option<Self> {
            use std::os::unix::fs::PermissionsExt;

            let have = |bin: &str| utils::command::new(bin).arg("--version").output().is_ok();
            if !have("bash") || !have("git") {
                eprintln!("skipping: bash or git not available");
                return None;
            }
            let tmp = tempfile::tempdir().unwrap();
            let remote = tmp.path().join("argyle-labs").join("remote.git");
            let work = tmp.path().join("work");
            let hook = tmp.path().join("pre-push");
            std::fs::write(&hook, PRE_PUSH_GATE).unwrap();
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            let repo = Self {
                tmp,
                remote,
                work,
                hook,
            };
            std::fs::create_dir_all(&repo.remote).unwrap();
            Self::git(&repo.remote, &["init", "-q", "--bare", "-b", "main"]);
            std::fs::create_dir_all(&repo.work).unwrap();
            Self::git(&repo.work, &["init", "-q", "-b", "main"]);
            Self::git(
                &repo.work,
                &["remote", "add", "origin", repo.remote.to_str().unwrap()],
            );
            Some(repo)
        }

        fn command(program: &str) -> std::process::Command {
            let mut cmd = utils::command::new(program);
            for var in GIT_REPO_ENV {
                cmd.env_remove(var);
            }
            cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1");
            cmd
        }

        fn git(dir: &Path, args: &[&str]) -> String {
            let out = Self::command("git")
                .current_dir(dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        }

        fn work_git(&self, args: &[&str]) -> String {
            Self::git(&self.work, args)
        }

        fn push(&self, line: &str) -> std::process::ExitStatus {
            use std::io::Write;
            use std::process::Stdio;

            let mut child = Self::command("bash")
                .arg(&self.hook)
                .args(["origin", self.remote.to_str().unwrap()])
                .current_dir(&self.work)
                .env_remove("ORCA_PREPUSH_SKIP_FRESH")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(line.as_bytes())
                .unwrap();
            child.wait().unwrap()
        }
    }

    #[cfg(unix)]
    #[test]
    fn pre_push_gate_runs_freshness_against_real_repo() {
        let Some(repo) = GateRepo::new() else {
            return;
        };
        repo.work_git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        let old = repo.work_git(&["rev-parse", "HEAD"]);
        repo.work_git(&["commit", "-q", "--allow-empty", "-m", "two"]);
        repo.work_git(&["push", "-q", "origin", "main"]);

        let zero = "0".repeat(40);
        let run = |line: String| repo.push(&line).success();

        assert!(
            run(format!("refs/tags/v1 {old} refs/tags/v1 {zero}\n")),
            "tag push on an older commit must pass"
        );
        assert!(
            !run(format!("refs/heads/feat {old} refs/heads/feat {zero}\n")),
            "stale branch must be blocked"
        );
        assert!(
            run(format!(
                "refs/heads/archive/feat {old} refs/heads/archive/feat {zero}\n"
            )),
            "archive push behind main must pass"
        );
        assert!(
            run(format!("(delete) {zero} refs/heads/feat {old}\n")),
            "branch delete must pass"
        );
    }

    struct RepoHookRun {
        code: Option<i32>,
        pushed_line: String,
        gate_stdin: String,
        local_ran: bool,
    }

    #[cfg(unix)]
    fn run_repo_hook_case(gate_exit: i32) -> Option<RepoHookRun> {
        use std::os::unix::fs::PermissionsExt;

        let repo = GateRepo::new()?;
        let seen = repo.tmp.path().join("seen-stdin");
        let local_ran = repo.tmp.path().join("local-ran");
        repo.work_git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        repo.work_git(&["push", "-q", "origin", "main"]);

        let repo_hook = repo.work.join(".githooks").join("pre-push");
        std::fs::create_dir_all(repo_hook.parent().unwrap()).unwrap();
        std::fs::write(
            &repo_hook,
            format!("#!/bin/sh\ncat > '{}'\nexit {gate_exit}\n", seen.display()),
        )
        .unwrap();
        repo.work_git(&["add", ".githooks/pre-push"]);
        repo.work_git(&["commit", "-q", "-m", "gate"]);
        let sha = repo.work_git(&["rev-parse", "HEAD"]);
        std::fs::write(&repo_hook, "#!/bin/sh\nexit 0\n").unwrap();
        let local_hook = repo.work.join(".git").join("hooks").join("pre-push");
        std::fs::write(
            &local_hook,
            format!("#!/bin/sh\ntouch '{}'\n", local_ran.display()),
        )
        .unwrap();
        std::fs::set_permissions(&local_hook, std::fs::Permissions::from_mode(0o755)).unwrap();

        let zero = "0".repeat(40);
        let line = format!("refs/heads/feat {sha} refs/heads/feat {zero}\n");
        let code = repo.push(&line).code();

        Some(RepoHookRun {
            code,
            pushed_line: line,
            gate_stdin: std::fs::read_to_string(&seen).unwrap(),
            local_ran: local_ran.exists(),
        })
    }

    #[cfg(unix)]
    #[test]
    fn pre_push_gate_blocks_on_pushed_commits_repo_hook_failure() {
        let Some(run) = run_repo_hook_case(3) else {
            return;
        };
        assert_eq!(run.code, Some(3), "repo gate's status is the push's");
        assert_eq!(run.gate_stdin, run.pushed_line);
        assert!(!run.local_ran, "local hook runs only after the gate passes");
    }

    #[cfg(unix)]
    #[test]
    fn pre_push_gate_chains_local_hook_after_repo_hook_passes() {
        let Some(run) = run_repo_hook_case(0) else {
            return;
        };
        assert_eq!(
            run.code,
            Some(0),
            "a local hook that ignores stdin must not block"
        );
        assert_eq!(run.gate_stdin, run.pushed_line);
        assert!(run.local_ran, "local hook chains after the gate passes");
    }

    #[test]
    fn install_report_serde_round_trips() {
        let mut r = InstallReport::new();
        r.ok("did a thing");
        r.skip("skipped a thing");
        r.err("failed a thing");
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"done\":[\"did a thing\"]"));
        assert!(s.contains("\"skipped\":[\"skipped a thing\"]"));
        assert!(s.contains("\"errors\":[\"failed a thing\"]"));

        let back: InstallReport = serde_json::from_str(&s).unwrap();
        assert_eq!(back.done, r.done);
        assert_eq!(back.skipped, r.skipped);
        assert_eq!(back.errors, r.errors);
        assert!(!back.success());
    }

    #[test]
    fn reap_skips_when_binary_present_but_nothing_stale() {
        let home = tempfile::tempdir().unwrap();
        let bin = install_bin_path(home.path());
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, b"orca").unwrap();

        let mut report = InstallReport::new();
        step_reap_stale_mcp_serve(home.path(), &mut report);
        assert!(report.errors.is_empty());
        assert!(
            report
                .skipped
                .iter()
                .any(|m| m.contains("no stale mcp-serve"))
                || report.done.iter().any(|m| m.contains("stale mcp-serve"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn vault_dirs_errors_when_vault_path_is_a_file() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(APP_STATE_DIR), b"not a dir").unwrap();
        let mut report = InstallReport::new();
        step_vault_dirs(home.path(), &mut report);
        assert_eq!(report.errors.len(), 2, "both vault dirs must error");
        assert!(report.done.is_empty());
        assert!(report.errors.iter().all(|m| m.starts_with("vault dir")));
    }

    #[cfg(unix)]
    #[test]
    fn install_binary_errors_when_local_is_a_file() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(".local"), b"blocker").unwrap();
        let mut report = InstallReport::new();
        step_install_binary(home.path(), &mut report);
        assert!(!install_bin_path(home.path()).exists());
        assert!(report.done.is_empty());
        assert!(
            report
                .errors
                .iter()
                .any(|m| m.contains("cannot create ~/.local/bin"))
        );
    }

    #[test]
    fn cli_client_cert_errors_without_ca() {
        let home = tempfile::tempdir().unwrap();
        let mut report = InstallReport::new();
        step_cli_client_cert(
            &InstallEnv::from_env(
                &contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool).unwrap(),
            ),
            home.path(),
            &mut report,
        );
        assert!(report.skipped.is_empty(), "nothing exists yet to skip on");
        assert!(report.done.is_empty(), "issue cannot succeed without a CA");
        assert!(
            report
                .errors
                .iter()
                .any(|m| m.contains("pki/cli: issue failed"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn force_symlink_reports_error_when_dest_parent_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        let dest = tmp.path().join("no_such_dir").join("dest");
        let mut report = InstallReport::new();
        force_symlink(&src, &dest, &mut report, "lbl");
        assert!(!is_symlink(&dest));
        assert!(report.done.is_empty());
        assert!(
            report
                .errors
                .iter()
                .any(|m| m.contains("lbl: symlink failed"))
        );
    }

    #[test]
    fn cmd_install_report_errors_without_home() {
        let r = install_report(&InstallEnv::default());
        assert!(!r.success());
        assert!(r.done.is_empty());
        assert!(
            r.errors
                .iter()
                .any(|m| m.contains("cannot determine home directory"))
        );
    }

    #[test]
    fn cmd_uninstall_report_errors_without_home() {
        let r = uninstall_report(&InstallEnv::default());
        assert!(!r.success());
        assert!(
            r.errors
                .iter()
                .any(|m| m.contains("cannot determine home directory"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn pki_init_errors_when_state_dir_is_a_file() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(APP_STATE_DIR), b"blocker").unwrap();
        let mut report = InstallReport::new();
        step_pki_init(home.path(), &mut report);
        assert!(report.done.is_empty());
        assert!(report.skipped.is_empty());
        assert!(
            report.errors.iter().any(|m| m.contains("pki: init failed")),
            "expected init-failed error, got {:?}",
            report.errors
        );
    }

    #[test]
    fn pre_push_gate_errors_when_hooks_dir_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("no_such_dir");
        let mut report = InstallReport::new();
        materialize_pre_push_gate(&missing, &mut report);
        assert!(report.done.is_empty());
        assert!(
            report
                .errors
                .iter()
                .any(|m| m.contains("pre-push gate: write")),
            "expected write-failed error, got {:?}",
            report.errors
        );
    }

    fn empty_path() -> InstallEnv {
        InstallEnv {
            path: Some(std::ffi::OsString::new()),
            ..InstallEnv::default()
        }
    }

    #[test]
    fn local_hostname_falls_back_when_hostname_absent() {
        assert_eq!(local_hostname(&empty_path()), "unknown");
    }

    #[test]
    fn cmd_uninstall_report_happy_path_on_clean_home() {
        let home = tempfile::tempdir().unwrap();
        let report = uninstall_report(&InstallEnv {
            home: Some(home.path().to_path_buf()),
            ..empty_path()
        });

        assert!(
            report.success(),
            "clean uninstall must succeed: {:?}",
            report.errors
        );
        assert!(report.errors.is_empty());
        assert!(
            report
                .skipped
                .iter()
                .any(|m| m.contains("no agent host registered")),
            "agent host removal should skip: {:?}",
            report.skipped
        );
        assert!(
            report
                .skipped
                .iter()
                .any(|m| m.contains("binary: not found")),
            "binary removal should skip on a clean home: {:?}",
            report.skipped
        );
    }

    #[test]
    fn global_commit_guard_materializes_hooks_then_errors_on_git_absent() {
        let home = tempfile::tempdir().unwrap();
        let mut report = InstallReport::new();
        step_global_commit_guard(&empty_path(), home.path(), &mut report);

        let hooks = home.path().join(".config/git/hooks");
        let commit_msg = hooks.join("commit-msg");
        let pre_push = hooks.join("pre-push");
        assert!(commit_msg.is_file(), "commit-msg guard must be written");
        assert!(pre_push.is_file(), "pre-push gate must be written");

        let body = std::fs::read_to_string(&commit_msg).unwrap();
        assert!(
            body.contains("Global git commit-msg guard"),
            "commit-msg must carry the orca ownership marker"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(&commit_msg).unwrap().permissions().mode();
            assert_eq!(m & 0o777, 0o755, "commit-msg must be executable");
        }

        assert!(
            report
                .done
                .iter()
                .any(|m| m.contains("pre-push gate: installed")),
            "pre-push gate should report installed: {:?}",
            report.done
        );
        assert!(
            report
                .errors
                .iter()
                .any(|m| m
                    .contains("commit guard: git config --global core.hooksPath: spawn failed")),
            "expected git-not-found error, got {:?}",
            report.errors
        );
    }

    #[test]
    fn global_commit_guard_leaves_foreign_commit_msg_untouched() {
        let home = tempfile::tempdir().unwrap();
        let hooks = home.path().join(".config/git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let commit_msg = hooks.join("commit-msg");
        std::fs::write(&commit_msg, "#!/bin/sh\n# operator's own commit-msg\n").unwrap();

        let mut report = InstallReport::new();
        step_global_commit_guard(&empty_path(), home.path(), &mut report);

        assert_eq!(
            std::fs::read_to_string(&commit_msg).unwrap(),
            "#!/bin/sh\n# operator's own commit-msg\n",
            "a foreign commit-msg hook must be left untouched"
        );
        assert!(
            report.skipped.iter().any(|m| m.contains("not orca's")),
            "expected a not-orca's skip, got {:?}",
            report.skipped
        );
        assert!(report.done.is_empty());
    }

    #[test]
    fn git_hooks_produces_single_outcome_without_mutating_repo() {
        let mut report = InstallReport::new();
        step_git_hooks(&empty_path(), &mut report);
        let total = report.done.len() + report.skipped.len() + report.errors.len();
        assert_eq!(total, 1, "exactly one git-hooks outcome expected");
        assert!(
            report.done.is_empty(),
            "git config must not succeed with an empty PATH: {:?}",
            report.done
        );
        let msg = report
            .skipped
            .iter()
            .chain(report.errors.iter())
            .next()
            .expect("one git-hooks message");
        assert!(msg.contains("git hooks"), "unexpected message: {msg}");
    }
}

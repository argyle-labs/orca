use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = env!("CARGO_MANIFEST_DIR");

    let release_build = build_env("PROFILE").is_some_and(|p| p == "release");
    let pinned = pinned_release_version();
    let version = pinned
        .clone()
        .unwrap_or_else(|| resolve_version(release_build, &repo_root(manifest)));
    println!("cargo:rustc-env=ORCA_VERSION={version}");
    if release_build && pinned.is_none() {
        watch_git_head(&repo_root(manifest));
    }

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ORCA_RELEASE_VERSION");
}

fn repo_root(manifest: &str) -> PathBuf {
    Path::new(manifest).join("../..")
}

fn resolve_git_dirs(repo: &Path) -> Option<(PathBuf, PathBuf)> {
    let dot_git = repo.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let contents = fs::read_to_string(&dot_git).ok()?;
        let rel = contents.trim().strip_prefix("gitdir:")?.trim();
        repo.join(rel)
    };
    let common_dir = fs::read_to_string(git_dir.join("commondir"))
        .map_or_else(|_| git_dir.clone(), |c| git_dir.join(c.trim()));
    Some((git_dir, common_dir))
}

fn watch_git_head(repo: &Path) {
    let Some((git_dir, common_dir)) = resolve_git_dirs(repo) else {
        return;
    };
    let head = git_dir.join("HEAD");
    let mut watched = vec![head.clone()];
    if let Ok(contents) = fs::read_to_string(&head)
        && let Some(reference) = contents.trim().strip_prefix("ref:")
    {
        let reference = reference.trim();
        watched.push(git_dir.join(reference));
        watched.push(common_dir.join(reference));
    }
    watched.push(git_dir.join("logs").join("HEAD"));
    watched.push(common_dir.join("packed-refs"));
    for path in watched.iter().filter(|p| p.exists()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn pinned_release_version() -> Option<String> {
    build_env("ORCA_RELEASE_VERSION")
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.trim().trim_start_matches('v').to_owned())
}

fn head_commit(repo: &Path) -> Option<String> {
    let (git_dir, common_dir) = resolve_git_dirs(repo)?;
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let Some(reference) = head.trim().strip_prefix("ref:").map(str::trim) else {
        return Some(head.trim().to_owned());
    };
    [git_dir.join(reference), common_dir.join(reference)]
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .map(|sha| sha.trim().to_owned())
        .or_else(|| {
            fs::read_to_string(common_dir.join("packed-refs"))
                .ok()?
                .lines()
                .find_map(|line| {
                    let (sha, name) = line.split_once(' ')?;
                    (name == reference).then(|| sha.to_owned())
                })
        })
}

fn resolve_version(release_build: bool, repo: &Path) -> String {
    let cargo_version = env!("CARGO_PKG_VERSION");
    if !release_build {
        return format!("{cargo_version}-dev+local");
    }
    let sha = head_commit(repo)
        .and_then(|full| full.get(..7).map(str::to_owned))
        .unwrap_or_else(|| "unknown".into());
    format!("{cargo_version}-dev+g{sha}")
}

#[expect(clippy::disallowed_methods, reason = "cargo build-script env")]
fn build_env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

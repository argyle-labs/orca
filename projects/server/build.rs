use std::fs;

use environment::{EntryPoint, OrcaEnv};
use std::path::{Path, PathBuf};

fn main() -> Result<(), String> {
    let env = OrcaEnv::load(EntryPoint::Tool).map_err(|report| report.to_string())?;
    let manifest = env
        .cargo_manifest_dir
        .as_deref()
        .ok_or("CARGO_MANIFEST_DIR is unset")?;

    let kind = build_env::build_kind();
    let pinned_sha = build_env::build_sha();
    let release_profile = !cfg!(debug_assertions);
    let sha = pinned_sha.clone().or_else(|| {
        release_profile
            .then(|| head_commit(&repo_root(manifest)))
            .flatten()
            .and_then(|full| full.get(..7).map(str::to_owned))
    });
    if release_profile && pinned_sha.is_none() {
        watch_git_head(&repo_root(manifest));
    }
    let version = format!(
        "{}{}",
        env!("CARGO_PKG_VERSION"),
        kind.version_suffix(sha.as_deref())
    );
    println!("cargo:rustc-env=ORCA_VERSION={version}");
    println!("cargo:rustc-env=ORCA_BUILD_KIND={}", kind.as_str());
    println!(
        "cargo:rustc-env=ORCA_BUILD_SHA={}",
        sha.as_deref().unwrap_or("local")
    );

    let generated = link_all::generate(manifest)?;
    let out_dir = env.out_dir.as_ref().ok_or("OUT_DIR is unset")?;
    verify_committed(
        &manifest.join("src/link_all.rs"),
        &out_dir.join("link_all.rs"),
        &generated.source,
    )?;
    for path in &generated.watched {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CARGO_MANIFEST_DIR");
    println!("cargo:rerun-if-env-changed={}", build_env::BUILD_KIND);
    println!("cargo:rerun-if-env-changed={}", build_env::BUILD_SHA);
    Ok(())
}

fn verify_committed(committed: &Path, emitted: &Path, source: &str) -> Result<(), String> {
    println!("cargo:rerun-if-changed={}", committed.display());
    let current =
        fs::read_to_string(committed).map_err(|e| format!("read {}: {e}", committed.display()))?;
    if current == source {
        return Ok(());
    }
    fs::write(emitted, source).map_err(|e| format!("write {}: {e}", emitted.display()))?;
    Err(format!(
        "link_all.rs is stale: run `cp {} {}` and commit",
        emitted.display(),
        committed.display()
    ))
}

fn repo_root(manifest: &Path) -> PathBuf {
    manifest.join("../..")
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

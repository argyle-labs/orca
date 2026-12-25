use std::path::Path;

use anyhow::{Context, Result};

use crate::repo::ConfigRepo;

const FIELD: char = '\u{1f}';

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signature {
    Verified { signer: String },
    Unsigned,
    Unverified { status: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMeta {
    pub sha: String,
    pub author_email: String,
    pub subject: String,
    pub signature: Signature,
}

const INHERITED_REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
];

#[must_use]
pub fn command() -> std::process::Command {
    let mut cmd = utils::command::new("git");
    for name in INHERITED_REPO_ENV {
        cmd.env_remove(name);
    }
    cmd
}

fn git(dir: Option<&Path>, repo: &ConfigRepo, args: &[&str]) -> Result<String> {
    let mut cmd = command();
    if let Some(signers) = &repo.allowed_signers {
        cmd.arg("-c")
            .arg(format!("gpg.ssh.allowedSignersFile={}", signers.display()));
    }
    if let Some(dir) = dir {
        cmd.arg("-C").arg(dir);
    }
    let out = cmd
        .args(args)
        .output()
        .with_context(|| format!("run git {}", args.join(" ")))?;
    anyhow::ensure!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub fn head(repo: &ConfigRepo) -> Result<String> {
    git(Some(&repo.checkout), repo, &["rev-parse", "HEAD"])
}

pub fn pull(repo: &ConfigRepo) -> Result<String> {
    if !crate::repo::checkout_present(repo) {
        let checkout = repo.checkout.display().to_string();
        git(
            None,
            repo,
            &[
                "clone",
                "--branch",
                &repo.branch,
                "--single-branch",
                "--",
                &repo.url,
                &checkout,
            ],
        )?;
        return head(repo);
    }
    git(
        Some(&repo.checkout),
        repo,
        &["fetch", "--quiet", "origin", &repo.branch],
    )?;
    git(
        Some(&repo.checkout),
        repo,
        &["merge", "--ff-only", "--quiet", "FETCH_HEAD"],
    )
    .context("the checkout has diverged from the configured branch; orca only fast-forwards")?;
    head(repo)
}

pub fn commit(repo: &ConfigRepo, sha: &str) -> Result<CommitMeta> {
    let format = ["%H", "%ae", "%G?", "%GS", "%s"].join(&FIELD.to_string());
    let out = git(
        Some(&repo.checkout),
        repo,
        &["log", "-1", &format!("--format={format}"), sha, "--"],
    )?;
    let mut fields = out.split(FIELD).map(str::to_owned);
    let mut next = || fields.next().unwrap_or_default();
    let (sha, author_email, status, signer, subject) = (next(), next(), next(), next(), next());
    let signature = match status.as_str() {
        "G" if !signer.is_empty() => Signature::Verified { signer },
        "N" => Signature::Unsigned,
        _ => Signature::Unverified { status },
    };
    Ok(CommitMeta {
        sha,
        author_email,
        subject,
        signature,
    })
}

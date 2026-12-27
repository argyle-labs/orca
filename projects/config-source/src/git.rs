use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use contract::config_format::FormatProblem;
use utils::secret::Secret;

use crate::repo::{ConfigRepo, Scheme};

pub const MAX_FILE_BYTES: u64 = 1 << 20;
pub const MAX_TREE_BYTES: u64 = 16 << 20;
pub const MAX_RANGE_COMMITS: usize = 500;
pub const MAX_RANGE_BYTES: u64 = 64 << 20;
const USER_VAR: &str = "CONFIG_REPO_USER";
const TOKEN_VAR: &str = "CONFIG_REPO_TOKEN";
const CREDENTIAL_HELPER: &str = "!f() { test \"$1\" = get || exit 0; echo \"username=$CONFIG_REPO_USER\"; echo \"password=$CONFIG_REPO_TOKEN\"; }; f";
const SSH_BASE: &str = "ssh -F /dev/null -o BatchMode=yes -o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=/dev/null";
const NO_SIGNATURE_PROGRAM: &str = "/usr/bin/false";
const SSH_KEYGEN: &str = "/usr/bin/ssh-keygen";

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
    pub merged: Vec<MergedCommit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedCommit {
    pub sha: String,
    pub author_email: String,
    pub parents: usize,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct FileCommit<'a> {
    pub base: &'a str,
    pub path: &'a str,
    pub text: &'a str,
    pub message: &'a str,
    pub author_name: &'a str,
    pub author_email: &'a str,
}

#[derive(Debug)]
pub struct RepoCredential {
    pub username: String,
    pub token: Secret<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFile {
    pub path: PathBuf,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tree {
    pub files: Vec<TreeFile>,
    pub problems: Vec<FormatProblem>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Range {
    Attributable(Vec<String>),
    Unattributable(String),
}

#[derive(Debug)]
pub struct GitExhausted(pub String);

impl std::fmt::Display for GitExhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitExhausted {}

const EXHAUSTION: [&str; 6] = [
    "fatal: unable to fork",
    "fatal: cannot fork",
    "fatal: out of memory",
    "fatal: unable to create thread",
    "fatal: cannot create thread",
    "fatal: too many open files",
];

fn exhausted(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        let line = line.to_ascii_lowercase();
        EXHAUSTION.iter().any(|prefix| line.starts_with(prefix))
    })
}

#[must_use]
#[must_use]
pub fn without_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>'))
            .unwrap_or(tail.len());
        let (authority, after) = tail.split_at(end);
        match authority.rsplit_once('@') {
            Some((_, host)) => {
                out.push_str(scrub::REDACTED);
                out.push('@');
                out.push_str(host);
            }
            None => out.push_str(authority),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

#[must_use]
pub fn failed(verb: &str, status: std::process::ExitStatus, stderr: &str) -> anyhow::Error {
    let stderr = scrub::redact_text(&without_userinfo(stderr));
    let message = format!("git {verb} failed: {}", stderr.trim());
    if status.code().is_none() || exhausted(&stderr) {
        anyhow::Error::new(GitExhausted(message))
    } else {
        anyhow::anyhow!(message)
    }
}

#[must_use]
pub fn hermetic_command(env: &[(OsString, OsString)]) -> Command {
    let mut cmd = utils::command::new("git");
    cmd.env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("GIT_SSH_COMMAND", SSH_BASE);
    cmd
}

#[derive(Debug)]
pub struct Git<'a> {
    repo: &'a ConfigRepo,
    env: Vec<(OsString, OsString)>,
    credential: Option<RepoCredential>,
    spawned: AtomicUsize,
}

struct TreeEntry {
    path: PathBuf,
    oid: String,
}

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

fn shell_quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

impl<'a> Git<'a> {
    #[must_use]
    pub const fn new(
        repo: &'a ConfigRepo,
        env: Vec<(OsString, OsString)>,
        credential: Option<RepoCredential>,
    ) -> Self {
        Self {
            repo,
            env,
            credential,
            spawned: AtomicUsize::new(0),
        }
    }

    #[must_use]
    pub const fn repo(&self) -> &'a ConfigRepo {
        self.repo
    }

    #[must_use]
    pub fn spawned(&self) -> usize {
        self.spawned.load(Ordering::Relaxed)
    }

    fn settings(&self) -> Vec<(String, String)> {
        let scheme = self.repo.scheme().as_str();
        let mut settings: Vec<(String, String)> = [
            ("core.hooksPath", "/dev/null"),
            ("core.fsmonitor", "false"),
            ("core.symlinks", "false"),
            ("protocol.allow", "never"),
            ("http.followRedirects", "false"),
            ("transfer.fsckObjects", "true"),
            ("fetch.fsckObjects", "true"),
            ("gpg.format", "ssh"),
            ("gpg.ssh.program", SSH_KEYGEN),
            ("gpg.openpgp.program", NO_SIGNATURE_PROGRAM),
            ("gpg.x509.program", NO_SIGNATURE_PROGRAM),
            ("credential.helper", ""),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        settings.push((format!("protocol.{scheme}.allow"), "always".to_owned()));
        settings.push((
            "gpg.ssh.allowedSignersFile".to_owned(),
            self.repo.allowed_signers.display().to_string(),
        ));
        if let Some(revoked) = &self.repo.revocation_file {
            settings.push((
                "gpg.ssh.revocationFile".to_owned(),
                revoked.display().to_string(),
            ));
        }
        if self.credential.is_some() {
            settings.push((
                format!("credential.{}.useHttpPath", self.repo.url),
                "true".to_owned(),
            ));
            settings.push((
                format!("credential.{}.helper", self.repo.url),
                CREDENTIAL_HELPER.to_owned(),
            ));
        }
        settings
    }

    fn ssh_command(&self) -> String {
        self.repo.known_hosts.as_ref().map_or_else(
            || format!("{SSH_BASE} -o UserKnownHostsFile=/dev/null"),
            |hosts| {
                format!(
                    "{SSH_BASE} -o UserKnownHostsFile={}",
                    shell_quoted(&hosts.display().to_string())
                )
            },
        )
    }

    fn command(&self) -> Command {
        self.spawned.fetch_add(1, Ordering::Relaxed);
        let mut cmd = hermetic_command(&self.env);
        cmd.env("GIT_SSH_COMMAND", self.ssh_command());
        let settings = self.settings();
        cmd.env("GIT_CONFIG_COUNT", settings.len().to_string());
        for (i, (key, value)) in settings.into_iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{i}"), key)
                .env(format!("GIT_CONFIG_VALUE_{i}"), value);
        }
        if let Some(c) = &self.credential {
            cmd.env(USER_VAR, &c.username)
                .env(TOKEN_VAR, c.token.expose_secret());
        }
        cmd
    }

    fn output(&self, dir: Option<&Path>, args: &[&str]) -> Result<std::process::Output> {
        let mut cmd = self.command();
        if let Some(dir) = dir {
            cmd.arg("-C").arg(dir);
        }
        let verb = args.first().copied().unwrap_or_default();
        cmd.args(args)
            .output()
            .with_context(|| format!("run git {verb}"))
    }

    fn run_in(&self, dir: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
        let out = self.output(dir, args)?;
        if !out.status.success() {
            let verb = args.first().copied().unwrap_or_default();
            return Err(failed(
                verb,
                out.status,
                &String::from_utf8_lossy(&out.stderr),
            ));
        }
        Ok(out.stdout)
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        let out = self.run_in(Some(&self.repo.checkout), args)?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    #[cfg(test)]
    fn credential_fill(&self, request: &str) -> Result<String> {
        let mut child = self
            .command()
            .arg("-C")
            .arg(&self.repo.checkout)
            .args(["credential", "fill"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        child
            .stdin
            .take()
            .context("git credential has no stdin")?
            .write_all(request.as_bytes())?;
        let out = child.wait_with_output()?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn branch_ref(&self) -> String {
        format!("refs/heads/{}", self.repo.branch)
    }

    pub fn head(&self) -> Result<String> {
        self.run(&[
            "rev-parse",
            "--verify",
            &format!("{}^{{commit}}", self.branch_ref()),
        ])
    }

    pub fn pull(&self) -> Result<String> {
        if !crate::repo::checkout_present(self.repo) {
            let checkout = self.repo.checkout.display().to_string();
            self.run_in(
                None,
                &[
                    "clone",
                    "--bare",
                    "--quiet",
                    "--single-branch",
                    "--branch",
                    &self.repo.branch,
                    "--",
                    &self.repo.url,
                    &checkout,
                ],
            )?;
            return self.head();
        }
        let origin = self.run(&["config", "--get", "remote.origin.url"])?;
        anyhow::ensure!(
            origin == self.repo.url,
            "the checkout's origin is not the configured config repo; move it aside and orca clones the configured one"
        );
        let branch = self.branch_ref();
        let before = self.head().ok();
        self.run(&[
            "fetch",
            "--quiet",
            "--no-tags",
            "--",
            &self.repo.url,
            &branch,
        ])?;
        let fetched = self.run(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"])?;
        if let Some(before) = before.as_deref() {
            anyhow::ensure!(
                self.is_ancestor(before, &fetched)?,
                "the configured branch no longer contains the checkout's commit; orca only fast-forwards"
            );
        }
        let expected = before.unwrap_or_else(|| "0".repeat(40));
        self.run(&["update-ref", &branch, &fetched, &expected])?;
        Ok(fetched)
    }

    pub fn is_ancestor(&self, ancestor: &str, of: &str) -> Result<bool> {
        let out = self.output(
            Some(&self.repo.checkout),
            &["merge-base", "--is-ancestor", ancestor, of],
        )?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(failed(
                "merge-base",
                out.status,
                &String::from_utf8_lossy(&out.stderr),
            )),
        }
    }

    fn first_parent(&self, commit: &str) -> Result<Option<String>> {
        let out = self.output(
            Some(&self.repo.checkout),
            &["rev-parse", "--verify", "--quiet", &format!("{commit}^1")],
        )?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()))
    }

    pub fn range(&self, base: &str, head: &str) -> Result<Range> {
        if base == head {
            return Ok(Range::Attributable(vec![head.to_owned()]));
        }
        let present = self
            .output(
                Some(&self.repo.checkout),
                &["cat-file", "-e", &format!("{base}^{{commit}}")],
            )?
            .status
            .success();
        if !present {
            return Ok(Range::Unattributable(format!(
                "the last applied commit {base} is not an ancestor of {head}; it is not in the repository"
            )));
        }
        if !self.is_ancestor(base, head)? {
            return Ok(Range::Unattributable(format!(
                "the last applied commit {base} is not an ancestor of {head}"
            )));
        }
        let limit = format!("--max-count={}", MAX_RANGE_COMMITS + 1);
        let exclude = format!("^{base}");
        let chain: Vec<String> = self
            .run(&[
                "rev-list",
                "--first-parent",
                "--ancestry-path",
                &limit,
                head,
                &exclude,
                "--",
            ])?
            .lines()
            .map(str::to_owned)
            .collect();
        if chain.len() > MAX_RANGE_COMMITS {
            return Ok(Range::Unattributable(format!(
                "more than {MAX_RANGE_COMMITS} commits since the last applied commit"
            )));
        }
        for pair in chain.windows(2) {
            if let [child, parent] = pair
                && self.first_parent(child)?.as_deref() != Some(parent.as_str())
            {
                return Ok(Range::Unattributable(format!(
                    "{child} does not descend from the last applied commit along its first parent"
                )));
            }
        }
        let reaches_base = match chain.last() {
            Some(last) => self.first_parent(last)?.as_deref() == Some(base),
            None => false,
        };
        if chain.first().map(String::as_str) != Some(head) || !reaches_base {
            return Ok(Range::Unattributable(format!(
                "the first-parent history of {head} does not pass through the last applied commit {base}"
            )));
        }
        Ok(Range::Attributable(chain))
    }

    pub fn commit(&self, sha: &str) -> Result<CommitMeta> {
        let sha = self.run(&["rev-parse", "--verify", &format!("{sha}^{{commit}}")])?;
        let signature = self.run_in(
            Some(&self.repo.checkout),
            &["log", "-1", "--format=%G?%x00%GS", &sha, "--"],
        )?;
        let text = String::from_utf8_lossy(&signature);
        let fields: Vec<&str> = text.trim_end_matches('\n').split('\0').collect();
        let [status, signer] = fields.as_slice() else {
            anyhow::bail!("git reported an unexpected signature line for {sha}");
        };
        let author_email = self.run(&["log", "-1", "--format=%ae", &sha, "--"])?;
        let subject = self.run(&["log", "-1", "--format=%s", &sha, "--"])?;
        let signature = if has_control(&author_email) || has_control(&subject) {
            Signature::Unverified {
                status: "the author or subject carries control characters".to_owned(),
            }
        } else {
            match (*status, *signer) {
                ("G", signer) if !signer.is_empty() && !has_control(signer) => {
                    Signature::Verified {
                        signer: signer.to_owned(),
                    }
                }
                ("N", _) => Signature::Unsigned,
                (status, _) => Signature::Unverified {
                    status: status.to_owned(),
                },
            }
        };
        let merged = self.merged_into(&sha)?;
        Ok(CommitMeta {
            sha,
            author_email: author_email.replace(char::is_control, "?"),
            subject: subject.replace(char::is_control, "?"),
            signature,
            merged,
        })
    }

    fn merged_into(&self, sha: &str) -> Result<Vec<MergedCommit>> {
        let parents = self.run(&["rev-list", "--parents", "-n", "1", sha, "--"])?;
        if parents.split_whitespace().count() < 3 {
            return Ok(Vec::new());
        }
        let listing = self.run(&[
            "log",
            "--format=%H%x00%ae%x00%P",
            &format!("{sha}^1..{sha}"),
            "--",
        ])?;
        let mut merged = Vec::new();
        for line in listing.lines().filter(|l| !l.starts_with(sha)) {
            let mut fields = line.split('\0');
            let (Some(commit), Some(author_email), Some(parents)) =
                (fields.next(), fields.next(), fields.next())
            else {
                anyhow::bail!("git reported an unexpected merged commit line under {sha}");
            };
            anyhow::ensure!(
                merged.len() < MAX_RANGE_COMMITS,
                "{sha} merges more than {MAX_RANGE_COMMITS} commits"
            );
            let parents = parents.split_whitespace().count();
            let files = if crate::authority::is_proposal_identity(author_email) && parents == 1 {
                self.run(&[
                    "diff-tree",
                    "--no-commit-id",
                    "--name-only",
                    "-r",
                    commit,
                    "--",
                ])?
                .lines()
                .map(str::to_owned)
                .collect()
            } else {
                Vec::new()
            };
            merged.push(MergedCommit {
                sha: commit.to_owned(),
                author_email: author_email.replace(char::is_control, "?"),
                parents,
                files,
            });
        }
        Ok(merged)
    }

    pub fn last_change(&self, commit: &str, path: &str) -> Result<Option<String>> {
        let sha = self.run(&[
            "log",
            "-1",
            "--first-parent",
            "--format=%H",
            commit,
            "--",
            path,
        ])?;
        Ok((!sha.is_empty()).then_some(sha))
    }

    pub fn subtree(&self, commit: &str, prefix: &str) -> Result<Option<String>> {
        let out = self.output(
            Some(&self.repo.checkout),
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{commit}:{prefix}"),
            ],
        )?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()))
    }

    pub fn tree(&self, sha: &str, prefix: &str) -> Result<Tree> {
        let listing = self.run_in(
            Some(&self.repo.checkout),
            &[
                "ls-tree",
                "-r",
                "-z",
                "-l",
                "--full-tree",
                sha,
                "--",
                prefix,
            ],
        )?;
        let mut tree = Tree::default();
        let mut entries = Vec::new();
        for record in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            if let Some((entry, size)) = entry(record, &mut tree.problems) {
                tree.bytes = tree.bytes.saturating_add(size);
                entries.push(entry);
            }
        }
        if tree.bytes > MAX_TREE_BYTES {
            tree.problems.push(FormatProblem::file(
                prefix,
                format!(
                    "the tree is {} bytes, over the {MAX_TREE_BYTES} byte limit",
                    tree.bytes
                ),
            ));
            return Ok(tree);
        }
        let blobs = self.blobs(&entries)?;
        for (entry, bytes) in entries.into_iter().zip(blobs) {
            match String::from_utf8(bytes) {
                Ok(text) => tree.files.push(TreeFile {
                    path: entry.path,
                    text,
                }),
                Err(_) => tree.problems.push(FormatProblem::file(
                    entry.path.display().to_string(),
                    "is not UTF-8 text",
                )),
            }
        }
        Ok(tree)
    }

    fn run_staged(&self, index: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
        let verb = args.first().copied().unwrap_or_default();
        let mut child = self
            .command()
            .env("GIT_INDEX_FILE", index)
            .arg("-C")
            .arg(&self.repo.checkout)
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("run git {verb}"))?;
        if let Some(bytes) = stdin {
            child
                .stdin
                .take()
                .with_context(|| format!("git {verb} has no stdin"))?
                .write_all(bytes)?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(failed(
                verb,
                out.status,
                &String::from_utf8_lossy(&out.stderr),
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    pub fn commit_file(&self, c: FileCommit<'_>) -> Result<String> {
        anyhow::ensure!(
            !has_control(c.author_name) && !has_control(c.author_email),
            "the commit author carries control characters"
        );
        let index = self
            .repo
            .checkout
            .join(format!("orca-propose-{}.index", utils::id::new()));
        let committed = self.stage_and_commit(&index, c);
        std::fs::remove_file(&index).ok();
        committed
    }

    fn stage_and_commit(&self, index: &Path, c: FileCommit<'_>) -> Result<String> {
        let base = self.run(&["rev-parse", "--verify", &format!("{}^{{commit}}", c.base)])?;
        self.run_staged(index, &["read-tree", &format!("{base}^{{tree}}")], None)?;
        let blob = self.run_staged(
            index,
            &["hash-object", "-w", "--stdin", "--path", c.path],
            Some(c.text.as_bytes()),
        )?;
        self.run_staged(
            index,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("100644,{blob},{}", c.path),
            ],
            None,
        )?;
        let tree = self.run_staged(index, &["write-tree"], None)?;
        let identity = [
            ("GIT_AUTHOR_NAME", c.author_name),
            ("GIT_AUTHOR_EMAIL", c.author_email),
            ("GIT_COMMITTER_NAME", c.author_name),
            ("GIT_COMMITTER_EMAIL", c.author_email),
        ];
        let mut cmd = self.command();
        cmd.envs(identity)
            .env("GIT_INDEX_FILE", index)
            .arg("-C")
            .arg(&self.repo.checkout)
            .args(["commit-tree", &tree, "-p", &base, "-m", c.message]);
        let out = cmd.output().context("run git commit-tree")?;
        if !out.status.success() {
            return Err(failed(
                "commit-tree",
                out.status,
                &String::from_utf8_lossy(&out.stderr),
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    pub fn push_branch(&self, commit: &str, branch: &str) -> Result<()> {
        anyhow::ensure!(
            branch != self.repo.branch,
            "a proposal never pushes to the applied branch {branch}"
        );
        self.run(&[
            "push",
            "--quiet",
            "--",
            &self.repo.url,
            &format!("{commit}:refs/heads/{branch}"),
        ])?;
        Ok(())
    }

    fn blobs(&self, entries: &[TreeEntry]) -> Result<Vec<Vec<u8>>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let mut child = self
            .command()
            .arg("-C")
            .arg(&self.repo.checkout)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("run git cat-file")?;
        let request = entries.iter().fold(String::new(), |mut acc, e| {
            acc.push_str(&e.oid);
            acc.push('\n');
            acc
        });
        let mut stdin = child.stdin.take().context("git cat-file has no stdin")?;
        let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
        let stdout = child.stdout.take().context("git cat-file has no stdout")?;
        let mut reader = BufReader::new(stdout);
        let blobs = entries
            .iter()
            .map(|_| read_blob(&mut reader))
            .collect::<Result<Vec<_>>>();
        if blobs.is_err() {
            child.kill().ok();
        }
        drop(reader);
        let blobs = blobs?;
        writer
            .join()
            .map_err(|_| anyhow::anyhow!("git cat-file writer panicked"))??;
        let status = child.wait()?;
        if !status.success() {
            return Err(failed("cat-file", status, "the blob reader exited early"));
        }
        Ok(blobs)
    }
}

fn entry(record: &[u8], problems: &mut Vec<FormatProblem>) -> Option<(TreeEntry, u64)> {
    let tab = record.iter().position(|b| *b == b'\t')?;
    let (meta, path) = record.split_at(tab);
    let path = path.get(1..).unwrap_or_default();
    let meta = String::from_utf8_lossy(meta);
    let mut fields = meta.split_whitespace();
    let (mode, kind, oid, size) = (
        fields.next().unwrap_or_default(),
        fields.next().unwrap_or_default(),
        fields.next().unwrap_or_default().to_owned(),
        fields.next().unwrap_or_default(),
    );
    let Ok(name) = String::from_utf8(path.to_vec()) else {
        problems.push(FormatProblem::file(
            String::from_utf8_lossy(path).into_owned(),
            "file name is not UTF-8",
        ));
        return None;
    };
    if kind != "blob" || !matches!(mode, "100644" | "100755") {
        problems.push(FormatProblem::file(
            name,
            format!("is not a regular file (mode {mode}); only regular files are read"),
        ));
        return None;
    }
    let size: u64 = size.parse().unwrap_or(u64::MAX);
    if size > MAX_FILE_BYTES {
        problems.push(FormatProblem::file(
            name,
            format!("is {size} bytes, over the {MAX_FILE_BYTES} byte limit"),
        ));
        return None;
    }
    Some((
        TreeEntry {
            path: PathBuf::from(name),
            oid,
        },
        size,
    ))
}

fn read_blob(reader: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut header = String::new();
    reader.read_line(&mut header)?;
    let size: usize = header
        .split_whitespace()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .with_context(|| format!("unexpected git cat-file header `{}`", header.trim()))?;
    let mut bytes = vec![0u8; size];
    reader.read_exact(&mut bytes)?;
    let mut newline = [0u8; 1];
    reader.read_exact(&mut newline)?;
    Ok(bytes)
}

impl Scheme {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Https => "https",
            Self::Ssh => "ssh",
            Self::File => "file",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(url: &str, checkout: &Path) -> ConfigRepo {
        ConfigRepo {
            url: url.to_owned(),
            branch: "main".to_owned(),
            checkout: checkout.to_path_buf(),
            credential: None,
            credential_username: "git".to_owned(),
            webhook_secret: None,
            poll_interval_secs: 300,
            allowed_signers: PathBuf::from("/etc/orca/allowed_signers"),
            revocation_file: None,
            known_hosts: None,
            require_signed: true,
        }
    }

    #[test]
    fn a_git_failure_from_resource_exhaustion_is_transient() {
        let status = utils::command::new("/bin/sh")
            .args(["-c", "exit 128"])
            .status()
            .unwrap();
        let exhausted = failed("ls-tree", status, "fatal: unable to fork");
        assert!(crate::pipeline::transient(&exhausted), "{exhausted:#}");
        let content = failed("ls-tree", status, "fatal: not a tree object");
        assert!(!crate::pipeline::transient(&content), "{content:#}");
    }

    #[test]
    fn a_git_failure_never_echoes_url_credentials() {
        let status = utils::command::new("/bin/sh")
            .args(["-c", "exit 128"])
            .status()
            .unwrap();
        let e = failed(
            "push",
            status,
            "fatal: unable to access 'https://user-1:doc-token-1@git.example.net/ops/fleet.git/': 403\nremote: password=doc-pass-1",
        );
        let shown = format!("{e:#}");
        assert!(!shown.contains("doc-token-1"), "{shown}");
        assert!(!shown.contains("user-1"), "{shown}");
        assert!(shown.contains("@git.example.net/ops/fleet.git"), "{shown}");
        assert_eq!(
            without_userinfo("see ssh://git@h/x and https://h/y"),
            format!("see ssh://{}@h/x and https://h/y", scrub::REDACTED)
        );
    }

    #[test]
    fn only_a_fixed_fatal_prefix_from_git_itself_is_exhaustion() {
        let status = utils::command::new("/bin/sh")
            .args(["-c", "exit 128"])
            .status()
            .unwrap();
        for stderr in [
            "error: failed to push: broken pipe",
            "remote: fatal: unable to fork",
            "fatal: could not read config/unable to fork.toml",
            "warning: resource temporarily unavailable",
        ] {
            let e = failed("fetch", status, stderr);
            assert!(!crate::pipeline::transient(&e), "{stderr}");
        }
        let e = failed(
            "fetch",
            status,
            "error: x\nfatal: Out of memory, malloc failed",
        );
        assert!(crate::pipeline::transient(&e), "{e:#}");
    }

    #[test]
    fn signatures_only_verify_through_pinned_ssh_keygen() {
        let dir = tempfile::tempdir().unwrap();
        let r = repo("https://git.example.net/ops/fleet.git", dir.path());
        let git = Git::new(&r, Vec::new(), None);
        let settings = git.settings();
        let get = |k: &str| {
            settings
                .iter()
                .rev()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("gpg.openpgp.program"), Some(NO_SIGNATURE_PROGRAM));
        assert_eq!(get("gpg.x509.program"), Some(NO_SIGNATURE_PROGRAM));
        assert_eq!(get("gpg.ssh.program"), Some(SSH_KEYGEN));
        assert_eq!(get("http.followRedirects"), Some("false"));
        assert_eq!(get("transfer.fsckObjects"), Some("true"));
        assert_eq!(get("fetch.fsckObjects"), Some("true"));
        assert!(git.ssh_command().contains("StrictHostKeyChecking=yes"));
        assert!(git.ssh_command().contains("-F /dev/null"));
        assert!(git.ssh_command().contains("GlobalKnownHostsFile=/dev/null"));
    }

    #[test]
    fn a_known_hosts_path_reaches_ssh_as_one_word_and_runs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("injected");
        let mut r = repo("ssh://git@git.example.net/ops/fleet.git", dir.path());
        let hostile = format!("/etc/x;touch {} #'", marker.display());
        r.known_hosts = Some(PathBuf::from(&hostile));
        let git = Git::new(&r, Vec::new(), None);
        let echo = git.ssh_command().replacen("ssh ", "printf '%s\\n' ", 1);
        let out = utils::command::new("/bin/sh")
            .arg("-c")
            .arg(&echo)
            .output()
            .unwrap();
        assert!(out.status.success());
        let words = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(
            words.lines().last(),
            Some(format!("UserKnownHostsFile={hostile}").as_str())
        );
        assert!(!marker.exists(), "the path must never run as a command");
    }

    #[test]
    fn the_token_is_offered_only_to_the_configured_url() {
        let dir = tempfile::tempdir().unwrap();
        let env = crate::sync::child_env(
            &contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool)
                .unwrap_or_default(),
        );
        let init = hermetic_command(&env)
            .arg("init")
            .arg("--quiet")
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(init.success());
        let r = repo("https://git.example.net/ops/fleet.git", dir.path());
        let git = Git::new(
            &r,
            env,
            Some(RepoCredential {
                username: "git".to_owned(),
                token: Secret::new("doc-token-1".to_owned()),
            }),
        );
        assert!(!format!("{git:?}").contains("doc-token-1"));
        let ours = git
            .credential_fill("protocol=https\nhost=git.example.net\npath=ops/fleet.git\n")
            .unwrap();
        assert!(ours.contains("password=doc-token-1"), "{ours}");
        let theirs = git
            .credential_fill("protocol=https\nhost=attacker.example.net\npath=x.git\n")
            .unwrap();
        assert!(!theirs.contains("doc-token-1"), "{theirs}");
    }
}

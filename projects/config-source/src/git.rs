use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use contract::config_format::FormatProblem;
use utils::secret::Secret;

use crate::repo::{ConfigRepo, Scheme};

pub const MAX_FILE_BYTES: u64 = 1 << 20;
pub const MAX_TREE_BYTES: u64 = 16 << 20;
pub const MAX_RANGE_COMMITS: usize = 500;
const FIELD: char = '\u{1f}';
const USER_VAR: &str = "CONFIG_REPO_USER";
const TOKEN_VAR: &str = "CONFIG_REPO_TOKEN";
const CREDENTIAL_HELPER: &str =
    "!f() { echo \"username=$CONFIG_REPO_USER\"; echo \"password=$CONFIG_REPO_TOKEN\"; }; f";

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
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    cmd
}

#[derive(Debug)]
pub struct Git<'a> {
    repo: &'a ConfigRepo,
    env: Vec<(OsString, OsString)>,
    credential: Option<RepoCredential>,
}

struct TreeEntry {
    path: PathBuf,
    oid: String,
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
        }
    }

    fn settings(&self) -> Vec<(String, String)> {
        let scheme = self.repo.scheme().as_str();
        let mut settings = vec![
            ("core.hooksPath".to_owned(), "/dev/null".to_owned()),
            ("core.fsmonitor".to_owned(), "false".to_owned()),
            ("core.symlinks".to_owned(), "false".to_owned()),
            ("protocol.allow".to_owned(), "never".to_owned()),
            (format!("protocol.{scheme}.allow"), "always".to_owned()),
            ("gpg.format".to_owned(), "ssh".to_owned()),
            (
                "gpg.ssh.allowedSignersFile".to_owned(),
                self.repo.allowed_signers.display().to_string(),
            ),
            ("credential.helper".to_owned(), String::new()),
        ];
        if let Some(revoked) = &self.repo.revocation_file {
            settings.push((
                "gpg.ssh.revocationFile".to_owned(),
                revoked.display().to_string(),
            ));
        }
        if self.credential.is_some() {
            settings.push(("credential.helper".to_owned(), CREDENTIAL_HELPER.to_owned()));
        }
        settings
    }

    fn command(&self) -> Command {
        let mut cmd = hermetic_command(&self.env);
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

    fn run_in(&self, dir: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
        let mut cmd = self.command();
        if let Some(dir) = dir {
            cmd.arg("-C").arg(dir);
        }
        let verb = args.first().copied().unwrap_or_default();
        let out = cmd
            .args(args)
            .output()
            .with_context(|| format!("run git {verb}"))?;
        anyhow::ensure!(
            out.status.success(),
            "git {verb} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(out.stdout)
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        let out = self.run_in(Some(&self.repo.checkout), args)?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    pub fn credential_fill(&self, request: &str) -> Result<String> {
        let mut child = self
            .command()
            .arg("-C")
            .arg(&self.repo.checkout)
            .args(["credential", "fill"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("run git credential")?;
        child
            .stdin
            .take()
            .context("git credential has no stdin")?
            .write_all(request.as_bytes())?;
        let out = child.wait_with_output()?;
        anyhow::ensure!(out.status.success(), "git credential failed");
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn head(&self) -> Result<String> {
        self.run(&["rev-parse", "--verify", "HEAD^{commit}"])
    }

    pub fn pull(&self) -> Result<String> {
        if !crate::repo::checkout_present(self.repo) {
            let checkout = self.repo.checkout.display().to_string();
            self.run_in(
                None,
                &[
                    "clone",
                    "--quiet",
                    "--branch",
                    &self.repo.branch,
                    "--single-branch",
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
        let refspec = format!("refs/heads/{}", self.repo.branch);
        self.run(&["fetch", "--quiet", "--", &self.repo.url, &refspec])?;
        self.run(&["merge", "--ff-only", "--quiet", "FETCH_HEAD"])
            .context(
                "the checkout has diverged from the configured branch; orca only fast-forwards",
            )?;
        self.head()
    }

    #[must_use]
    pub fn is_ancestor(&self, ancestor: &str, of: &str) -> bool {
        self.run(&["merge-base", "--is-ancestor", ancestor, of])
            .is_ok()
    }

    pub fn first_parent_chain(&self, base: Option<&str>, head: &str) -> Result<Vec<String>> {
        let Some(base) = base.filter(|b| self.is_ancestor(b, head)) else {
            return Ok(vec![head.to_owned()]);
        };
        let limit = format!("--max-count={}", MAX_RANGE_COMMITS + 1);
        let exclude = format!("^{base}");
        let chain: Vec<String> = self
            .run(&["rev-list", "--first-parent", &limit, head, &exclude, "--"])?
            .lines()
            .map(str::to_owned)
            .collect();
        anyhow::ensure!(
            chain.len() <= MAX_RANGE_COMMITS,
            "more than {MAX_RANGE_COMMITS} commits since the last applied commit; orca will not attribute that many"
        );
        Ok(chain)
    }

    pub fn commit(&self, sha: &str) -> Result<CommitMeta> {
        let format = ["%H", "%ae", "%G?", "%GS", "%s"].join(&FIELD.to_string());
        let out = self.run(&["log", "-1", &format!("--format={format}"), sha, "--"])?;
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
        let mut total = 0u64;
        for record in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            if let Some((entry, size)) = entry(record, &mut tree.problems) {
                total = total.saturating_add(size);
                entries.push(entry);
            }
        }
        anyhow::ensure!(
            total <= MAX_TREE_BYTES,
            "the config tree at {sha} is {total} bytes, over the {MAX_TREE_BYTES} byte limit"
        );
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
        anyhow::ensure!(child.wait()?.success(), "git cat-file failed");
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

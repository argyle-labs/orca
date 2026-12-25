use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::secret::SecretRef;

pub const SETTING: &str = "config_source.repo";
pub const DEFAULT_BRANCH: &str = "main";
pub const DEFAULT_POLL_SECS: u64 = 300;
const POLL_RANGE: std::ops::RangeInclusive<u64> = 30..=86_400;

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "The git repository that declares this fleet's configuration. orca watches it, validates and plans every new commit, and applies it or holds it for an elevated approver."
)]
pub struct ConfigRepo {
    #[schemars(description = "Clone URL: `https://`, `ssh://`, `git@host:path` or `file://`.")]
    pub url: String,
    #[schemars(description = "The branch orca applies.")]
    pub branch: String,
    #[schemars(
        description = "Absolute path of orca's working checkout. orca clones into it when it is absent."
    )]
    pub checkout: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Secret holding the push webhook's HMAC key. Without it the webhook refuses every delivery and orca relies on polling."
    )]
    pub webhook_secret: Option<SecretRef>,
    #[schemars(description = "Seconds between polls, 30 to 86400.")]
    pub poll_interval_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Absolute path of the git `allowedSignersFile` that verifies SSH-signed commits. Each principal is the email of an orca user."
    )]
    pub allowed_signers: Option<PathBuf>,
    #[schemars(
        description = "Elevated and billable changes need a commit whose signature verifies to an orca user with that authority. When false, an unsigned commit's author email is trusted instead."
    )]
    pub require_signed: bool,
}

impl ConfigRepo {
    #[must_use]
    pub const fn poll_interval(&self) -> Duration {
        Duration::from_secs(self.poll_interval_secs)
    }
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ConfigRepoUpsertArgs {
    #[arg(long)]
    #[orca(description = "Clone URL: `https://`, `ssh://`, `git@host:path` or `file://`.")]
    pub url: String,
    #[arg(long)]
    #[orca(description = "The branch orca applies. Default `main`.")]
    pub branch: Option<String>,
    #[arg(long)]
    #[orca(description = "Absolute path of orca's working checkout.")]
    pub checkout: String,
    #[arg(long)]
    #[orca(description = "Name of the secret holding the push webhook's HMAC key.")]
    pub webhook_secret: Option<String>,
    #[arg(long)]
    #[orca(description = "Seconds between polls, 30 to 86400. Default 300.")]
    pub poll_interval_secs: Option<u64>,
    #[arg(long)]
    #[orca(description = "Absolute path of the git `allowedSignersFile` for SSH-signed commits.")]
    pub allowed_signers: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Trust an unsigned commit's author email for elevated changes. Default false."
    )]
    pub allow_unsigned: Option<bool>,
}

fn url_problem(url: &str) -> Option<String> {
    let scp_like = url
        .split_once(':')
        .is_some_and(|(host, path)| host.contains('@') && !host.contains('/') && !path.is_empty());
    let schemed = ["https://", "ssh://", "file://"].iter().any(|scheme| {
        url.strip_prefix(scheme)
            .is_some_and(|rest| !rest.is_empty())
    });
    let clean = !url.chars().any(|c| c.is_whitespace() || c.is_control());
    (!(clean && (scp_like || schemed))).then(|| {
        format!("url `{url}` is not an https://, ssh://, git@host:path or file:// clone URL")
    })
}

fn branch_problem(branch: &str) -> Option<String> {
    let valid = !branch.is_empty()
        && !branch.starts_with(['-', '/', '.'])
        && !branch.ends_with(['/', '.'])
        && !branch.contains("..")
        && !branch.contains("//")
        && branch
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    (!valid).then(|| format!("branch `{branch}` is not a valid branch name"))
}

fn absolute(field: &str, path: &str, problems: &mut Vec<String>) -> PathBuf {
    let p = PathBuf::from(path);
    if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir) {
        problems.push(format!(
            "{field} `{path}` must be an absolute path without `..`"
        ));
    }
    p
}

impl TryFrom<ConfigRepoUpsertArgs> for ConfigRepo {
    type Error = Vec<String>;

    fn try_from(args: ConfigRepoUpsertArgs) -> std::result::Result<Self, Vec<String>> {
        let mut problems = Vec::new();
        let branch = args.branch.unwrap_or_else(|| DEFAULT_BRANCH.to_owned());
        problems.extend(url_problem(&args.url));
        problems.extend(branch_problem(&branch));
        let checkout = absolute("checkout", &args.checkout, &mut problems);
        let allowed_signers = args
            .allowed_signers
            .map(|p| absolute("allowedSigners", &p, &mut problems));
        let webhook_secret = args.webhook_secret.and_then(|name| {
            SecretRef::parse(name)
                .map_err(|e| problems.push(format!("webhookSecret: {e}")))
                .ok()
        });
        let poll_interval_secs = args.poll_interval_secs.unwrap_or(DEFAULT_POLL_SECS);
        if !POLL_RANGE.contains(&poll_interval_secs) {
            problems.push(format!(
                "pollIntervalSecs {poll_interval_secs} is outside {}..={}",
                POLL_RANGE.start(),
                POLL_RANGE.end()
            ));
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        Ok(Self {
            url: args.url,
            branch,
            checkout,
            webhook_secret,
            poll_interval_secs,
            allowed_signers,
            require_signed: !args.allow_unsigned.unwrap_or(false),
        })
    }
}

pub fn load(conn: &Connection) -> Result<Option<ConfigRepo>> {
    db::settings::get(conn, SETTING)?
        .map(|json| {
            serde_json::from_str(&json)
                .map_err(|e| anyhow::anyhow!("the stored config repo setting is invalid: {e}"))
        })
        .transpose()
}

pub fn save(conn: &Connection, repo: &ConfigRepo) -> Result<()> {
    db::settings::set(conn, SETTING, &serde_json::to_string(repo)?)
}

#[must_use]
pub fn checkout_present(repo: &ConfigRepo) -> bool {
    Path::new(&repo.checkout).join(".git").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(url: &str, checkout: &str) -> ConfigRepoUpsertArgs {
        ConfigRepoUpsertArgs {
            url: url.to_owned(),
            branch: None,
            checkout: checkout.to_owned(),
            webhook_secret: None,
            poll_interval_secs: None,
            allowed_signers: None,
            allow_unsigned: None,
        }
    }

    #[test]
    fn defaults_fill_in_and_signing_is_required() {
        let repo =
            ConfigRepo::try_from(args("git@git.example.net:ops/fleet.git", "/srv/fleet")).unwrap();
        assert_eq!(repo.branch, DEFAULT_BRANCH);
        assert_eq!(repo.poll_interval_secs, DEFAULT_POLL_SECS);
        assert!(repo.require_signed);
    }

    #[test]
    fn every_problem_is_reported_at_once() {
        let mut a = args("ftp://nope", "relative/path");
        a.branch = Some("bad..branch".to_owned());
        a.poll_interval_secs = Some(5);
        a.webhook_secret = Some("not a ref".to_owned());
        a.allowed_signers = Some("signers".to_owned());
        let problems = ConfigRepo::try_from(a).unwrap_err();
        assert_eq!(problems.len(), 6, "{problems:?}");
    }

    #[test]
    fn clone_urls_of_every_supported_form_pass() {
        for url in [
            "https://git.example.net/ops/fleet.git",
            "ssh://git@git.example.net/ops/fleet.git",
            "git@git.example.net:ops/fleet.git",
            "file:///tmp/fleet.git",
        ] {
            assert_eq!(url_problem(url), None, "{url}");
        }
        assert!(url_problem("https://").is_some());
        assert!(url_problem("/tmp/fleet").is_some());
    }

    #[test]
    fn the_setting_round_trips() {
        let conn = db::testing::test_conn().unwrap();
        assert_eq!(load(&conn).unwrap(), None);
        let repo = ConfigRepo::try_from(args("file:///tmp/fleet.git", "/tmp/fleet")).unwrap();
        save(&conn, &repo).unwrap();
        assert_eq!(load(&conn).unwrap(), Some(repo));
    }
}

use anyhow::{Context, Result};
use contract::change_host::{ChangeRef, ChangeRequest, ChangeStatus};
use rusqlite::{Connection, OptionalExtension, params};

use crate::fleet_docs::FleetDocument;

pub const BRANCH_PREFIX: &str = "orca/propose/";

#[derive(Debug, Clone, Copy)]
pub struct ProposableSetting {
    pub name: &'static str,
    pub document: &'static str,
    pub choices: &'static [&'static str],
}

inventory::collect!(ProposableSetting);

const PROPOSALS_SQL: &str = "CREATE TABLE IF NOT EXISTS config_source_proposals (
    id TEXT PRIMARY KEY,
    setting TEXT,
    value TEXT,
    document TEXT NOT NULL,
    branch TEXT NOT NULL,
    commit_sha TEXT NOT NULL,
    repo_url TEXT NOT NULL,
    number INTEGER NOT NULL,
    url TEXT NOT NULL,
    status TEXT NOT NULL,
    opened_at_ms INTEGER NOT NULL
)";

inventory::submit! {
    orca::SchemaFragment { name: "config_source_proposals", sql: PROPOSALS_SQL }
}

#[orca::object(args, verbatim)]
pub struct ProposeArgs {
    #[arg(long)]
    #[orca(description = "File name under `config/_fleet/`, e.g. `rollout.toml`.")]
    pub document: String,
    #[arg(long)]
    #[orca(description = "The whole new document. It must pass the document's typed validation.")]
    pub text: String,
    #[arg(long)]
    #[orca(
        description = "The commit the edit was made against; the proposal branch starts there, so a newer change to the document shows as a conflict on the forge."
    )]
    pub base: String,
    #[arg(long)]
    #[orca(description = "Title of the change request.")]
    pub title: String,
    #[arg(long)]
    #[orca(description = "The setting this change proposes, when a setting asked for it.")]
    pub setting: Option<String>,
    #[arg(long)]
    #[orca(
        description = "The value the setting would take once the change is merged and applied."
    )]
    pub value: Option<String>,
}

#[orca::object(eq)]
pub struct Proposal {
    pub id: String,
    pub document: String,
    #[orca(description = "The pushed branch carrying the commit.")]
    pub branch: String,
    pub commit: String,
    #[orca(description = "The change request a person with `admin` authority reviews and merges.")]
    pub change: ChangeRequest,
    #[orca(optional)]
    pub setting: Option<String>,
    #[orca(optional)]
    pub value: Option<String>,
}

pub fn web_url(clone_url: &str) -> Result<String> {
    let trimmed = clone_url.trim_end_matches('/').trim_end_matches(".git");
    let (host, path) = if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("ssh://"))
    {
        rest.split_once('/')
            .context("the config repo url names no repository path")?
    } else if !trimmed.contains("://")
        && let Some((user_host, path)) = trimmed.split_once(':')
        && !user_host.contains('/')
    {
        (user_host, path)
    } else {
        anyhow::bail!(
            "the config repo `{clone_url}` is not on a forge; proposals need an `https://` or `ssh://` repo"
        );
    };
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = host.split_once(':').map_or(host, |(h, _)| h);
    anyhow::ensure!(
        !host.is_empty() && !path.is_empty(),
        "the config repo url `{clone_url}` names no host or path"
    );
    Ok(format!("https://{host}/{path}"))
}

fn document(file: &str) -> Result<&'static FleetDocument> {
    inventory::iter::<FleetDocument>
        .into_iter()
        .find(|d| d.file == file)
        .with_context(|| format!("`{file}` is not a fleet document orca knows"))
}

pub fn validate(file: &str, text: &str) -> Result<()> {
    let errors = (document(file)?.validate)(text);
    anyhow::ensure!(
        errors.is_empty(),
        "the proposed {file} is invalid: {}",
        errors.join("; ")
    );
    Ok(())
}

const fn status_word(status: ChangeStatus) -> &'static str {
    match status {
        ChangeStatus::Open => "open",
        ChangeStatus::Merged => "merged",
        ChangeStatus::Closed => "closed",
    }
}

fn parse_status(word: &str) -> ChangeStatus {
    match word {
        "merged" => ChangeStatus::Merged,
        "closed" => ChangeStatus::Closed,
        _ => ChangeStatus::Open,
    }
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Proposal> {
    let number: i64 = r.get(7)?;
    let status: String = r.get(9)?;
    Ok(Proposal {
        id: r.get(0)?,
        setting: r.get(1)?,
        value: r.get(2)?,
        document: r.get(3)?,
        branch: r.get(4)?,
        commit: r.get(5)?,
        change: ChangeRequest {
            change: ChangeRef {
                repo_url: r.get(6)?,
                number: u64::try_from(number).unwrap_or_default(),
            },
            url: r.get(8)?,
            status: parse_status(&status),
        },
    })
}

const SELECT: &str = "SELECT id, setting, value, document, branch, commit_sha, repo_url, number, url, status FROM config_source_proposals";

pub fn open_proposals(conn: &Connection) -> Result<Vec<Proposal>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT} WHERE status = 'open' ORDER BY opened_at_ms"
    ))?;
    let rows = stmt.query_map([], row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn pending_for(conn: &Connection, setting: &str) -> Result<Option<Proposal>> {
    Ok(conn
        .query_row(
            &format!(
                "{SELECT} WHERE status = 'open' AND setting = ?1 ORDER BY opened_at_ms DESC LIMIT 1"
            ),
            params![setting],
            row,
        )
        .optional()?)
}

pub fn set_status(conn: &Connection, id: &str, status: ChangeStatus) -> Result<()> {
    conn.execute(
        "UPDATE config_source_proposals SET status = ?2 WHERE id = ?1",
        params![id, status_word(status)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_urls_map_to_the_forge_web_url() {
        for (clone, web) in [
            (
                "https://git.example.net/ops/fleet.git",
                "https://git.example.net/ops/fleet",
            ),
            (
                "ssh://git@git.example.net:2222/ops/fleet.git",
                "https://git.example.net/ops/fleet",
            ),
            (
                "git@git.example.net:ops/fleet.git",
                "https://git.example.net/ops/fleet",
            ),
        ] {
            assert_eq!(web_url(clone).unwrap(), web, "{clone}");
        }
        assert!(web_url("file:///srv/fleet").is_err());
    }

    inventory::submit! {
        ProposableSetting { name: "test.setting", document: "test-doc.toml", choices: &["on", "off"] }
    }
}

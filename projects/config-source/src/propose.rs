use anyhow::{Context, Result};
use contract::change_host::{ChangeProposal, ChangeRef, ChangeRequest, ChangeStatus};
use contract::plan::{ExecutionPlan, PlannedChange};
use derive_tool::orca_tool;
use rusqlite::{Connection, OptionalExtension, params};

use crate::fleet_docs::{self, FleetDocument};
use crate::git::{FileCommit, Git};
use crate::repo::ConfigRepo;
use crate::sync;

pub const BRANCH_PREFIX: &str = "orca/propose/";

#[derive(Debug, Clone, Copy)]
pub struct ProposableSetting {
    pub name: &'static str,
    pub document: &'static str,
    pub choices: &'static [&'static str],
}

inventory::collect!(ProposableSetting);

fn proposable(name: &str) -> Option<&'static ProposableSetting> {
    inventory::iter::<ProposableSetting>
        .into_iter()
        .find(|s| s.name == name)
}

fn check_setting(args: &ProposeArgs) -> Result<()> {
    match (&args.setting, &args.value) {
        (None, None) => Ok(()),
        (Some(name), Some(value)) => {
            let setting = proposable(name)
                .with_context(|| format!("`{name}` is not a setting orca declares"))?;
            anyhow::ensure!(
                setting.document == args.document,
                "`{name}` lives in {}, not {}",
                setting.document,
                args.document
            );
            anyhow::ensure!(
                setting.choices.contains(&value.as_str()),
                "`{value}` is not a choice of `{name}`"
            );
            Ok(())
        }
        _ => anyhow::bail!("`setting` and `value` go together"),
    }
}
const AUTHOR_NAME: &str = "orca";
const MAX_TITLE_LEN: usize = 200;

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
    macro_runtime::SchemaFragment { name: "config_source_proposals", sql: PROPOSALS_SQL }
}

#[derive::orca_struct(args, verbatim)]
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

#[derive::orca_struct(eq)]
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

#[derive::orca_struct(verbatim, no_clone)]
#[orca(untagged)]
pub enum ProposeOutput {
    Plan(Box<ExecutionPlan>),
    Proposed(Proposal),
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

fn check(args: &ProposeArgs) -> Result<()> {
    anyhow::ensure!(
        (1..=MAX_TITLE_LEN).contains(&args.title.len()) && !args.title.contains(char::is_control),
        "the title must be 1-{MAX_TITLE_LEN} characters without control characters"
    );
    anyhow::ensure!(
        args.base.len() == 40 && args.base.chars().all(|c| c.is_ascii_hexdigit()),
        "`base` must be a full commit id"
    );
    check_setting(args)?;
    validate(&args.document, &args.text)
}

fn document_path(file: &str) -> String {
    fleet_docs::fleet_document_path(std::path::Path::new(""), file)
        .display()
        .to_string()
}

fn plan(args: &ProposeArgs, repo_url: &str) -> Result<ExecutionPlan> {
    let path = document_path(&args.document);
    let inputs: contract::JsonAny = serde_json::to_value(args)?.into();
    Ok(ExecutionPlan::generic("config.source.propose", inputs.clone())
        .detailed(
            format!("Propose a change to {path} for review on {repo_url}"),
            vec![
                PlannedChange::new(&path, "commit")
                    .with_detail(format!("on a new branch from {}", args.base)),
                PlannedChange::new(repo_url, "open change request").with_detail(format!(
                    "{}; nothing changes until a person with `admin` authority merges it and the merged commit is applied",
                    args.title
                )),
            ],
        )
        .replaying(inputs))
}

fn body(args: &ProposeArgs, actor: &str) -> String {
    let path = document_path(&args.document);
    let wanted = match (&args.setting, &args.value) {
        (Some(setting), Some(value)) => format!("Sets `{setting}` to `{value}`.\n\n"),
        _ => String::new(),
    };
    format!(
        "{wanted}Proposed by {actor} through orca. The commit is unsigned and orca's own identity carries no authority. Merge it with a merge commit (no fast-forward, squash or rebase) signed by a bound `admin` signer; the config pipeline applies it only then, and only while this commit changes nothing but `{path}`."
    )
}

struct Pushed {
    branch: String,
    commit: String,
    repo_url: String,
    base_branch: String,
}

fn push(repo: &ConfigRepo, git: &Git<'_>, args: &ProposeArgs, id: &str) -> Result<Pushed> {
    let system = db::pool::Db::process().read(sync::local_system)?;
    let email = crate::authority::proposal_email(&system);
    let path = document_path(&args.document);
    let commit = git.commit_file(FileCommit {
        base: &args.base,
        path: &path,
        text: &args.text,
        message: &args.title,
        author_name: AUTHOR_NAME,
        author_email: &email,
    })?;
    let branch = format!("{BRANCH_PREFIX}{id}");
    git.push_branch(&commit, &branch)?;
    Ok(Pushed {
        branch,
        commit,
        repo_url: web_url(&repo.url)?,
        base_branch: repo.branch.clone(),
    })
}

fn record(conn: &Connection, p: &Proposal) -> Result<()> {
    conn.execute(
        "INSERT INTO config_source_proposals (id, setting, value, document, branch, commit_sha, repo_url, number, url, status, opened_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            p.id,
            p.setting,
            p.value,
            p.document,
            p.branch,
            p.commit,
            p.change.change.repo_url,
            i64::try_from(p.change.change.number).unwrap_or(i64::MAX),
            p.change.url,
            status_word(p.change.status),
            utils::time::now_millis_since_epoch(),
        ],
    )?;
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

pub async fn refresh_open() -> Result<()> {
    let open = db::pool::Db::process().read(open_proposals)?;
    if open.is_empty() {
        return Ok(());
    }
    let host = contract::change_host::select_host(None)?;
    for p in open {
        match host.status(p.change.change.clone()).await {
            Ok(now) if now.status != p.change.status => {
                db::pool::Db::process().write(|c| set_status(c, &p.id, now.status))?;
            }
            Ok(_) => {}
            Err(e) => tracing::debug!(proposal = %p.id, "change request status unknown: {e:#}"),
        }
    }
    Ok(())
}

#[orca_tool(
    id = "019f8d43-6e5c-7f0a-9b32-4c5d6e7f8093",
    domain = "config.source",
    verb = "propose",
    role = "admin",
    local_only = true,
    execute_gated = false,
    dry_run_aware = true,
    description = "Propose a change to a fleet document under `config/_fleet/` for review: validate the new document against its typed schema, commit it on a new `orca/propose/<id>` branch from `base` as orca's own unsigned, non-admin identity, push the branch, and open a change request on the config repo's forge through the registered change host. Nothing changes until a person with `admin` authority merges it with a signed commit and the config pipeline applies it. `dryRun` validates and plans without writing."
)]
async fn config_source_propose(
    args: ProposeArgs,
    ctx: &contract::ToolCtx,
) -> Result<ProposeOutput> {
    check(&args)?;
    let repo = db::pool::Db::process().read(sync::configured)?;
    anyhow::ensure!(
        repo.require_signed,
        "proposals need a config repo that requires signed commits: with unsigned commits allowed, a merged proposal would apply without an admin's signature"
    );
    let repo_url = web_url(&repo.url)?;
    if ctx.dry_run() {
        return Ok(ProposeOutput::Plan(Box::new(plan(&args, &repo_url)?)));
    }
    let host = contract::change_host::select_host(None)?;
    let actor = ctx
        .caller()
        .map_or_else(|| sync::WATCHER.to_owned(), |c| c.username);
    let id = utils::id::new();
    let env = ctx.config.env.clone();
    let pushed = {
        let (args, id) = (args.clone(), id.clone());
        tokio::task::spawn_blocking(move || {
            sync::serialized(|| {
                let git = sync::open_git(&repo, &env)?;
                push(&repo, &git, &args, &id)
            })
        })
        .await??
    };
    let change = host
        .open(ChangeProposal {
            repo_url: pushed.repo_url,
            head: pushed.branch.clone(),
            base: pushed.base_branch,
            title: args.title.clone(),
            body: body(&args, &actor),
        })
        .await?;
    let proposal = Proposal {
        id,
        document: args.document,
        branch: pushed.branch,
        commit: pushed.commit,
        change,
        setting: args.setting,
        value: args.value,
    };
    db::pool::Db::process().write(|c| record(c, &proposal))?;
    Ok(ProposeOutput::Proposed(proposal))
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

    fn args(base: &str) -> ProposeArgs {
        ProposeArgs {
            document: "nothing-known.toml".into(),
            text: String::new(),
            base: base.into(),
            title: "Set updates".into(),
            setting: Some("updates.auto".into()),
            value: Some("auto".into()),
        }
    }

    #[test]
    fn a_proposal_needs_a_full_base_commit_and_a_known_document() {
        assert!(check(&args("abc")).is_err());
        let unknown = check(&ProposeArgs {
            setting: None,
            value: None,
            ..args(&"a".repeat(40))
        })
        .unwrap_err();
        assert!(format!("{unknown:#}").contains("not a fleet document"));
    }

    #[test]
    fn the_body_says_what_the_setting_becomes_and_how_it_lands() {
        let b = body(&args(&"a".repeat(40)), "maria");
        assert!(b.starts_with("Sets `updates.auto` to `auto`."));
        assert!(b.contains(
            "merge commit (no fast-forward, squash or rebase) signed by a bound `admin` signer"
        ));
        assert!(b.contains("config/_fleet/nothing-known.toml"));
    }

    #[test]
    fn a_recorded_proposal_stays_pending_until_its_change_request_is_merged() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(PROPOSALS_SQL).unwrap();
        let p = Proposal {
            id: "p1".into(),
            document: "rollout.toml".into(),
            branch: format!("{BRANCH_PREFIX}p1"),
            commit: "c".repeat(40),
            change: ChangeRequest {
                change: ChangeRef {
                    repo_url: "https://g/o/r".into(),
                    number: 7,
                },
                url: "https://g/o/r/pulls/7".into(),
                status: ChangeStatus::Open,
            },
            setting: Some("updates.auto".into()),
            value: Some("auto".into()),
        };
        record(&conn, &p).unwrap();
        assert_eq!(pending_for(&conn, "updates.auto").unwrap(), Some(p));
        assert_eq!(open_proposals(&conn).unwrap().len(), 1);
        set_status(&conn, "p1", ChangeStatus::Merged).unwrap();
        assert_eq!(pending_for(&conn, "updates.auto").unwrap(), None);
        assert!(open_proposals(&conn).unwrap().is_empty());
    }

    #[test]
    fn the_plan_names_the_commit_and_the_change_request_and_replays_the_reviewed_text() {
        let a = args(&"a".repeat(40));
        let p = plan(&a, "https://g/o/r").unwrap();
        assert!(p.detailed);
        assert_eq!(p.changes.len(), 2);
        assert_eq!(p.changes[0].target, "config/_fleet/nothing-known.toml");
        assert_eq!(p.changes[1].action, "open change request");
        let replay = p.replay.unwrap();
        assert_eq!(replay.0["base"], serde_json::json!("a".repeat(40)));
        assert_eq!(replay.0["setting"], serde_json::json!("updates.auto"));
    }

    inventory::submit! {
        ProposableSetting { name: "test.setting", document: "test-doc.toml", choices: &["on", "off"] }
    }

    #[test]
    fn a_setting_must_be_declared_for_its_document_and_take_one_of_its_choices() {
        let with = |setting: Option<&str>, value: Option<&str>, document: &str| ProposeArgs {
            document: document.into(),
            setting: setting.map(str::to_owned),
            value: value.map(str::to_owned),
            ..args(&"a".repeat(40))
        };
        assert!(check_setting(&with(Some("test.setting"), Some("on"), "test-doc.toml")).is_ok());
        assert!(check_setting(&with(None, None, "test-doc.toml")).is_ok());
        assert!(
            check_setting(&with(Some("test.setting"), Some("maybe"), "test-doc.toml")).is_err()
        );
        assert!(check_setting(&with(Some("test.setting"), Some("on"), "rollout.toml")).is_err());
        assert!(check_setting(&with(Some("nothing.here"), Some("on"), "test-doc.toml")).is_err());
        assert!(check_setting(&with(Some("test.setting"), None, "test-doc.toml")).is_err());
        assert!(check_setting(&with(None, Some("on"), "test-doc.toml")).is_err());
    }
}

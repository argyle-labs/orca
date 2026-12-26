use std::ffi::OsString;
use std::sync::{LazyLock, Mutex, PoisonError};

use anyhow::{Context, Result};
use contract::config::OrcaEnv;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::secret::Secret;

use crate::authority::Approver;
use crate::git::{Git, RepoCredential};
use crate::pipeline::{self, RunReport, RunRequest};
use crate::repo::{self, ConfigRepo};
use crate::store::{self, PipelineStep};

pub const WATCHER: &str = "config.source";

static SERIAL: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub fn local_system(conn: &Connection) -> Result<String> {
    let id = db::config_store::local_system_id(conn);
    anyhow::ensure!(
        !id.is_empty(),
        "this system has no id yet; start the daemon once"
    );
    Ok(id)
}

pub fn configured(conn: &Connection) -> Result<ConfigRepo> {
    repo::load(conn)?
        .context("no config repo is configured; set one with `orca config source repo upsert`")
}

pub fn credential(conn: &Connection, repo: &ConfigRepo) -> Result<Option<RepoCredential>> {
    let Some(name) = repo.credential.as_ref() else {
        return Ok(None);
    };
    let reply = secrets::exec_secret_op(
        conn,
        &secrets::Principal::Core,
        &plugin_abi::SecretOp::Get {
            name: name.as_str().to_owned(),
        },
    )?;
    let token = reply
        .value
        .filter(|v| !v.is_empty())
        .with_context(|| format!("the config repo credential `{name}` has no value"))?;
    Ok(Some(RepoCredential {
        username: repo.credential_username.clone(),
        token: Secret::new(token),
    }))
}

#[must_use]
pub fn child_env(env: &OrcaEnv) -> Vec<(OsString, OsString)> {
    env.network_tool_child_env().into_vars()
}

pub fn open_git<'a>(repo: &'a ConfigRepo, env: &OrcaEnv) -> Result<Git<'a>> {
    let credential = db::pool::Db::process().read(|conn| credential(conn, repo))?;
    Ok(Git::new(repo, child_env(env), credential))
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The commit this system had applied before the sync.")]
    pub previous: Option<String>,
    pub head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "What the new commit did. Absent when the head was already applied, is held, or was already rejected."
    )]
    pub run: Option<RunReport>,
}

#[derive(Debug)]
pub struct Sync<'a> {
    pub actor: &'a str,
    pub approver: Option<Approver>,
    pub reviewed: Option<&'a str>,
    pub dry_run: bool,
}

pub fn pull(git: &Git<'_>, repo: &ConfigRepo, actor: &str) -> Result<String> {
    let before = repo::checkout_present(repo)
        .then(|| git.head().ok())
        .flatten();
    let head = git.pull()?;
    if before.as_deref() != Some(head.as_str()) {
        let detail = format!(
            "{} -> {head}",
            before.as_deref().unwrap_or("(new checkout)")
        );
        db::pool::Db::process()
            .write(|conn| store::record(conn, &head, PipelineStep::Pull, actor, &detail))?;
    }
    Ok(head)
}

fn request<'a>(local: &'a str, head: &'a str, repo: &ConfigRepo, sync: Sync<'a>) -> RunRequest<'a> {
    RunRequest {
        local,
        head,
        approver: sync.approver,
        reviewed: sync.reviewed,
        actor: sync.actor,
        dry_run: sync.dry_run,
        require_signed: repo.require_signed,
    }
}

pub fn run_head(
    conn: &Connection,
    git: &Git<'_>,
    repo: &ConfigRepo,
    head: &str,
    sync: Sync<'_>,
) -> Result<RunReport> {
    let local = local_system(conn)?;
    pipeline::run(conn, git, &request(&local, head, repo, sync))
}

pub fn run_pooled(
    git: &Git<'_>,
    repo: &ConfigRepo,
    head: &str,
    sync: Sync<'_>,
) -> Result<RunReport> {
    let db = db::pool::Db::process();
    let local = db.read(local_system)?;
    let req = request(&local, head, repo, sync);
    for _ in 0..pipeline::PLAN_ATTEMPTS {
        let prepared = db.read(|conn| pipeline::prepare(conn, git, &req))?;
        if let Some(report) = db.write(|conn| pipeline::finish(conn, &prepared, &req))? {
            return Ok(report);
        }
    }
    Err(pipeline::PlanMoved.into())
}

pub fn settled(conn: &Connection, head: &str) -> Result<bool> {
    Ok(store::applied_commit(conn)?.as_deref() == Some(head)
        || store::held(conn)?.is_some_and(|h| h.plan.commit == head)
        || store::refused_commit(conn)?.as_deref() == Some(head))
}

pub fn settle_failure(conn: &Connection, head: &str, actor: &str, e: &anyhow::Error) -> Result<()> {
    if e.is::<pipeline::PlanMoved>() {
        return Ok(());
    }
    if pipeline::transient(e) {
        return pipeline::retry_or_refuse(conn, head, actor, e);
    }
    if store::refused_commit(conn)?.as_deref() != Some(head) {
        store::set_refused(conn, head)?;
        store::record(conn, head, PipelineStep::Fail, actor, &format!("{e:#}"))?;
    }
    Ok(())
}

pub fn sync(actor: &str, env: &OrcaEnv) -> Result<SyncReport> {
    serialized(|| {
        let db = db::pool::Db::process();
        let repo = db.read(configured)?;
        let git = open_git(&repo, env)?;
        let head = pull(&git, &repo, actor)?;
        let (previous, settled) =
            db.read(|conn| Ok((store::applied_commit(conn)?, settled(conn, &head)?)))?;
        let run = if settled {
            None
        } else {
            let sync = Sync {
                actor,
                approver: None,
                reviewed: None,
                dry_run: false,
            };
            match run_pooled(&git, &repo, &head, sync) {
                Ok(report) => Some(report),
                Err(e) => {
                    db.write(|conn| settle_failure(conn, &head, actor, &e))?;
                    return Err(e);
                }
            }
        };
        Ok(SyncReport {
            previous,
            head,
            run,
        })
    })
}

pub fn serialized<R>(f: impl FnOnce() -> Result<R>) -> Result<R> {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    f()
}

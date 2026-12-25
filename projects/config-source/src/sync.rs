use std::sync::{LazyLock, Mutex, PoisonError};

use anyhow::{Context, Result};
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authority::{self, Approver, CommitIdentity};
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

pub fn identity(conn: &Connection, repo: &ConfigRepo, sha: &str) -> Result<CommitIdentity> {
    let meta = crate::git::commit(repo, sha)?;
    authority::identify(conn, &meta, repo.require_signed)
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
        description = "What the new commit did. Absent when the head was already applied or is already held."
    )]
    pub run: Option<RunReport>,
}

#[derive(Debug)]
pub struct Sync<'a> {
    pub actor: &'a str,
    pub approver: Option<Approver>,
    pub dry_run: bool,
}

pub fn pull(repo: &ConfigRepo, actor: &str) -> Result<String> {
    let before = repo::checkout_present(repo)
        .then(|| crate::git::head(repo).ok())
        .flatten();
    let head = crate::git::pull(repo)?;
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

pub fn run_head(
    conn: &Connection,
    repo: &ConfigRepo,
    head: &str,
    sync: Sync<'_>,
) -> Result<RunReport> {
    let local = local_system(conn)?;
    let identity = identity(conn, repo, head)?;
    pipeline::run(
        conn,
        RunRequest {
            local: &local,
            root: &repo.checkout,
            identity,
            approver: sync.approver,
            actor: sync.actor,
            dry_run: sync.dry_run,
        },
    )
}

pub fn sync(actor: &str) -> Result<SyncReport> {
    serialized(|| sync_now(actor))
}

fn sync_now(actor: &str) -> Result<SyncReport> {
    let repo = db::pool::Db::process().read(configured)?;
    let head = pull(&repo, actor)?;
    db::pool::Db::process().write(|conn| {
        let previous = store::applied_commit(conn)?;
        let waiting = store::held(conn)?.is_some_and(|h| h.plan.commit == head);
        let run = (previous.as_deref() != Some(head.as_str()) && !waiting)
            .then(|| {
                run_head(
                    conn,
                    &repo,
                    &head,
                    Sync {
                        actor,
                        approver: None,
                        dry_run: false,
                    },
                )
            })
            .transpose()?;
        Ok(SyncReport {
            previous,
            head: head.clone(),
            run,
        })
    })
}

pub fn serialized<R>(f: impl FnOnce() -> Result<R>) -> Result<R> {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    f()
}

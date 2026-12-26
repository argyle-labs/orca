use anyhow::{Context, Result};
use contract::config_format::ObjectKey;
use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authority::RequiredAuthority;
use crate::pipeline::HeldPlan;

const STATE_SQL: &str = "CREATE TABLE IF NOT EXISTS config_source_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    applied_commit TEXT,
    held_json TEXT,
    refused_commit TEXT
)";

const APPROVALS_SQL: &str = "DROP TABLE IF EXISTS config_source_approvals;
CREATE TABLE IF NOT EXISTS config_source_grants (
    commit_sha TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    username TEXT NOT NULL,
    authority TEXT NOT NULL,
    approved_at_ms INTEGER NOT NULL
)";

const DELIVERIES_SQL: &str = "CREATE TABLE IF NOT EXISTS config_source_deliveries (
    id TEXT PRIMARY KEY,
    at_ms INTEGER NOT NULL
)";

const EVENTS_SQL: &str = "CREATE TABLE IF NOT EXISTS config_source_events (
    id TEXT PRIMARY KEY,
    at_ms INTEGER NOT NULL,
    commit_sha TEXT NOT NULL,
    step TEXT NOT NULL,
    actor TEXT NOT NULL,
    detail TEXT NOT NULL
)";

const OBJECTS_SQL: &str = "CREATE TABLE IF NOT EXISTS config_source_objects (
    host_owner TEXT NOT NULL,
    noun TEXT NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    commit_sha TEXT NOT NULL,
    applied_at_ms INTEGER NOT NULL,
    PRIMARY KEY (host_owner, noun, name)
)";

const RETRIES_SQL: &str = "DROP TABLE IF EXISTS config_source_moves;
CREATE TABLE IF NOT EXISTS config_source_retries (
    id TEXT PRIMARY KEY,
    commit_sha TEXT NOT NULL UNIQUE,
    count INTEGER NOT NULL
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: "config_source_state", sql: STATE_SQL }
}
inventory::submit! {
    macro_runtime::SchemaFragment { name: "config_source_retries", sql: RETRIES_SQL }
}
inventory::submit! {
    macro_runtime::SchemaFragment { name: "config_source_events", sql: EVENTS_SQL }
}
inventory::submit! {
    macro_runtime::SchemaFragment { name: "config_source_objects", sql: OBJECTS_SQL }
}
inventory::submit! {
    macro_runtime::SchemaFragment { name: "config_source_grants", sql: APPROVALS_SQL }
}
inventory::submit! {
    macro_runtime::SchemaFragment { name: "config_source_deliveries", sql: DELIVERIES_SQL }
}

const EVENT_RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;
const DELIVERY_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "One step of the config repo pipeline.")]
pub enum PipelineStep {
    #[schemars(description = "A push webhook delivery was accepted.")]
    Webhook,
    #[schemars(description = "The checkout was fast-forwarded.")]
    Pull,
    #[schemars(description = "The commit failed validation; nothing was applied.")]
    Reject,
    #[schemars(description = "The commit was planned.")]
    Plan,
    #[schemars(
        description = "The plan needs more authority than the commit carries and waits for an approver."
    )]
    Hold,
    #[schemars(description = "The plan was applied.")]
    Apply,
    #[schemars(description = "Applying the plan failed and was rolled back.")]
    Fail,
    #[schemars(description = "A signing principal was bound to or unbound from an orca user.")]
    Signer,
    #[schemars(
        description = "The config repo setting moved to another url or branch; applied state, holds, approvals and provenance were cleared."
    )]
    Reset,
}

impl PipelineStep {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Pull => "pull",
            Self::Reject => "reject",
            Self::Plan => "plan",
            Self::Hold => "hold",
            Self::Apply => "apply",
            Self::Fail => "fail",
            Self::Signer => "signer",
            Self::Reset => "reset",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [
            Self::Webhook,
            Self::Pull,
            Self::Reject,
            Self::Plan,
            Self::Hold,
            Self::Apply,
            Self::Fail,
            Self::Signer,
            Self::Reset,
        ]
        .into_iter()
        .find(|step| step.as_str() == s)
    }
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One audited step of the config repo pipeline.")]
pub struct SourceEvent {
    #[schemars(description = "UUIDv7.")]
    pub id: String,
    pub at_ms: i64,
    pub commit: String,
    pub step: PipelineStep,
    #[schemars(
        description = "Who the step acted for: an orca username, `config.source` for the watcher, or `webhook`."
    )]
    pub actor: String,
    pub detail: String,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Where a live object was declared: the file and the commit that applied it."
)]
pub struct ObjectSource {
    #[serde(flatten)]
    pub key: ObjectKey,
    pub path: String,
    pub commit: String,
    pub applied_at_ms: i64,
}

pub fn record(
    conn: &Connection,
    commit: &str,
    step: PipelineStep,
    actor: &str,
    detail: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO config_source_events (id, at_ms, commit_sha, step, actor, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            utils::id::new(),
            utils::time::now_millis_since_epoch(),
            commit,
            step.as_str(),
            actor,
            detail
        ],
    )?;
    conn.execute(
        "DELETE FROM config_source_events
         WHERE at_ms < ?1 AND step NOT IN ('apply', 'hold', 'fail', 'signer', 'reset')",
        params![utils::time::now_millis_since_epoch() - EVENT_RETENTION_MS],
    )?;
    Ok(())
}

pub fn first_delivery(conn: &Connection, id: &str) -> Result<bool> {
    let now = utils::time::now_millis_since_epoch();
    conn.execute(
        "DELETE FROM config_source_deliveries WHERE at_ms < ?1",
        params![now - DELIVERY_RETENTION_MS],
    )?;
    Ok(conn.execute(
        "INSERT OR IGNORE INTO config_source_deliveries (id, at_ms) VALUES (?1, ?2)",
        params![id, now],
    )? > 0)
}

pub fn delivery_seen(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM config_source_deliveries WHERE id = ?1 AND at_ms >= ?2)",
        params![
            id,
            utils::time::now_millis_since_epoch() - DELIVERY_RETENTION_MS
        ],
        |r| r.get(0),
    )?)
}

pub fn approve(
    conn: &Connection,
    commit: &str,
    approver: &crate::authority::Approver,
    level: RequiredAuthority,
) -> Result<()> {
    if approved_level(conn, commit)?.is_some_and(|existing| existing >= level) {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO config_source_grants (commit_sha, user_id, username, authority, approved_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(commit_sha) DO UPDATE SET
             user_id = excluded.user_id,
             username = excluded.username,
             authority = excluded.authority,
             approved_at_ms = excluded.approved_at_ms",
        params![
            commit,
            approver.user_id,
            approver.username,
            level.as_str(),
            utils::time::now_millis_since_epoch()
        ],
    )?;
    Ok(())
}

pub fn approved_level(conn: &Connection, commit: &str) -> Result<Option<RequiredAuthority>> {
    let level = conn
        .query_row(
            "SELECT authority FROM config_source_grants WHERE commit_sha = ?1",
            params![commit],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    Ok(level.and_then(|l| match l.as_str() {
        "billable" => Some(RequiredAuthority::Billable),
        "elevated" => Some(RequiredAuthority::Elevated),
        "admin" => Some(RequiredAuthority::Admin),
        _ => None,
    }))
}

pub fn forget_repository(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DELETE FROM config_source_state;
         DELETE FROM config_source_grants;
         DELETE FROM config_source_retries;
         DELETE FROM config_source_objects;",
    )?;
    Ok(())
}

pub fn retried(conn: &Connection, commit: &str) -> Result<u32> {
    conn.execute(
        "DELETE FROM config_source_retries WHERE commit_sha <> ?1",
        params![commit],
    )?;
    conn.execute(
        "INSERT INTO config_source_retries (id, commit_sha, count) VALUES (?1, ?2, 1)
         ON CONFLICT(commit_sha) DO UPDATE SET count = count + 1",
        params![utils::id::new(), commit],
    )?;
    Ok(conn.query_row(
        "SELECT count FROM config_source_retries WHERE commit_sha = ?1",
        params![commit],
        |r| r.get(0),
    )?)
}

pub fn clear_retries(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM config_source_retries", [])?;
    Ok(())
}

pub fn refused_commit(conn: &Connection) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT refused_commit FROM config_source_state WHERE id = 1",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

pub fn set_refused(conn: &Connection, commit: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO config_source_state (id, refused_commit) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET refused_commit = excluded.refused_commit",
        params![commit],
    )?;
    Ok(())
}

pub fn events(conn: &Connection, limit: u32) -> Result<Vec<SourceEvent>> {
    let mut stmt = conn.prepare(
        "SELECT id, at_ms, commit_sha, step, actor, detail
         FROM config_source_events ORDER BY at_ms DESC, id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |r| {
        let step: String = r.get(3)?;
        Ok(SourceEvent {
            id: r.get(0)?,
            at_ms: r.get(1)?,
            commit: r.get(2)?,
            step: PipelineStep::parse(&step).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    format!("unknown step {step:?}").into(),
                )
            })?,
            actor: r.get(4)?,
            detail: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn applied_commit(conn: &Connection) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT applied_commit FROM config_source_state WHERE id = 1",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

pub fn held(conn: &Connection) -> Result<Option<HeldPlan>> {
    let json = conn
        .query_row(
            "SELECT held_json FROM config_source_state WHERE id = 1",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    json.map(|j| serde_json::from_str(&j).context("the held config repo plan is unreadable"))
        .transpose()
}

pub fn set_applied(conn: &Connection, commit: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO config_source_state (id, applied_commit, held_json, refused_commit)
         VALUES (1, ?1, NULL, NULL)
         ON CONFLICT(id) DO UPDATE SET
             applied_commit = excluded.applied_commit,
             held_json = NULL,
             refused_commit = NULL",
        params![commit],
    )?;
    Ok(())
}

pub fn set_held(conn: &Connection, plan: Option<&HeldPlan>) -> Result<()> {
    let json = plan.map(serde_json::to_string).transpose()?;
    conn.execute(
        "INSERT INTO config_source_state (id, applied_commit, held_json) VALUES (1, NULL, ?1)
         ON CONFLICT(id) DO UPDATE SET held_json = excluded.held_json",
        params![json],
    )?;
    Ok(())
}

pub fn objects(conn: &Connection) -> Result<Vec<ObjectSource>> {
    let mut stmt = conn.prepare(
        "SELECT host_owner, noun, name, path, commit_sha, applied_at_ms
         FROM config_source_objects ORDER BY host_owner, noun, name",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ObjectSource {
            key: ObjectKey {
                host_owner: r.get(0)?,
                noun: r.get(1)?,
                name: r.get(2)?,
            },
            path: r.get(3)?,
            commit: r.get(4)?,
            applied_at_ms: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn set_object(conn: &Connection, key: &ObjectKey, path: &str, commit: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO config_source_objects (host_owner, noun, name, path, commit_sha, applied_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(host_owner, noun, name) DO UPDATE SET
             path = excluded.path,
             commit_sha = excluded.commit_sha,
             applied_at_ms = excluded.applied_at_ms",
        params![
            key.host_owner,
            key.noun,
            key.name,
            path,
            commit,
            utils::time::now_millis_since_epoch()
        ],
    )?;
    Ok(())
}

pub fn drop_object(conn: &Connection, key: &ObjectKey) -> Result<()> {
    conn.execute(
        "DELETE FROM config_source_objects WHERE host_owner = ?1 AND noun = ?2 AND name = ?3",
        params![key.host_owner, key.noun, key.name],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approvals_without_a_level_are_dropped_with_their_table() {
        let conn = db::testing::test_conn().unwrap();
        conn.execute_batch(
            "CREATE TABLE config_source_approvals (commit_sha TEXT PRIMARY KEY, user_id TEXT, username TEXT, approved_at_ms INTEGER);
             INSERT INTO config_source_approvals VALUES ('c-1', 'u', 'user-1', 0);",
        )
        .unwrap();
        conn.execute_batch(APPROVALS_SQL).unwrap();
        let legacy: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'config_source_approvals'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy, 0);
        assert_eq!(approved_level(&conn, "c-1").unwrap(), None);
    }

    #[test]
    fn retries_are_keyed_by_a_uuidv7_and_counted_per_head() {
        let conn = db::testing::test_conn().unwrap();
        assert_eq!(retried(&conn, "c-1").unwrap(), 1);
        assert_eq!(retried(&conn, "c-1").unwrap(), 2);
        assert_eq!(retried(&conn, "c-2").unwrap(), 1);
        let ids: Vec<String> = conn
            .prepare("SELECT id FROM config_source_retries")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(ids.len(), 1);
        assert!(ids.iter().all(|id| utils::id::is_uuidv7(id)), "{ids:?}");
    }

    #[test]
    fn a_grant_is_never_downgraded() {
        let conn = db::testing::test_conn().unwrap();
        let approver = crate::authority::Approver {
            user_id: "u".to_owned(),
            username: "user-1".to_owned(),
            role: "super-admin".to_owned(),
        };
        approve(&conn, "c-1", &approver, RequiredAuthority::Elevated).unwrap();
        approve(&conn, "c-1", &approver, RequiredAuthority::Admin).unwrap();
        assert_eq!(
            approved_level(&conn, "c-1").unwrap(),
            Some(RequiredAuthority::Elevated)
        );
        approve(&conn, "c-1", &approver, RequiredAuthority::Billable).unwrap();
        assert_eq!(
            approved_level(&conn, "c-1").unwrap(),
            Some(RequiredAuthority::Billable)
        );
    }
}

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const SIGNERS_SQL: &str = "CREATE TABLE IF NOT EXISTS config_source_signers (
    id TEXT PRIMARY KEY,
    principal TEXT NOT NULL UNIQUE,
    user_id TEXT NOT NULL,
    bound_at_ms INTEGER NOT NULL,
    bound_by TEXT NOT NULL
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: "config_source_signers", sql: SIGNERS_SQL }
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Binds a signing principal from the allowed-signers file to the orca user whose authority its signed commits carry. Kept on this system only; it never replicates."
)]
pub struct SignerBinding {
    #[schemars(description = "UUIDv7.")]
    pub id: String,
    #[schemars(description = "The principal git reports for a verified signature.")]
    pub principal: String,
    #[schemars(description = "Id of the orca user, a UUIDv7.")]
    pub user_id: String,
    pub bound_at_ms: i64,
    #[schemars(description = "The operator who made the binding.")]
    pub bound_by: String,
}

fn valid_principal(principal: &str) -> bool {
    (1..=256).contains(&principal.len())
        && !principal
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == ',')
}

fn ensure_principal(principal: &str) -> Result<()> {
    anyhow::ensure!(
        valid_principal(principal),
        "a principal is 1 to 256 characters with no whitespace, control character or comma"
    );
    Ok(())
}

pub fn bind(conn: &Connection, principal: &str, user_id: &str, by: &str) -> Result<SignerBinding> {
    ensure_principal(principal)?;
    anyhow::ensure!(utils::id::is_uuidv7(user_id), "userId must be a UUIDv7");
    anyhow::ensure!(
        identities::users::find_by_id(conn, user_id)?.is_some(),
        "no orca user has id {user_id}"
    );
    let previous = get(conn, principal)?.map(|b| b.user_id);
    let id = utils::id::new();
    conn.execute(
        "INSERT INTO config_source_signers (id, principal, user_id, bound_at_ms, bound_by)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(principal) DO UPDATE SET
             user_id = excluded.user_id,
             bound_at_ms = excluded.bound_at_ms,
             bound_by = excluded.bound_by",
        params![
            id,
            principal,
            user_id,
            utils::time::now_millis_since_epoch(),
            by
        ],
    )?;
    crate::store::record(
        conn,
        "",
        crate::store::PipelineStep::Signer,
        by,
        &format!(
            "bound {principal}: {} -> {user_id}",
            previous.as_deref().unwrap_or("(none)")
        ),
    )?;
    get(conn, principal)?.ok_or_else(|| anyhow::anyhow!("binding for {principal} vanished"))
}

pub fn unbind(conn: &Connection, principal: &str, by: &str) -> Result<bool> {
    ensure_principal(principal)?;
    let previous = get(conn, principal)?.map(|b| b.user_id);
    let removed = conn.execute(
        "DELETE FROM config_source_signers WHERE principal = ?1",
        params![principal],
    )? > 0;
    if let Some(previous) = previous {
        crate::store::record(
            conn,
            "",
            crate::store::PipelineStep::Signer,
            by,
            &format!("unbound {principal}: {previous} -> (none)"),
        )?;
    }
    Ok(removed)
}

pub fn get(conn: &Connection, principal: &str) -> Result<Option<SignerBinding>> {
    Ok(conn
        .query_row(
            "SELECT id, principal, user_id, bound_at_ms, bound_by
             FROM config_source_signers WHERE principal = ?1",
            params![principal],
            row,
        )
        .optional()?)
}

pub fn list(conn: &Connection) -> Result<Vec<SignerBinding>> {
    let mut stmt = conn.prepare(
        "SELECT id, principal, user_id, bound_at_ms, bound_by
         FROM config_source_signers ORDER BY principal",
    )?;
    let rows = stmt.query_map([], row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SignerBinding> {
    Ok(SignerBinding {
        id: r.get(0)?,
        principal: r.get(1)?,
        user_id: r.get(2)?,
        bound_at_ms: r.get(3)?,
        bound_by: r.get(4)?,
    })
}

pub fn user_for(conn: &Connection, principal: &str) -> Result<Option<identities::users::User>> {
    let Some(binding) = get(conn, principal)? else {
        return Ok(None);
    };
    identities::users::find_by_id(conn, &binding.user_id)
}

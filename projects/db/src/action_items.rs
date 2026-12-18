//! Pending operator actions. Raising the same `dedup_key` while one is open
//! (pending or running) refreshes that item and keeps its id and state.

use anyhow::{Result, anyhow};
use contract::{ActionItem, ActionState, ManualSteps};
use rusqlite::{Connection, OptionalExtension, Row, params};

const COLUMNS: &str = "id, dedup_key, tool, code, detail, steps, state, outcome, created_at, \
     updated_at, principal, role";

fn from_row(r: &Row<'_>) -> rusqlite::Result<ActionItem> {
    let steps: String = r.get(5)?;
    let state: String = r.get(6)?;
    let bad = |col: &str, e: String| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("action_items.{col}: {e}").into(),
        )
    };
    Ok(ActionItem {
        id: r.get(0)?,
        dedup_key: r.get(1)?,
        tool: r.get(2)?,
        code: r.get(3)?,
        detail: r.get(4)?,
        steps: serde_json::from_str::<ManualSteps>(&steps)
            .map_err(|e| bad("steps", e.to_string()))?,
        state: ActionState::parse(&state).ok_or_else(|| bad("state", state.clone()))?,
        outcome: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        principal: r.get(10)?,
        role: r.get(11)?,
    })
}

/// Insert a pending item, or refresh the pending one with the same key.
/// Returns the stored item.
#[derive(Debug)]
pub struct Raise<'a> {
    pub dedup_key: &'a str,
    pub tool: &'a str,
    pub code: Option<&'a str>,
    pub detail: &'a str,
    pub steps: &'a ManualSteps,
    /// The caller of the blocked call and their role.
    pub caller: Option<(&'a str, &'a str)>,
}

pub fn raise(conn: &Connection, r: Raise<'_>) -> Result<ActionItem> {
    let Raise {
        dedup_key,
        tool,
        code,
        detail,
        steps,
        caller,
    } = r;
    let (principal, role) = caller.unzip();
    let now = utils::time::now_millis_since_epoch();
    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM action_items WHERE dedup_key = ?1 AND state IN ('pending', 'running')",
            params![dedup_key],
            |r| r.get(0),
        )
        .optional()?;
    let id = match existing {
        Some(id) => id,
        None => utils::id::new(),
    };
    let mut steps = steps.clone();
    steps.action_id = Some(id.clone());
    let steps_json = serde_json::to_string(&steps)?;
    conn.execute(
        "INSERT INTO action_items (id, dedup_key, tool, code, detail, steps, principal, role, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9, ?9)
         ON CONFLICT(id) DO UPDATE SET
             tool = excluded.tool, code = excluded.code, detail = excluded.detail,
             steps = excluded.steps,
             principal = CASE WHEN action_items.state = 'running'
                 THEN action_items.principal ELSE excluded.principal END,
             role = CASE WHEN action_items.state = 'running'
                 THEN action_items.role ELSE excluded.role END,
             updated_at = excluded.updated_at",
        params![id, dedup_key, tool, code, detail, steps_json, principal, role, now],
    )?;
    get(conn, &id)?.ok_or_else(|| anyhow!("action item {id} vanished after insert"))
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<ActionItem>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM action_items WHERE id = ?1"),
            params![id],
            from_row,
        )
        .optional()?)
}

/// Items in `state`, or every item when `None`, newest first.
pub fn list(conn: &Connection, state: Option<ActionState>) -> Result<Vec<ActionItem>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM action_items WHERE ?1 IS NULL OR state = ?1 ORDER BY updated_at DESC"
    ))?;
    let rows = stmt.query_map(params![state.map(|s| s.as_str())], from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Move an item from `from` to `to`. Returns false when it was not in `from`,
/// so of two concurrent callers exactly one wins.
pub fn transition(
    conn: &Connection,
    id: &str,
    from: ActionState,
    to: ActionState,
    outcome: Option<&str>,
) -> Result<bool> {
    let n = conn.execute(
        "UPDATE action_items SET state = ?3, outcome = COALESCE(?4, outcome), updated_at = ?5
         WHERE id = ?1 AND state = ?2",
        params![
            id,
            from.as_str(),
            to.as_str(),
            outcome,
            utils::time::now_millis_since_epoch()
        ],
    )?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r<'a>(
        key: &'a str,
        tool: &'a str,
        code: Option<&'a str>,
        detail: &'a str,
        steps: &'a ManualSteps,
    ) -> Raise<'a> {
        Raise {
            dedup_key: key,
            tool,
            code,
            detail,
            steps,
            caller: Some(("alice", "admin")),
        }
    }

    fn steps() -> ManualSteps {
        ManualSteps::new("token lacks SDN.Use")
            .step("Grant", "grant the role")
            .command("pveum acl modify /sdn --tokens 't' --roles PVESDNUser")
            .on("a cluster node", "root")
    }

    #[test]
    fn raise_dedups_pending_and_stamps_the_id() {
        let conn = crate::testing::test_conn();
        let a = raise(&conn, r("k", "p.create", Some("p.perm"), "d1", &steps())).unwrap();
        let b = raise(&conn, r("k", "p.create", Some("p.perm"), "d2", &steps())).unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(b.detail, "d2");
        assert_eq!(b.steps.action_id.as_deref(), Some(a.id.as_str()));
        assert_eq!(b.steps.steps[0].run_as.as_deref(), Some("root"));
        assert_eq!(b.principal.as_deref(), Some("alice"));
        assert_eq!(b.role.as_deref(), Some("admin"));
        assert_eq!(list(&conn, Some(ActionState::Pending)).unwrap().len(), 1);
    }

    #[test]
    fn a_running_item_absorbs_a_raise_and_returns_to_pending() {
        let conn = crate::testing::test_conn();
        let a = raise(&conn, r("k", "t", None, "d", &steps())).unwrap();
        assert!(
            transition(
                &conn,
                &a.id,
                ActionState::Pending,
                ActionState::Running,
                None
            )
            .unwrap()
        );
        let s = steps();
        let mallory = Raise {
            caller: Some(("mallory", "super-admin")),
            ..r("k", "t", None, "d2", &s)
        };
        let again = raise(&conn, mallory).unwrap();
        assert_eq!(again.id, a.id);
        assert_eq!(again.principal.as_deref(), Some("alice"));
        assert_eq!(again.role.as_deref(), Some("admin"));
        assert_eq!(again.state, ActionState::Running);
        assert!(
            transition(
                &conn,
                &a.id,
                ActionState::Running,
                ActionState::Pending,
                Some("retry failed")
            )
            .unwrap()
        );
        assert_eq!(
            get(&conn, &a.id).unwrap().unwrap().state,
            ActionState::Pending
        );
    }

    #[test]
    fn closed_items_leave_the_pending_list_and_a_new_raise_opens_another() {
        let conn = crate::testing::test_conn();
        let a = raise(&conn, r("k", "t", None, "d", &steps())).unwrap();
        let (p, run, c) = (
            ActionState::Pending,
            ActionState::Running,
            ActionState::Completed,
        );
        assert!(transition(&conn, &a.id, p, run, None).unwrap());
        assert!(!transition(&conn, &a.id, p, run, None).unwrap());
        assert!(transition(&conn, &a.id, run, c, Some("retried ok")).unwrap());
        assert!(!transition(&conn, &a.id, p, ActionState::Dismissed, Some("x")).unwrap());
        assert!(list(&conn, Some(ActionState::Pending)).unwrap().is_empty());
        let b = raise(&conn, r("k", "t", None, "d", &steps())).unwrap();
        assert_ne!(a.id, b.id);
        let done = get(&conn, &a.id).unwrap().unwrap();
        assert_eq!(done.state, ActionState::Completed);
        assert_eq!(done.outcome.as_deref(), Some("retried ok"));
        assert_eq!(list(&conn, None).unwrap().len(), 2);
    }
}

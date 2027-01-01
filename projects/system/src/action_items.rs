use anyhow::{Result, anyhow};
use contract::{ActionItem, ActionState, ManualSteps};
use db::table::{SqlValue, Table};

#[orca::object(
    table = "action_items",
    index(
        name = "idx_action_items_pending_dedup",
        columns = ["dedup_key"],
        unique,
        filter = "state IN ('pending', 'running')"
    )
)]
#[derive(Debug, Clone)]
pub struct ActionItemRow {
    #[orca(key)]
    pub id: String,
    pub dedup_key: String,
    pub tool: String,
    pub code: Option<String>,
    pub detail: String,
    pub steps: String,
    pub principal: Option<String>,
    pub role: Option<String>,
    #[orca(default = "pending")]
    pub state: String,
    #[orca(clear)]
    pub outcome: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

type ActionItems = Table<ActionItemRow>;

impl TryFrom<ActionItemRow> for ActionItem {
    type Error = anyhow::Error;

    fn try_from(row: ActionItemRow) -> Result<Self> {
        Ok(Self {
            steps: serde_json::from_str(&row.steps)
                .map_err(|e| anyhow!("action_items.steps of {}: {e}", row.id))?,
            state: ActionState::parse(&row.state)
                .map_err(|_| anyhow!("action_items.state of {}: {}", row.id, row.state))?,
            id: row.id,
            dedup_key: row.dedup_key,
            tool: row.tool,
            code: row.code,
            detail: row.detail,
            principal: row.principal,
            role: row.role,
            outcome: row.outcome,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}

fn state(state: ActionState) -> SqlValue {
    SqlValue::Text(state.as_str().to_owned())
}

#[derive(Debug, Clone, Copy)]
pub struct Raise<'a> {
    pub dedup_key: &'a str,
    pub tool: &'a str,
    pub code: Option<&'a str>,
    pub detail: &'a str,
    pub steps: &'a ManualSteps,
    pub caller: Option<(&'a str, &'a str)>,
}

fn in_state(
    tx: db::table::Tx<'_>,
    dedup_key: &str,
    wanted: ActionState,
) -> Result<Option<ActionItemRow>> {
    Ok(tx
        .matching::<ActionItemRow>(&[
            ("dedup_key", SqlValue::Text(dedup_key.to_owned())),
            ("state", state(wanted)),
        ])?
        .into_iter()
        .next())
}

fn opened(r: Raise<'_>, id: String, steps: String, now: i64) -> ActionItemRow {
    let (principal, role) = r.caller.unzip();
    ActionItemRow {
        id,
        dedup_key: r.dedup_key.to_owned(),
        tool: r.tool.to_owned(),
        code: r.code.map(str::to_owned),
        detail: r.detail.to_owned(),
        steps,
        principal: principal.map(str::to_owned),
        role: role.map(str::to_owned),
        state: ActionState::Pending.as_str().to_owned(),
        outcome: None,
        created_at: now,
        updated_at: now,
    }
}

pub fn raise(r: Raise<'_>) -> Result<ActionItem> {
    let now = utils::time::now_millis_since_epoch();
    let row = ActionItems::writing(|tx| {
        let open = match in_state(tx, r.dedup_key, ActionState::Pending)? {
            Some(found) => Some(found),
            None => in_state(tx, r.dedup_key, ActionState::Running)?,
        };
        let id = open.as_ref().map_or_else(utils::id::new, |o| o.id.clone());
        let mut steps = r.steps.clone();
        steps.action_id = Some(id.clone());
        let fresh = opened(r, id, serde_json::to_string(&steps)?, now);
        let row = match open {
            Some(open) if open.state == ActionState::Running.as_str() => ActionItemRow {
                principal: open.principal,
                role: open.role,
                state: open.state,
                outcome: open.outcome,
                created_at: open.created_at,
                ..fresh
            },
            Some(open) => ActionItemRow {
                outcome: open.outcome,
                created_at: open.created_at,
                ..fresh
            },
            None => fresh,
        };
        tx.upsert(&row)?;
        Ok(row)
    })?;
    row.try_into()
}

pub fn get(id: &str) -> Result<Option<ActionItem>> {
    ActionItems::get(&id)?.map(TryInto::try_into).transpose()
}

pub fn find(dedup_key: &str, wanted: ActionState) -> Result<Option<ActionItem>> {
    db::table::reading(|tx| in_state(tx, dedup_key, wanted))?
        .map(TryInto::try_into)
        .transpose()
}

pub fn list(filter: Option<ActionState>) -> Result<Vec<ActionItem>> {
    let by_state: Vec<(&str, SqlValue)> = filter.map(|s| ("state", state(s))).into_iter().collect();
    let mut rows = ActionItems::matching(&by_state)?;
    rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
    rows.into_iter().map(TryInto::try_into).collect()
}

pub fn transition(
    id: &str,
    from: ActionState,
    to: ActionState,
    outcome: Option<&str>,
) -> Result<bool> {
    let changes = ActionItemRowChanges {
        state: Some(to.as_str().to_owned()),
        outcome: outcome.map(|o| Some(o.to_owned())),
        updated_at: Some(utils::time::now_millis_since_epoch()),
        ..ActionItemRowChanges::default()
    };
    let moved = ActionItems::update_matching(
        &[
            ("id", SqlValue::Text(id.to_owned())),
            ("state", state(from)),
        ],
        &changes,
    )?;
    Ok(moved > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }

    fn in_db(f: fn()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            f();
        });
    }

    fn steps() -> ManualSteps {
        ManualSteps::new("token lacks SDN.Use")
            .step("Grant", "grant the role")
            .command("pveum acl modify /sdn --tokens 't' --roles PVESDNUser")
            .on("a cluster node", "root")
    }

    fn r<'a>(key: &'a str, detail: &'a str, steps: &'a ManualSteps) -> Raise<'a> {
        Raise {
            dedup_key: key,
            tool: "t",
            code: Some("p.perm"),
            detail,
            steps,
            caller: Some(("alice", "admin")),
        }
    }

    #[test]
    fn raise_dedups_pending_and_stamps_the_id() {
        in_db(|| {
            let s = steps();
            let a = raise(r("k", "d1", &s)).unwrap();
            let b = raise(r("k", "d2", &s)).unwrap();
            assert_eq!(a.id, b.id);
            assert_eq!(b.detail, "d2");
            assert_eq!(b.steps.action_id.as_deref(), Some(a.id.as_str()));
            assert_eq!(b.steps.steps[0].run_as.as_deref(), Some("root"));
            assert_eq!(list(Some(ActionState::Pending)).unwrap().len(), 1);
        });
    }

    #[test]
    fn a_running_item_absorbs_a_raise_and_keeps_its_caller() {
        in_db(|| {
            let s = steps();
            let a = raise(r("k", "d", &s)).unwrap();
            let (p, run) = (ActionState::Pending, ActionState::Running);
            assert!(transition(&a.id, p, run, None).unwrap());
            let again = raise(Raise {
                caller: Some(("mallory", "super-admin")),
                ..r("k", "d2", &s)
            })
            .unwrap();
            assert_eq!(again.id, a.id);
            assert_eq!(again.principal.as_deref(), Some("alice"));
            assert_eq!(again.role.as_deref(), Some("admin"));
            assert_eq!(again.state, run);
            assert!(transition(&a.id, run, p, Some("retry failed")).unwrap());
            assert_eq!(find("k", p).unwrap().unwrap().id, a.id);
        });
    }

    #[test]
    fn closed_items_leave_the_pending_list_and_a_new_raise_opens_another() {
        in_db(|| {
            let s = steps();
            let a = raise(r("k", "d", &s)).unwrap();
            let (pending, running, completed) = (
                ActionState::Pending,
                ActionState::Running,
                ActionState::Completed,
            );
            assert!(transition(&a.id, pending, running, None).unwrap());
            assert!(!transition(&a.id, pending, running, None).unwrap());
            assert!(transition(&a.id, running, completed, Some("retried ok")).unwrap());
            assert!(!transition(&a.id, pending, ActionState::Dismissed, Some("x")).unwrap());
            assert!(list(Some(pending)).unwrap().is_empty());
            let b = raise(r("k", "d", &s)).unwrap();
            assert_ne!(a.id, b.id);
            let done = get(&a.id).unwrap().unwrap();
            assert_eq!(done.state, completed);
            assert_eq!(done.outcome.as_deref(), Some("retried ok"));
            assert_eq!(list(None).unwrap().len(), 2);
        });
    }
}

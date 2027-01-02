use anyhow::Result;
use contract::resource::BulkPlanRecord;
use rusqlite::{Connection, OptionalExtension, params};

pub const MAX_PENDING_PER_OWNER: u32 = 32;

pub fn prune(conn: &Connection, now_ms: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM bulk_plans WHERE expires_at_ms <= ?1",
        params![now_ms],
    )?;
    Ok(())
}

pub fn save(conn: &Connection, plan: &BulkPlanRecord, now_ms: i64) -> Result<()> {
    prune(conn, now_ms)?;
    conn.execute(
        "INSERT INTO bulk_plans (id, resource, owner, changes, ids, max_concurrent, expires_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            plan.id,
            plan.resource,
            plan.owner,
            plan.changes,
            serde_json::to_string(&plan.rows)?,
            plan.max_concurrent,
            plan.expires_at_ms,
        ],
    )?;
    conn.execute(
        "DELETE FROM bulk_plans WHERE owner = ?1 AND id NOT IN (
             SELECT id FROM bulk_plans WHERE owner = ?1
             ORDER BY expires_at_ms DESC, rowid DESC LIMIT ?2)",
        params![plan.owner, MAX_PENDING_PER_OWNER],
    )?;
    Ok(())
}

pub fn take(
    conn: &Connection,
    id: &str,
    resource: &str,
    owner: &str,
    now_ms: i64,
) -> Result<Option<BulkPlanRecord>> {
    prune(conn, now_ms)?;
    one(
        conn,
        "DELETE FROM bulk_plans WHERE id = ?1 AND resource = ?2 AND owner = ?3
         RETURNING changes, ids, max_concurrent, expires_at_ms",
        id,
        resource,
        owner,
    )
}

pub fn peek(
    conn: &Connection,
    id: &str,
    resource: &str,
    owner: &str,
    now_ms: i64,
) -> Result<Option<BulkPlanRecord>> {
    prune(conn, now_ms)?;
    one(
        conn,
        "SELECT changes, ids, max_concurrent, expires_at_ms FROM bulk_plans
         WHERE id = ?1 AND resource = ?2 AND owner = ?3",
        id,
        resource,
        owner,
    )
}

fn one(
    conn: &Connection,
    sql: &str,
    id: &str,
    resource: &str,
    owner: &str,
) -> Result<Option<BulkPlanRecord>> {
    let row = conn
        .query_row(sql, params![id, resource, owner], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<u32>>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .optional()?;
    Ok(
        row.and_then(|(changes, rows, max_concurrent, expires_at_ms)| {
            Some(BulkPlanRecord {
                id: id.to_owned(),
                resource: resource.to_owned(),
                owner: owner.to_owned(),
                changes,
                rows: serde_json::from_str(&rows).ok()?,
                max_concurrent,
                expires_at_ms,
            })
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    fn plan(id: &str, expires_at_ms: i64) -> BulkPlanRecord {
        BulkPlanRecord {
            id: id.to_owned(),
            resource: "workload".to_owned(),
            owner: "u1".to_owned(),
            changes: r#"{"state":"stopped"}"#.to_owned(),
            rows: ["a", "b"]
                .map(|id| contract::resource::BulkPlanRow {
                    id: id.to_owned(),
                    revision: Some("r1".to_owned()),
                })
                .to_vec(),
            max_concurrent: Some(2),
            expires_at_ms,
        }
    }

    #[test]
    fn a_plan_is_taken_once() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("p1", 2_000), 1_000).unwrap();
        assert_eq!(
            take(&conn, "p1", "workload", "u1", 1_500).unwrap(),
            Some(plan("p1", 2_000))
        );
        assert_eq!(take(&conn, "p1", "workload", "u1", 1_500).unwrap(), None);
    }

    #[test]
    fn an_expired_plan_is_gone() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("p1", 2_000), 1_000).unwrap();
        assert_eq!(take(&conn, "p1", "workload", "u1", 2_000).unwrap(), None);
    }

    #[test]
    fn a_plan_answers_only_its_resource() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("p1", 2_000), 1_000).unwrap();
        assert_eq!(take(&conn, "p1", "share", "u1", 1_500).unwrap(), None);
        assert!(
            take(&conn, "p1", "workload", "u1", 1_500)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn another_owner_cannot_take_the_plan() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("p1", 2_000), 1_000).unwrap();
        assert_eq!(take(&conn, "p1", "workload", "u2", 1_500).unwrap(), None);
        assert!(
            take(&conn, "p1", "workload", "u1", 1_500)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn the_oldest_plan_is_evicted_past_the_owner_cap() {
        let conn = test_conn().unwrap();
        for n in 0..=i64::from(MAX_PENDING_PER_OWNER) {
            save(&conn, &plan(&format!("p{n}"), 10_000 + n), 1_000).unwrap();
        }
        assert_eq!(peek(&conn, "p0", "workload", "u1", 1_500).unwrap(), None);
        assert!(
            peek(&conn, "p1", "workload", "u1", 1_500)
                .unwrap()
                .is_some()
        );
        let last = format!("p{MAX_PENDING_PER_OWNER}");
        assert!(
            peek(&conn, &last, "workload", "u1", 1_500)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn pruning_drops_only_expired_plans() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("old", 2_000), 1_000).unwrap();
        save(&conn, &plan("new", 9_000), 1_000).unwrap();
        prune(&conn, 2_000).unwrap();
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM bulk_plans", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 1);
    }

    #[test]
    fn peeking_leaves_the_plan() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("p1", 2_000), 1_000).unwrap();
        assert!(
            peek(&conn, "p1", "workload", "u1", 1_500)
                .unwrap()
                .is_some()
        );
        assert!(
            take(&conn, "p1", "workload", "u1", 1_500)
                .unwrap()
                .is_some()
        );
    }
}

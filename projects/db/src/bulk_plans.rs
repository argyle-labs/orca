use anyhow::Result;
use contract::resource::BulkPlanRecord;
use rusqlite::{Connection, OptionalExtension, params};

fn prune(conn: &Connection, now_ms: i64) -> Result<()> {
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
            serde_json::to_string(&plan.ids)?,
            plan.max_concurrent,
            plan.expires_at_ms,
        ],
    )?;
    Ok(())
}

pub fn take(
    conn: &Connection,
    id: &str,
    resource: &str,
    now_ms: i64,
) -> Result<Option<BulkPlanRecord>> {
    prune(conn, now_ms)?;
    let row = conn
        .query_row(
            "DELETE FROM bulk_plans WHERE id = ?1 AND resource = ?2
             RETURNING owner, changes, ids, max_concurrent, expires_at_ms",
            params![id, resource],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<u32>>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    row.map(|(owner, changes, ids, max_concurrent, expires_at_ms)| {
        Ok(BulkPlanRecord {
            id: id.to_owned(),
            resource: resource.to_owned(),
            owner,
            changes,
            ids: serde_json::from_str(&ids)?,
            max_concurrent,
            expires_at_ms,
        })
    })
    .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    fn plan(id: &str, expires_at_ms: i64) -> BulkPlanRecord {
        BulkPlanRecord {
            id: id.to_owned(),
            resource: "workload".to_owned(),
            owner: Some("u1".to_owned()),
            changes: r#"{"state":"stopped"}"#.to_owned(),
            ids: vec!["a".to_owned(), "b".to_owned()],
            max_concurrent: Some(2),
            expires_at_ms,
        }
    }

    #[test]
    fn a_plan_is_taken_once() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("p1", 2_000), 1_000).unwrap();
        assert_eq!(
            take(&conn, "p1", "workload", 1_500).unwrap(),
            Some(plan("p1", 2_000))
        );
        assert_eq!(take(&conn, "p1", "workload", 1_500).unwrap(), None);
    }

    #[test]
    fn an_expired_plan_is_gone() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("p1", 2_000), 1_000).unwrap();
        assert_eq!(take(&conn, "p1", "workload", 2_000).unwrap(), None);
    }

    #[test]
    fn a_plan_answers_only_its_resource() {
        let conn = test_conn().unwrap();
        save(&conn, &plan("p1", 2_000), 1_000).unwrap();
        assert_eq!(take(&conn, "p1", "share", 1_500).unwrap(), None);
        assert!(take(&conn, "p1", "workload", 1_500).unwrap().is_some());
    }
}

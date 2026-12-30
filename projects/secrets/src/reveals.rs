use anyhow::Result;
use contract::resource::SubResourceAudit;
use rusqlite::Connection;

pub fn record(conn: &Connection, audit: &SubResourceAudit) -> Result<()> {
    conn.execute(
        "INSERT INTO secret_reveals (tool, secret_name, actor, reason, at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![audit.tool, audit.id, audit.actor, audit.reason, audit.at_ms],
    )?;
    Ok(())
}

pub fn list(conn: &Connection, secret_name: &str) -> Result<Vec<SubResourceAudit>> {
    let mut stmt = conn.prepare(
        "SELECT tool, secret_name, actor, reason, at_ms FROM secret_reveals
         WHERE secret_name = ?1 ORDER BY at_ms, rowid",
    )?;
    let rows = stmt.query_map([secret_name], |row| {
        Ok(SubResourceAudit {
            tool: row.get(0)?,
            id: row.get(1)?,
            actor: row.get(2)?,
            reason: row.get(3)?,
            at_ms: row.get(4)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_reveal_reads_back() {
        let conn = db::testing::test_conn().unwrap();
        let audit = SubResourceAudit {
            tool: "secrets.reveals.create".to_owned(),
            id: "gitea.token".to_owned(),
            actor: "u1".to_owned(),
            reason: "orca secrets run make".to_owned(),
            at_ms: 7,
        };
        record(&conn, &audit).unwrap();
        assert_eq!(list(&conn, "gitea.token").unwrap(), vec![audit]);
        assert!(list(&conn, "other").unwrap().is_empty());
    }
}

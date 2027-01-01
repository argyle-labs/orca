use anyhow::Result;
use db::table::{SqlValue, Table};

pub const RETENTION_DAYS: u32 = 14;

pub const RETENTION_SETTING: &str = "retention.session_events_days";

#[orca::object(
    table = "session_events",
    index(name = "idx_se_session", columns = ["session"]),
    index(name = "idx_se_project", columns = ["project"]),
    index(name = "idx_se_important", columns = ["important"]),
    index(name = "idx_se_timestamp", columns = ["timestamp"]),
    trigger(
        name = "se_fts_insert",
        sql = "CREATE TRIGGER se_fts_insert AFTER INSERT ON session_events BEGIN INSERT INTO session_events_fts(rowid, id, content) VALUES (new.rowid, new.id, new.content); END"
    ),
    trigger(
        name = "se_fts_delete",
        sql = "CREATE TRIGGER se_fts_delete AFTER DELETE ON session_events BEGIN INSERT INTO session_events_fts(session_events_fts, rowid, id, content) VALUES ('delete', old.rowid, old.id, old.content); END"
    )
)]
#[derive(Debug, Clone)]
pub struct SessionEventRow {
    #[orca(key)]
    pub id: String,
    pub session: String,
    pub project: Option<String>,
    pub timestamp: String,
    pub role: Option<String>,
    pub agent: Option<String>,
    pub content: Option<String>,
    #[orca(default = false)]
    pub important: bool,
    pub tags: Option<String>,
}

#[must_use]
pub fn retention_days() -> u32 {
    db::pool::with_pooled_or_open(|conn| {
        ::settings::get_in(db::table::Tx::on(conn), RETENTION_SETTING)
    })
    .ok()
    .flatten()
    .and_then(|v| v.trim().parse::<u32>().ok())
    .unwrap_or(RETENTION_DAYS)
}

pub fn sweep(days: u32) -> Result<u64> {
    let cutoff = chrono::Utc::now() - chrono::Duration::days(i64::from(days));
    let cutoff = cutoff.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let swept = Table::<SessionEventRow>::delete_below("timestamp", SqlValue::Text(cutoff))?;
    Ok(u64::try_from(swept)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }

    fn event(id: &str, timestamp: String) -> SessionEventRow {
        SessionEventRow {
            id: id.to_owned(),
            session: "s".to_owned(),
            project: None,
            timestamp,
            role: None,
            agent: None,
            content: Some(id.to_owned()),
            important: false,
            tags: None,
        }
    }

    #[test]
    fn a_sweep_removes_only_events_past_the_window() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            assert_eq!(sweep(RETENTION_DAYS).unwrap(), 0);
            let events = Table::<SessionEventRow>::insert;
            events(&event("old", "2020-01-01T00:00:00Z".to_owned())).unwrap();
            events(&event("new", utils::time::now_rfc3339())).unwrap();
            assert_eq!(sweep(RETENTION_DAYS).unwrap(), 1);
            assert_eq!(Table::<SessionEventRow>::count(&[]).unwrap(), 1);
        });
    }
}

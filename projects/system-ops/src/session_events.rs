use anyhow::{Context, Result};
use rusqlite::Connection;

const TABLE: &str = "session_events";

const SQL: &str = "CREATE TABLE IF NOT EXISTS session_events (
    id          TEXT PRIMARY KEY,
    session     TEXT NOT NULL,
    project     TEXT,
    timestamp   TEXT NOT NULL,
    role        TEXT,
    agent       TEXT,
    content     TEXT,
    important   INTEGER NOT NULL DEFAULT 0,
    tags        TEXT
);
CREATE INDEX IF NOT EXISTS idx_se_session   ON session_events(session);
CREATE INDEX IF NOT EXISTS idx_se_project   ON session_events(project);
CREATE INDEX IF NOT EXISTS idx_se_important ON session_events(important);
CREATE INDEX IF NOT EXISTS idx_se_timestamp ON session_events(timestamp);

CREATE VIRTUAL TABLE IF NOT EXISTS session_events_fts
    USING fts5(id UNINDEXED, content, content='session_events', content_rowid='rowid');

CREATE TRIGGER IF NOT EXISTS se_fts_insert
    AFTER INSERT ON session_events BEGIN
        INSERT INTO session_events_fts(rowid, id, content)
        VALUES (new.rowid, new.id, new.content);
    END;

CREATE TRIGGER IF NOT EXISTS se_fts_delete
    AFTER DELETE ON session_events BEGIN
        INSERT INTO session_events_fts(session_events_fts, rowid, id, content)
        VALUES ('delete', old.rowid, old.id, old.content);
    END;";

inventory::submit! {
    macro_runtime::SchemaFragment { name: TABLE, sql: SQL }
}

#[derive(Debug, Clone, Copy)]
pub struct SessionEvent<'a> {
    pub id: &'a str,
    pub session: &'a str,
    pub project: Option<&'a str>,
    pub timestamp: &'a str,
    pub role: Option<&'a str>,
    pub agent: Option<&'a str>,
    pub content: Option<&'a str>,
    pub important: bool,
    pub tags: Option<&'a str>,
}

pub fn insert_event(conn: &Connection, session_event: SessionEvent<'_>) -> Result<()> {
    let SessionEvent {
        id,
        session,
        project,
        timestamp,
        role,
        agent,
        content,
        important,
        tags,
    } = session_event;
    conn.execute(
        "INSERT OR IGNORE INTO session_events
            (id, session, project, timestamp, role, agent, content, important, tags)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            id, session, project, timestamp, role, agent, content, important, tags,
        ],
    )?;
    Ok(())
}

#[derive(Debug)]
pub struct EventRow {
    pub id: String,
    pub session: String,
    pub project: Option<String>,
    pub timestamp: String,
    pub role: Option<String>,
    pub agent: Option<String>,
    pub content: Option<String>,
    pub important: bool,
    pub tags: Option<String>,
}

pub fn search_events(conn: &Connection, query: &str, limit: usize) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(
        "SELECT e.id, e.session, e.project, e.timestamp, e.role, e.agent, e.content, e.important, e.tags
         FROM session_events e
         JOIN session_events_fts f ON f.rowid = e.rowid
         WHERE session_events_fts MATCH ?1
         ORDER BY e.timestamp DESC
         LIMIT ?2",
    )?;

    let rows = stmt.query_map(
        rusqlite::params![query, i64::try_from(limit)?],
        EventRow::from_row,
    )?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

impl EventRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            session: row.get(1)?,
            project: row.get(2)?,
            timestamp: row.get(3)?,
            role: row.get(4)?,
            agent: row.get(5)?,
            content: row.get(6)?,
            important: row.get(7)?,
            tags: row.get(8)?,
        })
    }
}

pub fn important_events(conn: &Connection, project: &str, limit: usize) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, session, project, timestamp, role, agent, content, important, tags
         FROM session_events
         WHERE project = ?1 AND important = 1
         ORDER BY timestamp DESC
         LIMIT ?2",
    )?;

    let rows = stmt.query_map(
        rusqlite::params![project, i64::try_from(limit)?],
        EventRow::from_row,
    )?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub const RETENTION_DAYS: u32 = 14;

pub const RETENTION_SETTING: &str = "retention.session_events_days";

pub fn retention_days(conn: &Connection) -> u32 {
    db::settings::get(conn, RETENTION_SETTING)
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(RETENTION_DAYS)
}

pub fn sweep(conn: &Connection, days: u32) -> Result<u64> {
    let cutoff_expr = format!("strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-{days} days')");
    let sql = format!("DELETE FROM session_events WHERE timestamp < {cutoff_expr}");
    let n = conn.execute(&sql, []).context("sweep session_events")?;
    Ok(u64::try_from(n)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;

    #[test]
    fn insert_and_search_event() {
        let conn = test_conn().unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "ev-1",
                session: "sess-1",
                project: Some("orca"),
                timestamp: "2026-01-01T00:00:00Z",
                role: Some("user"),
                agent: Some("orca"),
                content: Some("hello world unique phrase"),
                important: false,
                tags: None,
            },
        )
        .unwrap();
        let results = search_events(&conn, "unique", 10).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "ev-1");
        assert_eq!(results[0].session, "sess-1");
        assert_eq!(results[0].project.as_deref(), Some("orca"));
    }

    #[test]
    fn insert_event_ignore_duplicate_id() {
        let conn = test_conn().unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "dup",
                session: "s",
                project: None,
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("a"),
                important: false,
                tags: None,
            },
        )
        .unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "dup",
                session: "s",
                project: None,
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("b"),
                important: false,
                tags: None,
            },
        )
        .unwrap();
        let results = search_events(&conn, "a", 10).unwrap();
        assert_eq!(results.len(), 1, "duplicate id should be ignored");
    }

    #[test]
    fn important_events_filters_by_project() {
        let conn = test_conn().unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "imp-1",
                session: "s",
                project: Some("proj-a"),
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("important thing"),
                important: true,
                tags: None,
            },
        )
        .unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "imp-2",
                session: "s",
                project: Some("proj-b"),
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("other thing"),
                important: true,
                tags: None,
            },
        )
        .unwrap();
        insert_event(
            &conn,
            SessionEvent {
                id: "not-imp",
                session: "s",
                project: Some("proj-a"),
                timestamp: "2026-01-01T00:00:00Z",
                role: None,
                agent: None,
                content: Some("boring"),
                important: false,
                tags: None,
            },
        )
        .unwrap();

        let results = important_events(&conn, "proj-a", 10).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "imp-1");
        assert!(results[0].important);
    }

    #[test]
    fn sweep_with_no_rows_returns_zero() {
        let conn = test_conn().unwrap();
        let n = sweep(&conn, 14).expect("sweep ok");
        assert_eq!(n, 0);
    }

    #[test]
    fn sweep_removes_only_old_rows() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT INTO session_events (id, session, timestamp, content)
             VALUES ('old', 's', '2020-01-01T00:00:00Z', 'ancient'),
                    ('new', 's', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), 'fresh')",
            [],
        )
        .unwrap();
        let n = sweep(&conn, 14).expect("sweep ok");
        assert_eq!(n, 1);
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM session_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 1);
        let fts: i64 = conn
            .query_row("SELECT COUNT(*) FROM session_events_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fts, 1);
    }
}

use anyhow::Result;
use rusqlite::{Connection, params};

const CHALLENGES_TABLE: &str = "mesh_reenroll_challenges";

const CHALLENGES_SQL: &str = "CREATE TABLE IF NOT EXISTS mesh_reenroll_challenges (
    nonce      TEXT PRIMARY KEY,
    system_id  TEXT NOT NULL UNIQUE,
    expires_at INTEGER NOT NULL
)";

inventory::submit! {
    orca::SchemaFragment { name: CHALLENGES_TABLE, sql: CHALLENGES_SQL }
}

const EVENTS_TABLE: &str = "mesh_reenrollments";

const EVENTS_SQL: &str = "CREATE TABLE IF NOT EXISTS mesh_reenrollments (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    system_id TEXT NOT NULL,
    key_fp    TEXT NOT NULL,
    at        INTEGER NOT NULL
)";

inventory::submit! {
    orca::SchemaFragment { name: EVENTS_TABLE, sql: EVENTS_SQL }
}

pub fn issue_reenroll_challenge(
    conn: &Connection,
    system_id: &str,
    nonce: &str,
    expires_at: i64,
    now: i64,
) -> Result<()> {
    conn.execute(
        "DELETE FROM mesh_reenroll_challenges WHERE expires_at <= ?1 OR system_id = ?2",
        params![now, system_id],
    )?;
    conn.execute(
        "INSERT INTO mesh_reenroll_challenges (nonce, system_id, expires_at) VALUES (?1, ?2, ?3)",
        params![nonce, system_id, expires_at],
    )?;
    Ok(())
}

pub fn consume_reenroll_challenge(
    conn: &Connection,
    nonce: &str,
    system_id: &str,
    now: i64,
) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM mesh_reenroll_challenges
         WHERE nonce = ?1 AND system_id = ?2 AND expires_at > ?3",
        params![nonce, system_id, now],
    )? == 1)
}

pub fn record_reenrollment(
    conn: &Connection,
    system_id: &str,
    key_fp: &str,
    now: i64,
    keep_since: i64,
) -> Result<i64> {
    conn.execute(
        "DELETE FROM mesh_reenrollments WHERE at < ?1",
        params![keep_since],
    )?;
    conn.execute(
        "INSERT INTO mesh_reenrollments (system_id, key_fp, at) VALUES (?1, ?2, ?3)",
        params![system_id, key_fp, now],
    )?;
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM mesh_reenrollments WHERE key_fp = ?1 AND at >= ?2",
        params![key_fp, keep_since],
        |r| r.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let c = crate::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        (dir, c)
    }

    #[test]
    fn a_challenge_is_single_use_and_expires() {
        let (_d, c) = conn();
        issue_reenroll_challenge(&c, "sys", "n1", 100, 0).unwrap();
        assert!(!consume_reenroll_challenge(&c, "n1", "other", 50).unwrap());
        assert!(consume_reenroll_challenge(&c, "n1", "sys", 50).unwrap());
        assert!(!consume_reenroll_challenge(&c, "n1", "sys", 50).unwrap());
        issue_reenroll_challenge(&c, "sys", "n2", 100, 0).unwrap();
        assert!(!consume_reenroll_challenge(&c, "n2", "sys", 100).unwrap());
    }

    #[test]
    fn reenrollments_are_counted_per_key_within_the_window() {
        let (_d, c) = conn();
        assert_eq!(record_reenrollment(&c, "sys", "fp", 10, 0).unwrap(), 1);
        assert_eq!(record_reenrollment(&c, "sys", "fp", 20, 0).unwrap(), 2);
        assert_eq!(record_reenrollment(&c, "sys", "other", 20, 0).unwrap(), 1);
        assert_eq!(record_reenrollment(&c, "sys", "fp", 30, 15).unwrap(), 2);
    }
}

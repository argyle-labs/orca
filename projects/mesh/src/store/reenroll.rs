use anyhow::Result;
use db::table::{SqlValue, Table};

#[orca::object(table = "mesh_reenroll_challenges")]
#[derive(Debug, Clone)]
pub struct ReenrollChallengeRecord {
    #[orca(key)]
    pub nonce: String,
    pub system_id: String,
    pub expires_at: i64,
}

#[orca::object(table = "mesh_reenrollments")]
#[derive(Debug, Clone)]
pub struct ReenrollmentRecord {
    #[orca(key, assigned)]
    pub id: i64,
    pub system_id: String,
    pub key_fp: String,
    pub at: i64,
}

type Challenges = Table<ReenrollChallengeRecord>;
type Reenrollments = Table<ReenrollmentRecord>;

pub fn issue_reenroll_challenge(
    system_id: &str,
    nonce: &str,
    expires_at: i64,
    now: i64,
) -> Result<()> {
    Challenges::writing(|tx| {
        tx.delete_below::<ReenrollChallengeRecord>("expires_at", SqlValue::Integer(now))?;
        tx.delete_matching::<ReenrollChallengeRecord>(&[(
            "system_id",
            SqlValue::Text(system_id.to_owned()),
        )])?;
        tx.insert(&ReenrollChallengeRecord {
            nonce: nonce.to_owned(),
            system_id: system_id.to_owned(),
            expires_at,
        })
    })
}

pub fn consume_reenroll_challenge(nonce: &str, system_id: &str, now: i64) -> Result<bool> {
    Challenges::writing(|tx| {
        let live = tx
            .get::<ReenrollChallengeRecord, _>(nonce)?
            .is_some_and(|c| c.system_id == system_id && c.expires_at > now);
        if live {
            tx.delete::<ReenrollChallengeRecord, _>(nonce)?;
        }
        Ok(live)
    })
}

pub fn record_reenrollment(
    system_id: &str,
    key_fp: &str,
    now: i64,
    keep_since: i64,
) -> Result<i64> {
    Reenrollments::writing(|tx| {
        tx.delete_below::<ReenrollmentRecord>("at", SqlValue::Integer(keep_since - 1))?;
        tx.insert(&ReenrollmentRecord {
            id: 0,
            system_id: system_id.to_owned(),
            key_fp: key_fp.to_owned(),
            at: now,
        })?;
        Ok(i64::try_from(tx.count::<ReenrollmentRecord>(&[(
            "key_fp",
            SqlValue::Text(key_fp.to_owned()),
        )])?)?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_db(f: fn()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            f();
        });
    }

    #[test]
    fn a_challenge_is_single_use_and_expires() {
        in_db(|| {
            issue_reenroll_challenge("sys", "n1", 100, 0).unwrap();
            assert!(!consume_reenroll_challenge("n1", "other", 50).unwrap());
            assert!(consume_reenroll_challenge("n1", "sys", 50).unwrap());
            assert!(!consume_reenroll_challenge("n1", "sys", 50).unwrap());
            issue_reenroll_challenge("sys", "n2", 100, 0).unwrap();
            assert!(!consume_reenroll_challenge("n2", "sys", 100).unwrap());
        });
    }

    #[test]
    fn reenrollments_are_counted_per_key_within_the_window() {
        in_db(|| {
            assert_eq!(record_reenrollment("sys", "fp", 10, 0).unwrap(), 1);
            assert_eq!(record_reenrollment("sys", "fp", 20, 0).unwrap(), 2);
            assert_eq!(record_reenrollment("sys", "other", 20, 0).unwrap(), 1);
            assert_eq!(record_reenrollment("sys", "fp", 30, 15).unwrap(), 2);
        });
    }
}

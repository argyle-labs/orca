use anyhow::Result;
use db::table::{SqlValue, Table};
use utils::id::Id;

const KEPT_FOR_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[orca::object(table = "applied_tokens", key = ["kind", "token"])]
#[derive(Debug, Clone)]
pub struct AppliedTokenRow {
    pub kind: String,
    pub token: String,
    pub applied_at: i64,
}

type AppliedTokens = Table<AppliedTokenRow>;

pub fn claim(kind: &str, token: &Id) -> Result<bool> {
    let now = utils::time::now_millis_since_epoch();
    AppliedTokens::delete_below("applied_at", SqlValue::Integer(now - KEPT_FOR_MS - 1))?;
    AppliedTokens::insert_new(&AppliedTokenRow {
        kind: kind.to_owned(),
        token: token.as_str().to_owned(),
        applied_at: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }

    #[test]
    fn a_token_applies_once_per_kind() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            let token = Id::mint();
            assert!(claim("titles.import", &token).unwrap());
            assert!(!claim("titles.import", &token).unwrap());
            assert!(claim("titles.search", &token).unwrap());
        });
    }
}

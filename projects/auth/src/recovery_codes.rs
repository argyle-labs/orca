use contract::api::{Mutation, Singleton};
use contract::resource::SubResource;
use contract::{OrcaError, ToolCtx};
use db::table::{SqlValue, Table};
use rand::Rng;
use utils::BoxFuture;

use crate::users::{OrcaUser, UserKey};

const COUNT: usize = 10;
const HALF: usize = 5;
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[orca::object(
    table = "user_recovery_codes",
    index(name = "user_recovery_codes_user", columns = ["user_id"])
)]
#[derive(Debug, Clone)]
pub struct RecoveryCodeRow {
    #[orca(key)]
    pub id: String,
    #[orca(references = identities::users::UserRow, cascade)]
    pub user_id: String,
    pub code_hash: String,
    pub created_at: String,
}

type RecoveryCodes = Table<RecoveryCodeRow>;

fn new_code() -> String {
    let mut raw = [0u8; HALF * 2];
    rand::rng().fill_bytes(&mut raw);
    let symbol = |b: &u8| {
        ALPHABET
            .get(usize::from(b & 31))
            .map_or('A', |c| char::from(*c))
    };
    let (head, tail) = raw.split_at(HALF);
    format!(
        "{}-{}",
        head.iter().map(symbol).collect::<String>(),
        tail.iter().map(symbol).collect::<String>()
    )
}

fn normalized(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn owned_by(user_id: &str) -> [(&'static str, SqlValue); 1] {
    [("user_id", SqlValue::Text(user_id.to_owned()))]
}

fn of_user(user_id: &str) -> anyhow::Result<Vec<RecoveryCodeRow>> {
    RecoveryCodes::matching(&owned_by(user_id))
}

pub(crate) fn delete_all(user_id: &str) -> anyhow::Result<()> {
    RecoveryCodes::replace_matching(&owned_by(user_id), &[])
}

pub(crate) fn replace_all(user_id: &str) -> anyhow::Result<Vec<String>> {
    let codes: Vec<String> = (0..COUNT).map(|_| new_code()).collect();
    let created_at = utils::time::now_rfc3339();
    let rows = codes
        .iter()
        .map(|code| {
            Ok(RecoveryCodeRow {
                id: utils::id::new(),
                user_id: user_id.to_owned(),
                code_hash: crate::password::hash_password(&normalized(code))?,
                created_at: created_at.clone(),
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    RecoveryCodes::replace_matching(&owned_by(user_id), &rows)?;
    Ok(codes)
}

pub(crate) fn redeem(user_id: &str, code: &str) -> anyhow::Result<bool> {
    let code = normalized(code);
    for row in of_user(user_id)? {
        if crate::password::verify_password(&code, &row.code_hash)? {
            return RecoveryCodes::delete(&row.id);
        }
    }
    Ok(false)
}

#[orca::object(
    no_debug,
    description = "A fresh set of recovery codes, returned once. Each signs a second factor in once; the new set replaces every earlier code."
)]
pub struct UserRecoveryCodes {
    #[schemars(extend("x-orca-secret" = true))]
    pub codes: Vec<String>,
}

impl std::fmt::Debug for UserRecoveryCodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserRecoveryCodes")
            .field("codes", &self.codes.len())
            .finish()
    }
}

fn regenerate(key: &UserKey, ctx: &ToolCtx) -> anyhow::Result<UserRecoveryCodes> {
    let caller = crate::second_factor::own_caller(key, ctx)?;
    let conn = db::open_default()?;
    if !crate::second_factor::enrolled(&conn, &caller.user_id)? {
        return Err(OrcaError::invalid("enroll a TOTP factor first").into());
    }
    Ok(UserRecoveryCodes {
        codes: replace_all(&caller.user_id)?,
    })
}

impl SubResource for UserRecoveryCodes {
    type Of = OrcaUser;
    type Body = Singleton;
    type Output = Self;
    const REQUIRED_ROLE: &'static str = "any";

    fn post(
        key: UserKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let result = regenerate(&key, ctx);
            match &result {
                Ok(_) => {
                    tracing::info!(target: "audit", user_id = %key.id.as_str(), "recovery codes regenerated");
                }
                Err(e) => {
                    tracing::warn!(target: "audit", user_id = %key.id.as_str(), error = %e, "recovery codes refused");
                }
            }
            Ok(Mutation::Applied { value: result? })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_user(conn: &db::Conn) -> String {
        identities::users::insert(
            conn,
            &identities::users::NewUser {
                id: &utils::id::new(),
                username: "alice",
                password_hash: "$h$",
                role: "admin",
                now: "2026-12-31T00:00:00Z",
            },
        )
        .unwrap()
        .id
    }

    #[test]
    fn a_code_is_normalised_for_typing() {
        assert_eq!(normalized(" abcde-fghjk "), "ABCDEFGHJK");
        let code = new_code();
        assert_eq!(code.len(), HALF * 2 + 1);
        assert_eq!(normalized(&code).len(), HALF * 2);
    }

    #[test]
    fn a_recovery_code_works_once() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            let user_id = seed_user(&db::open_default().unwrap());
            let codes = replace_all(&user_id).unwrap();
            assert_eq!(codes.len(), COUNT);
            assert!(redeem(&user_id, &codes[0].to_lowercase()).unwrap());
            assert!(!redeem(&user_id, &codes[0]).unwrap());
            assert!(!redeem(&user_id, "AAAAA-AAAAA").unwrap());
            let fresh = replace_all(&user_id).unwrap();
            assert!(!redeem(&user_id, &codes[1]).unwrap());
            assert!(redeem(&user_id, &fresh[1]).unwrap());
        });
    }

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }
}

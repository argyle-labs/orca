use anyhow::Result;
use db::table::{Table, Where};

#[orca::object(
    table = "api_tokens",
    index(name = "idx_api_tokens_hash", columns = ["token_hash"])
)]
#[derive(Debug, Clone)]
pub struct ApiTokenRow {
    #[orca(key)]
    pub id: String,
    #[orca(unique)]
    pub name: String,
    #[orca(unique)]
    pub token_hash: String,
    pub role: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
    pub user_id: Option<String>,
    #[orca(default = false)]
    pub can_mutate: bool,
}

#[orca::object(no_schema, eq, verbatim)]
pub struct ApiToken {
    pub id: String,
    pub name: String,
    pub role: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
    pub user_id: Option<String>,
    pub can_mutate: bool,
}

impl From<ApiTokenRow> for ApiToken {
    fn from(row: ApiTokenRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            role: row.role,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            expires_at: row.expires_at,
            user_id: row.user_id,
            can_mutate: row.can_mutate,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewApiToken<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub token_hash: &'a str,
    pub role: &'a str,
    pub created_at: &'a str,
    pub expires_at: Option<&'a str>,
    pub user_id: Option<&'a str>,
    pub can_mutate: bool,
}

pub fn insert(token: &NewApiToken<'_>) -> Result<ApiToken> {
    let row = ApiTokenRow {
        id: token.id.to_owned(),
        name: token.name.to_owned(),
        token_hash: token.token_hash.to_owned(),
        role: token.role.to_owned(),
        created_at: token.created_at.to_owned(),
        last_used_at: None,
        expires_at: token.expires_at.map(ToOwned::to_owned),
        user_id: token.user_id.map(ToOwned::to_owned),
        can_mutate: token.can_mutate,
    };
    Table::<ApiTokenRow>::insert(&row)?;
    Ok(row.into())
}

pub fn list() -> Result<Vec<ApiToken>> {
    let mut rows = Table::<ApiTokenRow>::all()?;
    rows.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(rows.into_iter().map(ApiToken::from).collect())
}

pub fn find_by_hash(token_hash: &str) -> Result<Option<ApiToken>> {
    let Some(row) = Table::<ApiTokenRow>::matching(
        &Where::<ApiTokenRow>::new().is(ApiTokenRowColumn::TokenHash, token_hash)?,
    )?
    .pop() else {
        return Ok(None);
    };
    let holder_enabled = match row.user_id.as_deref() {
        None => true,
        Some(user_id) => db::pool::Db::process()
            .read(|c| identities::users::find_by_id(c, user_id))?
            .is_some_and(|user| !user.disabled),
    };
    Ok(holder_enabled.then(|| row.into()))
}

pub fn touch(id: &str, now: &str) -> Result<()> {
    Table::<ApiTokenRow>::update(
        id,
        &ApiTokenRowChanges {
            last_used_at: Some(now.to_owned()),
            ..ApiTokenRowChanges::default()
        },
    )
    .map(drop)
}

pub fn revoke(id: &str) -> Result<bool> {
    Table::<ApiTokenRow>::delete(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{seed_user, with_db};

    fn token<'a>(
        id: &'a str,
        name: &'a str,
        hash: &'a str,
        user: Option<&'a str>,
    ) -> NewApiToken<'a> {
        NewApiToken {
            id,
            name,
            token_hash: hash,
            role: "admin",
            created_at: "2026-05-15T00:00:00Z",
            expires_at: None,
            user_id: user,
            can_mutate: user.is_some(),
        }
    }

    #[test]
    fn insert_lookup_touch_revoke_roundtrip() {
        with_db(|| {
            seed_user("u_alice", "admin");
            let row = insert(&token("t1", "ci", "deadbeef", Some("u_alice"))).unwrap();
            let hit = find_by_hash("deadbeef").unwrap().unwrap();
            assert_eq!(hit, row);
            touch(&row.id, "2026-05-15T00:00:01Z").unwrap();
            assert_eq!(
                list().unwrap()[0].last_used_at.as_deref(),
                Some("2026-05-15T00:00:01Z")
            );
            assert!(revoke(&row.id).unwrap());
            assert!(find_by_hash("deadbeef").unwrap().is_none());
        });
    }

    #[test]
    fn name_and_hash_are_unique() {
        with_db(|| {
            insert(&token("id1", "n", "h1", None)).unwrap();
            assert!(insert(&token("id2", "n", "h2", None)).is_err());
            assert!(insert(&token("id3", "n3", "h1", None)).is_err());
        });
    }

    #[test]
    fn token_of_a_deleted_user_no_longer_resolves() {
        with_db(|| {
            seed_user("u_bob", "admin");
            seed_user("u_carol", "admin");
            insert(&token("t1", "n", "h1", Some("u_bob"))).unwrap();
            insert(&token("t2", "legacy", "h2", None)).unwrap();
            assert!(find_by_hash("h1").unwrap().is_some());
            db::pool::Db::process()
                .write(|c| identities::users::delete_by_id(c, "u_bob"))
                .unwrap();
            assert!(find_by_hash("h1").unwrap().is_none());
            assert!(find_by_hash("h2").unwrap().is_some());
        });
    }
}

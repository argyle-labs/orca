use anyhow::Result;
use db::schema::{Column, ColumnCheck, ColumnKind};
use db::table::{SqlValue, Tx, in_transaction, reading, value};
use identities::users::{UserRole, UserRow};

#[orca::object(
    table = "sessions",
    index(name = "idx_sessions_user_active", columns = ["user_id", "expires_at"], filter = "revoked_at IS NULL"),
    trigger(name = "credential_generation_session_revoke", sql = "CREATE TRIGGER credential_generation_session_revoke
    AFTER UPDATE OF revoked_at, user_id, flags ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END"),
    trigger(name = "credential_generation_session_shorten", sql = "CREATE TRIGGER credential_generation_session_shorten
    AFTER UPDATE OF expires_at ON sessions WHEN NEW.expires_at < OLD.expires_at BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END"),
    trigger(name = "credential_generation_session_delete", sql = "CREATE TRIGGER credential_generation_session_delete
    AFTER DELETE ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END")
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    #[orca(key)]
    pub id: String,
    #[orca(references = UserRow, cascade)]
    pub user_id: String,
    pub created_at: String,
    pub last_used_at: String,
    pub expires_at: String,
    pub revoked_at: Option<String>,
    #[orca(default = 0)]
    pub flags: SessionFlags,
    pub client: Option<ClientName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientName(String);

impl ClientName {
    pub fn new(name: &str) -> Result<Self> {
        anyhow::ensure!(
            crate::native_signin::valid_client(name),
            "client must be 1-64 characters of [A-Za-z0-9._-]"
        );
        Ok(Self(name.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Column for ClientName {
    const KIND: ColumnKind = ColumnKind::Text;
    const CHECK: Option<ColumnCheck> = Some(ColumnCheck::NotEmpty);
}

impl rusqlite::ToSql for ClientName {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        self.0.to_sql()
    }
}

impl rusqlite::types::FromSql for ClientName {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        String::column_result(value).map(Self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWithUser {
    pub session_id: String,
    pub user_id: String,
    pub username: String,
    pub role: UserRole,
    pub expires_at: String,
    pub can_mutate: bool,
    pub client: Option<String>,
    pub flags: SessionFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFlag {
    CanMutate,
    ClientVerified,
    Insecure,
}

impl SessionFlag {
    const fn bit(self) -> i64 {
        match self {
            Self::CanMutate => 1,
            Self::ClientVerified => 1 << 1,
            Self::Insecure => 1 << 2,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionFlags(i64);

impl SessionFlags {
    #[must_use]
    pub const fn has(self, flag: SessionFlag) -> bool {
        self.0 & flag.bit() != 0
    }

    #[must_use]
    pub const fn with(self, flag: SessionFlag, on: bool) -> Self {
        if on {
            Self(self.0 | flag.bit())
        } else {
            Self(self.0 & !flag.bit())
        }
    }
}

impl Column for SessionFlags {
    const KIND: ColumnKind = ColumnKind::Integer;
}

impl rusqlite::ToSql for SessionFlags {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(self.0.into())
    }
}

impl rusqlite::types::FromSql for SessionFlags {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        value.as_i64().map(Self)
    }
}

pub fn insert(id: &str, user_id: &str, now: &str, expires_at: &str) -> Result<Session> {
    insert_for_client(&NewSession {
        id,
        user_id,
        client: None,
        client_verified: false,
        insecure: false,
        now,
        expires_at,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct NewSession<'a> {
    pub id: &'a str,
    pub user_id: &'a str,
    pub client: Option<&'a str>,
    pub client_verified: bool,
    pub insecure: bool,
    pub now: &'a str,
    pub expires_at: &'a str,
}

pub fn insert_for_client(s: &NewSession<'_>) -> Result<Session> {
    let session = Session {
        id: s.id.to_owned(),
        user_id: s.user_id.to_owned(),
        created_at: s.now.to_owned(),
        last_used_at: s.now.to_owned(),
        expires_at: s.expires_at.to_owned(),
        revoked_at: None,
        flags: SessionFlags::default()
            .with(SessionFlag::ClientVerified, s.client_verified)
            .with(SessionFlag::Insecure, s.insecure),
        client: s.client.map(ClientName::new).transpose()?,
    };
    in_transaction(|tx| tx.insert(&session))?;
    Ok(session)
}

pub fn find_active(id: &str) -> Result<Option<SessionWithUser>> {
    reading(|tx| find_active_in(tx, id))
}

fn find_active_in(tx: Tx<'_>, id: &str) -> Result<Option<SessionWithUser>> {
    let Some(session) = tx
        .get::<Session, _>(&id)?
        .filter(|s| s.revoked_at.is_none())
    else {
        return Ok(None);
    };
    let Some(user) = tx
        .get::<UserRow, _>(&session.user_id)?
        .filter(|u| !u.disabled)
    else {
        return Ok(None);
    };
    Ok(Some(SessionWithUser {
        session_id: session.id,
        user_id: session.user_id,
        username: user.username,
        role: user.role,
        expires_at: session.expires_at,
        can_mutate: session.flags.has(SessionFlag::CanMutate),
        client: session.client.map(|c| c.0),
        flags: session.flags,
    }))
}

fn active(column: &'static str, key: &str) -> Result<[(&'static str, SqlValue); 2]> {
    Ok([(column, value(key)?), ("revoked_at", SqlValue::Null)])
}

pub fn touch(id: &str, now: &str, new_expires_at: &str) -> Result<()> {
    let filter = active("id", id)?;
    in_transaction(|tx| {
        tx.update_matching::<Session>(
            &filter,
            &SessionChanges {
                last_used_at: Some(now.to_owned()),
                expires_at: Some(new_expires_at.to_owned()),
                ..SessionChanges::default()
            },
        )
    })?;
    Ok(())
}

fn revoked(now: &str) -> SessionChanges {
    SessionChanges {
        revoked_at: Some(now.to_owned()),
        ..SessionChanges::default()
    }
}

pub fn revoke(id: &str, now: &str) -> Result<bool> {
    let filter = active("id", id)?;
    Ok(in_transaction(|tx| tx.update_matching::<Session>(&filter, &revoked(now)))? > 0)
}

pub fn revoke_all_for_user(user_id: &str, now: &str) -> Result<usize> {
    let filter = active("user_id", user_id)?;
    in_transaction(|tx| tx.update_matching::<Session>(&filter, &revoked(now)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_db;

    fn seed_user() -> String {
        identities::users::insert(&identities::users::NewUser {
            id: "u1",
            username: "alice",
            password_hash: "$h$",
            role: UserRole::Admin,
            now: "2026-05-15T00:00:00Z",
        })
        .unwrap()
        .id
    }

    #[test]
    fn create_lookup_slide_revoke() {
        let _db = test_db().unwrap();
        let uid = seed_user();

        insert("s1", &uid, "t0", "t30").unwrap();
        let hit = find_active("s1").unwrap().unwrap();
        assert_eq!(hit.user_id, uid);
        assert_eq!(hit.username, "alice");

        touch("s1", "t1", "t31").unwrap();
        let after = find_active("s1").unwrap().unwrap();
        assert_eq!(after.expires_at, "t31");

        assert!(revoke("s1", "t2").unwrap());
        assert!(find_active("s1").unwrap().is_none());
    }

    #[test]
    fn a_client_session_is_its_own_row_and_revokes_alone() {
        let _db = test_db().unwrap();
        let uid = seed_user();
        insert("cli", &uid, "t0", "t30").unwrap();
        insert_for_client(&NewSession {
            id: "app",
            user_id: &uid,
            client: Some("Keelhaven"),
            client_verified: true,
            insecure: true,
            now: "t0",
            expires_at: "t30",
        })
        .unwrap();
        let app = find_active("app").unwrap().unwrap();
        assert_eq!(app.client.as_deref(), Some("Keelhaven"));
        assert!(app.flags.has(SessionFlag::ClientVerified) && app.flags.has(SessionFlag::Insecure));
        assert!(revoke("app", "t1").unwrap());
        assert!(find_active("app").unwrap().is_none());
        let cli = find_active("cli").unwrap().unwrap();
        assert_eq!(cli.client, None);
    }

    #[test]
    fn revoke_all_for_user_clears_every_active() {
        let _db = test_db().unwrap();
        let uid = seed_user();
        insert("s1", &uid, "t0", "t30").unwrap();
        insert("s2", &uid, "t0", "t30").unwrap();
        insert("s3", &uid, "t0", "t30").unwrap();
        assert_eq!(revoke_all_for_user(&uid, "t1").unwrap(), 3);
        assert!(find_active("s1").unwrap().is_none());
        assert_eq!(revoke_all_for_user(&uid, "t2").unwrap(), 0);
    }
}

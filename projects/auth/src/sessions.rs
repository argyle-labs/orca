use anyhow::Result;
use db::consistent::{Consistent, WriteOutcome};

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(crate = ::orca, tier = "consistent", table = "sessions", mutable = "last_used_at,expires_at,revoked_at")
)]
#[derive(orca::SqlRow)]
#[sql(table = "sessions", key = "id")]
pub struct Session {
    pub id: String,
    pub user_id: String,
    pub created_at: String,
    pub last_used_at: String,
    pub expires_at: String,
    pub revoked_at: Option<String>,
    pub flags: SessionFlags,
    pub client: Option<String>,
}

type Sessions = Consistent<Session>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWithUser {
    pub session_id: String,
    pub user_id: String,
    pub username: String,
    pub role: String,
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

#[orca::object(no_schema, copy, eq, default, verbatim)]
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
        client: s.client.map(str::to_owned),
    };
    Sessions::insert(&session)?.require(format_args!("session {}", s.id))?;
    Ok(session)
}

pub fn find_active(id: &str) -> Result<Option<SessionWithUser>> {
    let Some(session) = active(id)? else {
        return Ok(None);
    };
    let user = db::pool::Db::process()
        .read(|conn| identities::users::find_by_id(conn, &session.user_id))?;
    Ok(user
        .filter(|user| !user.disabled)
        .map(|user| SessionWithUser {
            session_id: session.id,
            user_id: session.user_id,
            username: user.username,
            role: user.role,
            expires_at: session.expires_at,
            can_mutate: session.flags.has(SessionFlag::CanMutate),
            client: session.client,
            flags: session.flags,
        }))
}

fn active(id: &str) -> Result<Option<Session>> {
    Ok(Sessions::get(&id)?.filter(|s| s.revoked_at.is_none()))
}

const TOUCH_EVERY: std::time::Duration = std::time::Duration::from_mins(1);

fn touched_recently(last_used_at: &str, now: &str) -> bool {
    let parse = utils::time::Timestamp::parse_rfc3339;
    matches!(
        (parse(last_used_at), parse(now)),
        (Ok(last), Ok(now)) if now.minus(TOUCH_EVERY) < last
    )
}

pub fn touch(id: &str, now: &str, new_expires_at: &str) -> Result<()> {
    if let Some(mut session) = active(id)?
        && !touched_recently(&session.last_used_at, now)
    {
        now.clone_into(&mut session.last_used_at);
        new_expires_at.clone_into(&mut session.expires_at);
        Sessions::update(&session)?;
    }
    Ok(())
}

pub fn revoke(id: &str, now: &str) -> Result<bool> {
    let Some(mut session) = active(id)? else {
        return Ok(false);
    };
    session.revoked_at = Some(now.to_owned());
    Ok(Sessions::update(&session)? == WriteOutcome::Applied)
}

pub fn revoke_all_for_user(user_id: &str, now: &str) -> Result<usize> {
    let live: Vec<Session> = Sessions::matching(&[("user_id", db::table::value(user_id)?)])?
        .into_iter()
        .filter(|s| s.revoked_at.is_none())
        .collect();
    let outcomes = db::consistent::transaction(|batch| {
        live.iter().try_for_each(|session| {
            let mut revoked = session.clone();
            revoked.revoked_at = Some(now.to_owned());
            batch.update(&revoked)
        })
    })?;
    Ok(outcomes
        .iter()
        .filter(|o| **o == WriteOutcome::Applied)
        .count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_db(test: impl FnOnce(&str)) {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        db::open_unencrypted(&path).unwrap();
        db::with_thread_db_path(&path, || {
            db::pool::Db::process()
                .write(|conn| {
                    identities::users::insert(
                        conn,
                        &identities::users::NewUser {
                            id: "u1",
                            username: "alice",
                            password_hash: "$h$",
                            role: "admin",
                            now: "2026-05-15T00:00:00Z",
                        },
                    )
                })
                .unwrap();
            test("u1");
        });
    }

    #[test]
    fn create_lookup_slide_revoke() {
        in_db(|uid| {
            insert("s1", uid, "t0", "t30").unwrap();
            let hit = find_active("s1").unwrap().unwrap();
            assert_eq!(hit.user_id, uid);
            assert_eq!(hit.username, "alice");
            touch("s1", "t1", "t31").unwrap();
            assert_eq!(find_active("s1").unwrap().unwrap().expires_at, "t31");
            insert("s2", uid, "2026-05-15T00:00:00Z", "t30").unwrap();
            touch("s2", "2026-05-15T00:00:30Z", "t31").unwrap();
            assert_eq!(find_active("s2").unwrap().unwrap().expires_at, "t30");
            touch("s2", "2026-05-15T00:01:30Z", "t32").unwrap();
            assert_eq!(find_active("s2").unwrap().unwrap().expires_at, "t32");
            assert!(revoke("s1", "t2").unwrap());
            assert!(find_active("s1").unwrap().is_none());
            assert!(!revoke("s1", "t3").unwrap());
        });
    }

    #[test]
    fn a_client_session_is_its_own_row_and_revokes_alone() {
        in_db(|uid| {
            insert("cli", uid, "t0", "t30").unwrap();
            insert_for_client(&NewSession {
                id: "app",
                user_id: uid,
                client: Some("Keelhaven"),
                client_verified: true,
                insecure: true,
                now: "t0",
                expires_at: "t30",
            })
            .unwrap();
            let app = find_active("app").unwrap().unwrap();
            assert_eq!(app.client.as_deref(), Some("Keelhaven"));
            assert!(
                app.flags.has(SessionFlag::ClientVerified) && app.flags.has(SessionFlag::Insecure)
            );
            assert!(revoke("app", "t1").unwrap());
            assert!(find_active("app").unwrap().is_none());
            assert_eq!(find_active("cli").unwrap().unwrap().client, None);
        });
    }

    #[test]
    fn revoke_all_for_user_clears_every_active() {
        in_db(|uid| {
            for id in ["s1", "s2", "s3"] {
                insert(id, uid, "t0", "t30").unwrap();
            }
            assert_eq!(revoke_all_for_user(uid, "t1").unwrap(), 3);
            assert!(find_active("s1").unwrap().is_none());
            assert_eq!(revoke_all_for_user(uid, "t2").unwrap(), 0);
        });
    }
}

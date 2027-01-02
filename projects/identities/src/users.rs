use anyhow::Result;
use contract::OrcaError;
use db::Conn;
use db::consistent::{Consistent, WriteOutcome};
use db::table::{Tx, Where};

#[orca::object(no_schema, eq, verbatim)]
pub struct User {
    pub id: String,
    pub username: String,
    pub role: String,
    pub created_at: String,
    pub password_updated_at: String,
    pub email: Option<String>,
    #[orca(default)]
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserAuth {
    pub id: String,
    pub username: String,
    pub role: String,
    pub password_hash: String,
    pub disabled: bool,
}

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(crate = ::orca, tier = "consistent", table = "users", mutable = "password_hash,role,password_updated_at,updated_at,email,disabled", unique = "username_lower", verify = user_holds, delete = "verified")
)]
#[derive(orca::SqlRow)]
#[sql(table = "users", key = "id")]
pub struct ReplicaUser {
    pub id: String,
    pub username: String,
    pub username_lower: String,
    pub password_hash: String,
    pub role: String,
    pub created_at: String,
    pub password_updated_at: String,
    pub updated_at: String,
    pub email: Option<String>,
    #[orca(default)]
    pub disabled: bool,
    #[orca(default)]
    pub user_handle: Option<Vec<u8>>,
}

type Users = Consistent<ReplicaUser>;

pub const NO_LOCAL_PASSWORD: &str = "!";

#[derive(Clone, Copy)]
pub struct NewUser<'a> {
    pub id: &'a str,
    pub username: &'a str,
    pub password_hash: &'a str,
    pub role: &'a str,
    pub now: &'a str,
}

impl std::fmt::Debug for NewUser<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewUser")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("password_hash", &"<redacted>")
            .field("role", &self.role)
            .field("now", &self.now)
            .finish()
    }
}

pub fn insert(conn: &Conn, user: &NewUser<'_>) -> Result<User> {
    insert_with_email(conn, user, None)
}

pub fn insert_with_email(conn: &Conn, user: &NewUser<'_>, email: Option<&str>) -> Result<User> {
    let NewUser {
        id,
        username,
        password_hash,
        role,
        now,
    } = *user;
    anyhow::ensure!(
        is_valid_username(username),
        "username may use only letters, digits, '.', '_' and '-'"
    );
    if find_auth_by_username(conn, username)?.is_some() {
        return Err(
            OrcaError::conflict(format!("a user named `{username}` already exists")).into(),
        );
    }
    plausible(email)?;
    let handle = db::random::bytes::<32>()?.to_vec();
    let row = ReplicaUser {
        id: id.to_owned(),
        username: username.to_owned(),
        username_lower: username.to_lowercase(),
        password_hash: password_hash.to_owned(),
        role: role.to_owned(),
        created_at: now.to_owned(),
        password_updated_at: now.to_owned(),
        updated_at: now.to_owned(),
        email: email.map(str::to_owned),
        disabled: false,
        user_handle: Some(handle),
    };
    let outcome = Users::insert(&row)?;
    if outcome == WriteOutcome::Conflict {
        return Err(OrcaError::conflict(format!(
            "user `{username}` was not written: its name or id is already in use"
        ))
        .into());
    }
    outcome.require(format_args!("user `{username}`"))?;
    Ok(public(row))
}

fn public(row: ReplicaUser) -> User {
    User {
        id: row.id,
        username: row.username,
        role: row.role,
        created_at: row.created_at,
        password_updated_at: row.password_updated_at,
        email: row.email,
        disabled: row.disabled,
    }
}

fn stored(conn: &Conn, id: &str) -> Result<Option<ReplicaUser>> {
    Tx::on(conn).get::<ReplicaUser, _>(id)
}

fn matching(conn: &Conn, filter: &Where<ReplicaUser>) -> Result<Vec<ReplicaUser>> {
    let mut rows = Tx::on(conn).matching::<ReplicaUser>(filter)?;
    rows.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(rows)
}

fn counted(conn: &Conn, filter: &Where<ReplicaUser>) -> Result<i64> {
    Ok(i64::try_from(Tx::on(conn).count::<ReplicaUser>(filter)?)?)
}

fn auth(row: ReplicaUser) -> UserAuth {
    UserAuth {
        id: row.id,
        username: row.username,
        role: row.role,
        password_hash: row.password_hash,
        disabled: row.disabled,
    }
}

fn rewrite(
    conn: &Conn,
    id: &str,
    refused: &str,
    change: impl FnOnce(&mut ReplicaUser),
) -> Result<bool> {
    let Some(mut user) = stored(conn, id)? else {
        return Ok(false);
    };
    change(&mut user);
    match Users::update(&user)? {
        WriteOutcome::Applied => Ok(true),
        WriteOutcome::Missing => Ok(false),
        WriteOutcome::Rejected => anyhow::bail!("{refused}"),
        outcome @ WriteOutcome::Conflict => {
            outcome.require(format_args!("user {id}")).map(|()| false)
        }
    }
}

pub fn find_by_id(conn: &Conn, id: &str) -> Result<Option<User>> {
    Ok(stored(conn, id)?.map(public))
}

pub fn find_auth_by_username(conn: &Conn, username: &str) -> Result<Option<UserAuth>> {
    let filter = Where::<ReplicaUser>::new()
        .is(ReplicaUserColumn::UsernameLower, &username.to_lowercase())?;
    Ok(matching(conn, &filter)?.into_iter().next().map(auth))
}

pub fn set_password_hash(conn: &Conn, id: &str, new_hash: &str, now: &str) -> Result<bool> {
    rewrite(conn, id, "the password was not changed", |user| {
        new_hash.clone_into(&mut user.password_hash);
        now.clone_into(&mut user.password_updated_at);
        now.clone_into(&mut user.updated_at);
    })
}

#[must_use]
pub fn is_valid_username(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[must_use]
pub fn is_plausible_email(s: &str) -> bool {
    let mut parts = s.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
}

fn plausible(email: Option<&str>) -> Result<()> {
    anyhow::ensure!(
        email.is_none_or(is_plausible_email),
        "not a plausible email address"
    );
    Ok(())
}

pub fn set_email(conn: &Conn, id: &str, email: Option<&str>, now: &str) -> Result<bool> {
    let edit = UserEdit {
        email: Some(email),
        ..UserEdit::default()
    };
    self::edit(conn, id, &edit, now)
}

pub const ASSIGNABLE_ROLES: &[&str] = &["read-only", "user", "admin", "super-admin"];

#[derive(Debug, Clone, Copy, Default)]
pub struct UserEdit<'a> {
    pub role: Option<&'a str>,
    pub disabled: Option<bool>,
    pub email: Option<Option<&'a str>>,
}

pub fn edit(conn: &Conn, id: &str, edit: &UserEdit<'_>, now: &str) -> Result<bool> {
    if let Some(role) = edit.role {
        anyhow::ensure!(
            ASSIGNABLE_ROLES.contains(&role),
            "unknown role '{role}': must be one of {}",
            ASSIGNABLE_ROLES.join(", ")
        );
    }
    plausible(edit.email.flatten())?;
    let refused = if edit.disabled == Some(true) {
        "refusing to disable the last super-admin on this system"
    } else if edit.role.is_some() {
        "refusing to demote the last super-admin on this system"
    } else {
        "the user was not changed"
    };
    rewrite(conn, id, refused, |user| {
        if let Some(role) = edit.role {
            role.clone_into(&mut user.role);
        }
        if let Some(disabled) = edit.disabled {
            user.disabled = disabled;
        }
        if let Some(email) = edit.email {
            user.email = email.map(str::to_owned);
        }
        now.clone_into(&mut user.updated_at);
    })
}

pub fn set_role(conn: &Conn, id: &str, role: &str, now: &str) -> Result<bool> {
    let edit = UserEdit {
        role: Some(role),
        ..UserEdit::default()
    };
    self::edit(conn, id, &edit, now)
}

pub fn set_disabled(conn: &Conn, id: &str, disabled: bool, now: &str) -> Result<bool> {
    let edit = UserEdit {
        disabled: Some(disabled),
        ..UserEdit::default()
    };
    self::edit(conn, id, &edit, now)
}

pub fn count(conn: &Conn) -> Result<i64> {
    counted(conn, &Where::new())
}

pub fn count_admins(conn: &Conn) -> Result<i64> {
    Ok(counted(
        conn,
        &Where::<ReplicaUser>::new().is(ReplicaUserColumn::Role, "admin")?,
    )? + counted(
        conn,
        &Where::<ReplicaUser>::new().is(ReplicaUserColumn::Role, "super-admin")?,
    )?)
}

pub fn count_super_admins(conn: &Conn) -> Result<i64> {
    counted(
        conn,
        &Where::<ReplicaUser>::new()
            .is(ReplicaUserColumn::Role, "super-admin")?
            .is(ReplicaUserColumn::Disabled, &false)?,
    )
}

fn is_admin_tier(user: &ReplicaUser) -> bool {
    matches!(user.role.as_str(), "admin" | "super-admin")
}

fn is_active_super_admin(user: &ReplicaUser) -> bool {
    user.role == "super-admin" && !user.disabled
}

fn user_holds(conn: &Conn, before: Option<&ReplicaUser>, row: Option<&ReplicaUser>) -> bool {
    match (before, row) {
        (_, Some(row)) if !username_is_canonical(row) => false,
        (Some(before), Some(row)) => {
            !is_active_super_admin(before)
                || is_active_super_admin(row)
                || count_super_admins(conn).is_ok_and(|n| n >= 1)
        }
        (Some(before), None) => !is_last_of_a_tier(conn, before),
        (None, _) => true,
    }
}

fn username_is_canonical(row: &ReplicaUser) -> bool {
    is_valid_username(&row.username) && row.username_lower == row.username.to_lowercase()
}

fn is_last_of_a_tier(conn: &Conn, user: &ReplicaUser) -> bool {
    let last_admin = is_admin_tier(user) && count_admins(conn).is_ok_and(|n| n <= 1);
    let last_super_admin =
        is_active_super_admin(user) && count_super_admins(conn).is_ok_and(|n| n <= 1);
    last_admin || last_super_admin
}

pub fn delete_by_id(conn: &Conn, id: &str) -> Result<bool> {
    if stored(conn, id)?.is_none() {
        return Ok(false);
    }
    match Users::delete(id)? {
        WriteOutcome::Applied => Ok(true),
        WriteOutcome::Missing => Ok(false),
        WriteOutcome::Rejected => {
            anyhow::bail!("refusing to delete the last admin on this system")
        }
        outcome @ WriteOutcome::Conflict => {
            outcome.require(format_args!("user {id}")).map(|()| false)
        }
    }
}

pub type UserRow = (String, String, String, String);

pub fn list_full(conn: &Conn) -> Result<Vec<UserRow>> {
    Ok(matching(conn, &Where::new())?
        .into_iter()
        .map(|u| (u.id, u.username, u.role, u.updated_at))
        .collect())
}

pub fn first_admin(conn: &Conn) -> Result<Option<User>> {
    Ok(matching(conn, &Where::new())?
        .into_iter()
        .find(is_admin_tier)
        .map(public))
}

pub fn list(conn: &Conn) -> Result<Vec<User>> {
    Ok(matching(conn, &Where::new())?
        .into_iter()
        .map(public)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;
    use rusqlite::params;

    fn in_solo_db(test: impl FnOnce(&Conn)) {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        db::with_thread_db_path(&path, || test(&db::open_unencrypted(&path).unwrap()));
    }

    fn add(conn: &Conn, id: &str, username: &str, role: &str) -> Result<User> {
        insert(
            conn,
            &NewUser {
                id,
                username,
                password_hash: "h",
                role,
                now: "2026-01-01T00:00:00Z",
            },
        )
    }

    fn handle(conn: &Conn, id: &str) -> Vec<u8> {
        stored(conn, id).unwrap().unwrap().user_handle.unwrap()
    }

    #[test]
    fn usernames_are_ascii_letters_digits_and_dot_dash_underscore() {
        for ok in ["alice", "a", "Bob.Smith_2-x", &"a".repeat(64)] {
            assert!(is_valid_username(ok), "{ok:?}");
        }
        for bad in [
            "",
            &"a".repeat(65),
            "al ice",
            "alice\n",
            "al\u{7}ice",
            "\u{430}lice",
            "alice\u{200b}",
            "al/ice",
            "al@ice",
        ] {
            assert!(!is_valid_username(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_store_rejects_a_row_whose_username_is_not_canonical() {
        in_solo_db(|conn| {
            let user = add(conn, "u1", "Scott", "user").unwrap();
            let mut row = stored(conn, &user.id).unwrap().unwrap();
            row.id = "u2".into();
            row.user_handle = Some(vec![7; 32]);
            row.username = "Sc\u{430}tt".into();
            row.username_lower = "sc\u{430}tt".into();
            assert_eq!(Users::insert(&row).unwrap(), WriteOutcome::Rejected);
            row.username = "Other".into();
            row.username_lower = "mismatch".into();
            assert_eq!(Users::insert(&row).unwrap(), WriteOutcome::Rejected);
            assert_eq!(count(conn).unwrap(), 1);
        });
    }

    #[test]
    fn insert_refuses_an_invalid_username() {
        in_solo_db(|conn| {
            assert!(add(conn, "u1", "\u{430}lice", "user").is_err());
            assert!(add(conn, "u1", "al ice", "user").is_err());
            assert_eq!(count(conn).unwrap(), 0);
        });
    }

    #[test]
    fn case_insensitive_unique_and_lookup() {
        in_solo_db(|conn| {
            add(conn, "u1", "Scott", "admin").unwrap();
            assert!(add(conn, "u2", "scott", "user").is_err());
            let mut twin = stored(conn, "u1").unwrap().unwrap();
            twin.id = "u3".into();
            twin.user_handle = Some(vec![7; 32]);
            assert_ne!(Users::insert(&twin).unwrap(), WriteOutcome::Applied);

            let by_upper = find_auth_by_username(conn, "SCOTT").unwrap().unwrap();
            let by_mixed = find_auth_by_username(conn, "sCoTt").unwrap().unwrap();
            assert_eq!(by_upper.id, "u1");
            assert_eq!(by_mixed.id, "u1");
            assert_eq!(by_upper.username, "Scott");
        });
    }

    #[test]
    fn each_user_has_a_random_handle_that_never_changes() {
        in_solo_db(|conn| {
            add(conn, "u1", "alice", "admin").unwrap();
            add(conn, "u2", "bob", "user").unwrap();
            let before = handle(conn, "u1");
            assert_eq!(before.len(), 32);
            assert_ne!(before, handle(conn, "u2"));
            let mut row = stored(conn, "u1").unwrap().unwrap();
            row.user_handle = Some(vec![1, 2, 3]);
            drop(Users::update(&row));
            assert_eq!(handle(conn, "u1"), before);
        });
    }

    #[test]
    fn a_user_is_never_renamed() {
        in_solo_db(|conn| {
            add(conn, "u1", "Scott", "admin").unwrap();
            let mut row = stored(conn, "u1").unwrap().unwrap();
            row.username = "Mallory".into();
            row.username_lower = "mallory".into();
            drop(Users::update(&row));
            assert!(find_auth_by_username(conn, "mallory").unwrap().is_none());
            assert_eq!(find_by_id(conn, "u1").unwrap().unwrap().username, "Scott");
        });
    }

    #[test]
    fn password_and_role_writes_land() {
        in_solo_db(|conn| {
            add(conn, "u0", "root", "admin").unwrap();
            add(conn, "u1", "scott", "user").unwrap();
            assert!(set_password_hash(conn, "u1", "hash-v2", "2026-02-01T00:00:00Z").unwrap());
            assert!(set_role(conn, "u1", "admin", "2026-02-01T00:00:00Z").unwrap());
            let got = find_auth_by_username(conn, "scott").unwrap().unwrap();
            assert_eq!(got.password_hash, "hash-v2");
            assert_eq!(got.role, "admin");
        });
    }

    #[test]
    fn the_last_admin_is_never_deleted() {
        in_solo_db(|conn| {
            add(conn, "root", "root", "admin").unwrap();
            let err = delete_by_id(conn, "root").unwrap_err();
            assert!(err.to_string().contains("last admin"), "{err}");
            assert!(find_by_id(conn, "root").unwrap().is_some());
            add(conn, "second", "second", "admin").unwrap();
            assert!(delete_by_id(conn, "root").unwrap());
            assert!(find_by_id(conn, "root").unwrap().is_none());
            assert!(delete_by_id(conn, "second").is_err());
        });
    }

    #[test]
    fn the_last_super_admin_is_never_deleted() {
        in_solo_db(|conn| {
            add(conn, "s1", "root", "super-admin").unwrap();
            add(conn, "a1", "alice", "admin").unwrap();
            assert!(delete_by_id(conn, "s1").is_err());
            assert!(find_by_id(conn, "s1").unwrap().is_some());
        });
    }

    #[test]
    fn deleting_a_member_or_a_missing_user() {
        in_solo_db(|conn| {
            add(conn, "a1", "root", "admin").unwrap();
            add(conn, "u1", "scott", "user").unwrap();
            assert!(delete_by_id(conn, "u1").unwrap());
            assert!(find_auth_by_username(conn, "scott").unwrap().is_none());
            assert!(!delete_by_id(conn, "u1").unwrap());
        });
    }

    #[test]
    fn a_deleted_username_can_be_taken_again() {
        in_solo_db(|conn| {
            add(conn, "a1", "root", "admin").unwrap();
            add(conn, "u1", "scott", "user").unwrap();
            assert!(delete_by_id(conn, "u1").unwrap());
            add(conn, "u2", "scott", "user").unwrap();
            let got = find_auth_by_username(conn, "scott").unwrap().unwrap();
            assert_eq!(got.id, "u2");
        });
    }

    #[test]
    fn plausible_email_accepts_and_rejects() {
        assert!(is_plausible_email("a@b.test"));
        assert!(is_plausible_email("example@example.test"));
        assert!(!is_plausible_email("no-at"));
        assert!(!is_plausible_email("a@"));
        assert!(!is_plausible_email("@b.test"));
        assert!(!is_plausible_email("a@b"));
        assert!(!is_plausible_email("a@b@c.test"));
    }

    #[test]
    fn set_email_round_trips_and_validates() {
        in_solo_db(|conn| {
            add(conn, "u1", "example", "user").unwrap();
            assert_eq!(find_by_id(conn, "u1").unwrap().unwrap().email, None);

            assert!(set_email(conn, "u1", Some("a@example.test"), "t1").unwrap());
            assert_eq!(
                find_by_id(conn, "u1").unwrap().unwrap().email.as_deref(),
                Some("a@example.test")
            );

            assert!(set_email(conn, "u1", Some("bogus"), "t2").is_err());
            assert_eq!(
                find_by_id(conn, "u1").unwrap().unwrap().email.as_deref(),
                Some("a@example.test")
            );

            assert!(set_email(conn, "u1", None, "t3").unwrap());
            assert_eq!(find_by_id(conn, "u1").unwrap().unwrap().email, None);
            assert!(!set_email(conn, "no-such-id", None, "t4").unwrap());
        });
    }

    #[test]
    fn set_role_round_trips_and_rejects_unknown_roles() {
        in_solo_db(|conn| {
            add(conn, "u1", "alice", "admin").unwrap();
            assert!(set_role(conn, "u1", "super-admin", "t1").unwrap());
            assert_eq!(find_by_id(conn, "u1").unwrap().unwrap().role, "super-admin");

            let err = set_role(conn, "u1", "wizard", "t2").unwrap_err();
            assert!(err.to_string().contains("unknown role"), "{err}");
            assert_eq!(find_by_id(conn, "u1").unwrap().unwrap().role, "super-admin");

            assert!(!set_role(conn, "no-such-id", "admin", "t3").unwrap());
        });
    }

    #[test]
    fn set_role_refuses_to_demote_the_last_super_admin() {
        in_solo_db(|conn| {
            add(conn, "u1", "alice", "super-admin").unwrap();
            add(conn, "u2", "bob", "admin").unwrap();

            let err = set_role(conn, "u1", "admin", "t1").unwrap_err();
            assert!(err.to_string().contains("last super-admin"), "{err}");
            assert_eq!(find_by_id(conn, "u1").unwrap().unwrap().role, "super-admin");

            assert!(set_role(conn, "u2", "super-admin", "t2").unwrap());
            assert!(set_role(conn, "u1", "admin", "t3").unwrap());
        });
    }

    #[test]
    fn set_disabled_refuses_to_disable_the_last_super_admin() {
        in_solo_db(|conn| {
            add(conn, "u1", "alice", "super-admin").unwrap();
            add(conn, "u2", "bob", "user").unwrap();

            let err = set_disabled(conn, "u1", true, "t1").unwrap_err();
            assert!(err.to_string().contains("last super-admin"), "{err}");
            assert!(!find_by_id(conn, "u1").unwrap().unwrap().disabled);

            assert!(set_disabled(conn, "u2", true, "t2").unwrap());
            assert!(find_by_id(conn, "u2").unwrap().unwrap().disabled);
            assert!(set_disabled(conn, "u2", false, "t3").unwrap());
        });
    }

    fn seed_credentials(conn: &Conn, uid: &str) {
        conn.execute(
            "INSERT INTO api_tokens (id, name, token_hash, role, created_at, user_id)
             VALUES ('tA', 'admin-tok', 'hA', 'admin', 't0', ?1),
                    ('tR', 'read-tok', 'hR', 'read', 't0', ?1)",
            params![uid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, user_id, created_at, last_used_at, expires_at)
             VALUES ('s1', ?1, 't0', 't0', '2999-01-01T00:00:00Z')",
            params![uid],
        )
        .unwrap();
    }

    fn token_roles(conn: &Conn, uid: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT role FROM api_tokens WHERE user_id = ?1 ORDER BY role")
            .unwrap();
        stmt.query_map(params![uid], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn active_sessions(conn: &Conn, uid: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE user_id = ?1 AND revoked_at IS NULL",
            params![uid],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn demotion_deletes_admin_tokens_and_revokes_sessions() {
        in_solo_db(|conn| {
            add(conn, "u0", "root", "admin").unwrap();
            add(conn, "u1", "alice", "admin").unwrap();
            seed_credentials(conn, "u1");
            assert!(set_role(conn, "u1", "user", "t1").unwrap());
            assert_eq!(token_roles(conn, "u1"), vec!["read".to_owned()]);
            assert_eq!(active_sessions(conn, "u1"), 0);
        });
    }

    #[test]
    fn demotion_within_admin_tier_keeps_admin_tokens_but_revokes_sessions() {
        in_solo_db(|conn| {
            add(conn, "u0", "root", "super-admin").unwrap();
            add(conn, "u1", "alice", "super-admin").unwrap();
            seed_credentials(conn, "u1");
            assert!(set_role(conn, "u1", "admin", "t1").unwrap());
            assert_eq!(
                token_roles(conn, "u1"),
                vec!["admin".to_owned(), "read".to_owned()]
            );
            assert_eq!(active_sessions(conn, "u1"), 0);
        });
    }

    #[test]
    fn promotion_leaves_tokens_and_sessions_alone() {
        in_solo_db(|conn| {
            add(conn, "u1", "alice", "user").unwrap();
            seed_credentials(conn, "u1");
            assert!(set_role(conn, "u1", "admin", "t1").unwrap());
            assert_eq!(
                token_roles(conn, "u1"),
                vec!["admin".to_owned(), "read".to_owned()]
            );
            assert_eq!(active_sessions(conn, "u1"), 1);
        });
    }

    fn allowed_roles(conn: &Conn) -> Vec<String> {
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'users'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let start = sql.find("CHECK (role IN (").unwrap() + "CHECK (role IN (".len();
        let end = start + sql.get(start..).unwrap().find(')').unwrap();
        sql.get(start..end)
            .unwrap()
            .split(',')
            .map(|r| r.trim().trim_matches('\'').to_owned())
            .collect()
    }

    #[test]
    fn demotion_trigger_ranks_match_role_rank() {
        let roles = allowed_roles(&test_conn().unwrap());
        assert!(roles.len() > 1);
        for from in &roles {
            for to in &roles {
                let conn = test_conn().unwrap();
                conn.execute(
                    "INSERT INTO users (id, username, username_lower, password_hash, role,
                                        created_at, password_updated_at, updated_at)
                     VALUES ('u1', 'alice', 'alice', 'h', ?1, 't0', 't0', 't0')",
                    params![from],
                )
                .unwrap();
                seed_credentials(&conn, "u1");
                conn.execute("UPDATE users SET role = ?1 WHERE id = 'u1'", params![to])
                    .unwrap();
                let demoted = contract::roles::role_rank(to) < contract::roles::role_rank(from);
                let admin_kept = !demoted
                    || contract::roles::role_rank(to) >= contract::roles::role_rank("admin");
                let expected_tokens: Vec<String> = if admin_kept {
                    vec!["admin".into(), "read".into()]
                } else {
                    vec!["read".into()]
                };
                assert_eq!(token_roles(&conn, "u1"), expected_tokens, "{from} -> {to}");
                assert_eq!(
                    active_sessions(&conn, "u1"),
                    i64::from(!demoted),
                    "{from} -> {to}"
                );
            }
        }
    }

    #[test]
    fn password_update_bumps_timestamp() {
        in_solo_db(|conn| {
            add(conn, "u1", "alice", "user").unwrap();
            assert!(set_password_hash(conn, "u1", "h2", "t1").unwrap());
            let u = find_by_id(conn, "u1").unwrap().unwrap();
            assert_eq!(u.password_updated_at, "t1");
        });
    }
}

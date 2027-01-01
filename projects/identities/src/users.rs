use anyhow::Result;
use db::schema::{Column, ColumnCheck, ColumnKind};
use db::table::{Tx, in_transaction, reading, value};
use rusqlite::Connection;

#[orca::object(no_schema, copy, eq, rename_all = "kebab-case")]
pub enum UserRole {
    Admin,
    Member,
    ReadOnly,
    Read,
    User,
    SuperAdmin,
}

impl Column for UserRole {
    const KIND: ColumnKind = ColumnKind::Text;
    const CHECK: Option<ColumnCheck> = Some(ColumnCheck::OneOf(Self::VARIANTS));
}

impl UserRole {
    pub const ASSIGNABLE: [Self; 4] = [Self::ReadOnly, Self::User, Self::Admin, Self::SuperAdmin];

    #[must_use]
    pub const fn is_admin(self) -> bool {
        matches!(self, Self::Admin | Self::SuperAdmin)
    }
}

#[orca::object(no_schema, eq, verbatim)]
pub struct User {
    pub id: String,
    pub username: String,
    pub role: UserRole,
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
    pub role: UserRole,
    pub password_hash: String,
    pub disabled: bool,
}

#[orca::object(
    table = "users",
    replicate(crate = ::orca, table = "users", lww = "updated_at", unique = "username_lower", peer_writable = "email", peer_delete = peer_may_delete, verify = peer_row_username_is_valid),
    index(name = "users_user_handle", columns = ["user_handle"], unique),
    trigger(name = "users_user_handle_autofill", sql = "CREATE TRIGGER users_user_handle_autofill
AFTER INSERT ON users
WHEN NEW.user_handle IS NULL
BEGIN
    UPDATE users SET user_handle = randomblob(32) WHERE id = NEW.id;
END"),
    trigger(name = "users_cascade_credentials", sql = "CREATE TRIGGER users_cascade_credentials
AFTER DELETE ON users
BEGIN
    DELETE FROM user_passkeys WHERE user_id = OLD.id;
    DELETE FROM user_two_factor WHERE user_id = OLD.id;
    DELETE FROM settings WHERE key IN (
        'secrets.auth.totp.' || OLD.id,
        'secrets.auth.totp.' || OLD.id || '#previous',
        'secrets.auth.totp.' || OLD.id || '#restore',
        'secrets.auth.totp_pending.' || OLD.id,
        'secrets.auth.totp_pending.' || OLD.id || '#previous',
        'secrets.auth.totp_pending.' || OLD.id || '#restore',
        'auth.totp_last_step.' || OLD.id
    );
END"),
    trigger(name = "users_delete_revokes_credentials", sql = "CREATE TRIGGER users_delete_revokes_credentials
    BEFORE DELETE ON users BEGIN
        DELETE FROM api_tokens WHERE user_id = old.id;
        UPDATE sessions
           SET revoked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE user_id = old.id AND revoked_at IS NULL;
    END"),
    trigger(name = "users_demotion_revokes_credentials", sql = "CREATE TRIGGER users_demotion_revokes_credentials
    AFTER UPDATE OF role ON users
    WHEN (CASE new.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
       < (CASE old.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
    BEGIN
        DELETE FROM api_tokens
         WHERE user_id = new.id
           AND ((role = 'admin' AND new.role NOT IN ('super-admin', 'admin'))
             OR (role = 'super-admin' AND new.role <> 'super-admin'));
        UPDATE sessions
           SET revoked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE user_id = new.id AND revoked_at IS NULL;
    END"),
    trigger(name = "users_delete_revokes_invites", sql = "CREATE TRIGGER users_delete_revokes_invites
    AFTER DELETE ON users BEGIN
        UPDATE invites
           SET revoked_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
         WHERE created_by = old.id AND revoked_at IS NULL;
    END"),
    trigger(name = "users_demotion_revokes_invites", sql = "CREATE TRIGGER users_demotion_revokes_invites
    AFTER UPDATE OF role ON users
    WHEN (CASE new.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
       < (CASE old.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
    BEGIN
        UPDATE invites
           SET revoked_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
         WHERE created_by = old.id AND revoked_at IS NULL;
    END"),
    trigger(name = "credential_generation_user_update", sql = "CREATE TRIGGER credential_generation_user_update
    AFTER UPDATE OF role, password_hash, username ON users BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END"),
    trigger(name = "credential_generation_user_delete", sql = "CREATE TRIGGER credential_generation_user_delete
    AFTER DELETE ON users BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END")
)]
#[derive(Clone, PartialEq, Eq)]
pub struct UserRow {
    #[orca(key)]
    pub id: String,
    pub username: String,
    #[orca(unique)]
    pub username_lower: String,
    pub password_hash: String,
    pub role: UserRole,
    pub created_at: String,
    pub password_updated_at: String,
    #[orca(default = "1970-01-01T00:00:00Z")]
    pub updated_at: String,
    #[orca(clear)]
    pub email: Option<String>,
    #[orca(default = false)]
    #[serde(default)]
    pub disabled: bool,
    pub user_handle: Option<Vec<u8>>,
}

impl std::fmt::Debug for UserRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserRow")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("role", &self.role)
            .field("password_hash", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id,
            username: row.username,
            role: row.role,
            created_at: row.created_at,
            password_updated_at: row.password_updated_at,
            email: row.email,
            disabled: row.disabled,
        }
    }
}

impl From<UserRow> for UserAuth {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id,
            username: row.username,
            role: row.role,
            password_hash: row.password_hash,
            disabled: row.disabled,
        }
    }
}

pub const NO_LOCAL_PASSWORD: &str = "!";

#[derive(Clone, Copy)]
pub struct NewUser<'a> {
    pub id: &'a str,
    pub username: &'a str,
    pub password_hash: &'a str,
    pub role: UserRole,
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

fn rows(tx: Tx<'_>) -> Result<Vec<UserRow>> {
    let mut all: Vec<UserRow> = tx.all()?;
    all.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(all)
}

fn changed(tx: Tx<'_>, id: &str, changes: &UserRowChanges) -> Result<bool> {
    let updated = tx.update::<UserRow, _>(&id, changes)?;
    if updated {
        db::replicate::notify_write("users");
    }
    Ok(updated)
}

pub fn insert(user: &NewUser<'_>) -> Result<User> {
    in_transaction(|tx| insert_in(tx, user))
}

pub fn insert_in(tx: Tx<'_>, user: &NewUser<'_>) -> Result<User> {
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
    let row = UserRow {
        id: id.to_owned(),
        username: username.to_owned(),
        username_lower: username.to_lowercase(),
        password_hash: password_hash.to_owned(),
        role,
        created_at: now.to_owned(),
        password_updated_at: now.to_owned(),
        updated_at: now.to_owned(),
        email: None,
        disabled: false,
        user_handle: None,
    };
    tx.insert(&row)?;
    tx.note_write("users", "username_lower", &row.username_lower)?;
    db::replicate::notify_write("users");
    Ok(row.into())
}

pub fn find_by_id(id: &str) -> Result<Option<User>> {
    reading(|tx| find_by_id_in(tx, id))
}

pub fn find_by_id_in(tx: Tx<'_>, id: &str) -> Result<Option<User>> {
    Ok(tx.get::<UserRow, _>(&id)?.map(User::from))
}

pub fn find_row(id: &str) -> Result<Option<UserRow>> {
    reading(|tx| tx.get(&id))
}

pub fn find_auth_by_username(username: &str) -> Result<Option<UserAuth>> {
    reading(|tx| find_auth_by_username_in(tx, username))
}

pub fn find_auth_by_username_in(tx: Tx<'_>, username: &str) -> Result<Option<UserAuth>> {
    let matched: Vec<UserRow> =
        tx.matching(&[("username_lower", value(&username.to_lowercase())?)])?;
    Ok(matched.into_iter().next().map(UserAuth::from))
}

pub fn set_password_hash(id: &str, new_hash: &str, now: &str) -> Result<bool> {
    in_transaction(|tx| {
        changed(
            tx,
            id,
            &UserRowChanges {
                password_hash: Some(new_hash.to_owned()),
                password_updated_at: Some(now.to_owned()),
                updated_at: Some(now.to_owned()),
                ..UserRowChanges::default()
            },
        )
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

pub fn set_email(id: &str, email: Option<&str>, now: &str) -> Result<bool> {
    in_transaction(|tx| set_email_in(tx, id, email, now))
}

pub fn set_email_in(tx: Tx<'_>, id: &str, email: Option<&str>, now: &str) -> Result<bool> {
    if let Some(addr) = email
        && !is_plausible_email(addr)
    {
        anyhow::bail!("not a plausible email address");
    }
    changed(
        tx,
        id,
        &UserRowChanges {
            email: Some(email.map(str::to_owned)),
            updated_at: Some(now.to_owned()),
            ..UserRowChanges::default()
        },
    )
}

fn is_active_super_admin(row: &UserRow) -> bool {
    row.role == UserRole::SuperAdmin && !row.disabled
}

pub fn set_role(id: &str, role: UserRole, now: &str) -> Result<bool> {
    in_transaction(|tx| set_role_in(tx, id, role, now))
}

pub fn set_role_in(tx: Tx<'_>, id: &str, role: UserRole, now: &str) -> Result<bool> {
    anyhow::ensure!(
        UserRole::ASSIGNABLE.contains(&role),
        "role '{role}' is not assignable: use one of {}",
        UserRole::ASSIGNABLE.map(UserRole::as_str).join(", ")
    );
    if role != UserRole::SuperAdmin {
        let demoting_a_super_admin = tx
            .get::<UserRow, _>(&id)?
            .is_some_and(|u| u.role == UserRole::SuperAdmin);
        anyhow::ensure!(
            !demoting_a_super_admin || count_super_admins_in(tx)? > 1,
            "refusing to demote the last super-admin on this system"
        );
    }
    changed(
        tx,
        id,
        &UserRowChanges {
            role: Some(role),
            updated_at: Some(now.to_owned()),
            ..UserRowChanges::default()
        },
    )
}

pub fn set_disabled(id: &str, disabled: bool, now: &str) -> Result<bool> {
    in_transaction(|tx| set_disabled_in(tx, id, disabled, now))
}

pub fn set_disabled_in(tx: Tx<'_>, id: &str, disabled: bool, now: &str) -> Result<bool> {
    if disabled {
        let disabling_a_super_admin = tx
            .get::<UserRow, _>(&id)?
            .is_some_and(|u| is_active_super_admin(&u));
        anyhow::ensure!(
            !disabling_a_super_admin || count_super_admins_in(tx)? > 1,
            "refusing to disable the last super-admin on this system"
        );
    }
    changed(
        tx,
        id,
        &UserRowChanges {
            disabled: Some(disabled),
            updated_at: Some(now.to_owned()),
            ..UserRowChanges::default()
        },
    )
}

fn counted(tx: Tx<'_>, keep: impl Fn(&UserRow) -> bool) -> Result<i64> {
    Ok(i64::try_from(rows(tx)?.iter().filter(|u| keep(u)).count())?)
}

pub fn count() -> Result<i64> {
    reading(|tx| counted(tx, |_| true))
}

pub fn count_admins() -> Result<i64> {
    reading(|tx| counted(tx, |u| u.role.is_admin()))
}

pub fn count_super_admins() -> Result<i64> {
    reading(count_super_admins_in)
}

pub fn count_super_admins_in(tx: Tx<'_>) -> Result<i64> {
    counted(tx, is_active_super_admin)
}

fn peer_row_username_is_valid(_conn: &Connection, row: &UserRow) -> bool {
    is_valid_username(&row.username) && row.username_lower == row.username.to_lowercase()
}

fn peer_may_delete(conn: &Connection, username_lower: &str) -> bool {
    let Ok(all) = rows(Tx::from(conn)) else {
        return false;
    };
    let Some(target) = all.iter().find(|u| u.username_lower == username_lower) else {
        return false;
    };
    let admins = all.iter().filter(|u| u.role.is_admin()).count();
    let super_admins = all
        .iter()
        .filter(|u| u.role == UserRole::SuperAdmin)
        .count();
    let last_admin = target.role.is_admin() && admins <= 1;
    let last_super_admin = target.role == UserRole::SuperAdmin && super_admins <= 1;
    !(last_admin || last_super_admin)
}

pub fn delete_by_id(id: &str) -> Result<bool> {
    in_transaction(|tx| delete_by_id_in(tx, id))
}

pub fn delete_by_id_in(tx: Tx<'_>, id: &str) -> Result<bool> {
    let Some(target) = tx.get::<UserRow, _>(&id)? else {
        return Ok(false);
    };
    if !tx.delete::<UserRow, _>(&id)? {
        return Ok(false);
    }
    tx.note_delete("users", "username_lower", &target.username_lower)?;
    db::replicate::notify_write("users");
    Ok(true)
}

pub fn list_full() -> Result<Vec<UserRow>> {
    reading(rows)
}

pub fn first_admin() -> Result<Option<User>> {
    Ok(reading(rows)?
        .into_iter()
        .find(|u| u.role.is_admin())
        .map(User::from))
}

pub fn list() -> Result<Vec<User>> {
    reading(list_in)
}

pub fn list_in(tx: Tx<'_>) -> Result<Vec<User>> {
    Ok(rows(tx)?.into_iter().map(User::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::{TestDb, test_db};
    use rusqlite::params;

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
    fn a_peer_row_with_an_invalid_username_is_rejected() {
        let (src, dst) = two_hosts();
        src.enter(|| set_email("u1", Some("a@example.test"), "2026-02-01T00:00:00Z"))
            .unwrap();
        let bundle = peer_bundle(&src, |r| {
            r.insert("username".into(), "Sc\u{430}tt".into());
        });
        db::replicate::merge_bundle(&dst.conn().unwrap(), bundle).unwrap();
        let got = dst.enter(|| find_by_id("u1")).unwrap().unwrap();
        assert_eq!(got.username, "Scott");
        assert_eq!(got.email, None);
    }

    #[test]
    fn insert_refuses_an_invalid_username() {
        let conn = test_db().unwrap();
        assert!(
            conn.enter(|| insert(&NewUser {
                id: "u1",
                username: "\u{430}lice",
                password_hash: "h",
                role: UserRole::User,
                now: "t0"
            }))
            .is_err()
        );
        assert!(
            conn.enter(|| insert(&NewUser {
                id: "u1",
                username: "al ice",
                password_hash: "h",
                role: UserRole::User,
                now: "t0"
            }))
            .is_err()
        );
        assert_eq!(conn.enter(count).unwrap(), 0);
    }

    #[test]
    fn case_insensitive_unique_and_lookup() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "Scott",
                password_hash: "h1",
                role: UserRole::Admin,
                now: "t0",
            })
        })
        .unwrap();
        assert!(
            conn.enter(|| insert(&NewUser {
                id: "u2",
                username: "scott",
                password_hash: "h2",
                role: UserRole::Member,
                now: "t0"
            }))
            .is_err()
        );

        let by_upper = conn
            .enter(|| find_auth_by_username("SCOTT"))
            .unwrap()
            .unwrap();
        let by_mixed = conn
            .enter(|| find_auth_by_username("sCoTt"))
            .unwrap()
            .unwrap();
        assert_eq!(by_upper.id, "u1");
        assert_eq!(by_mixed.id, "u1");
        assert_eq!(by_upper.username, "Scott");
    }

    #[expect(
        clippy::disallowed_types,
        reason = "replication bundle rows are untyped JSON"
    )]
    fn peer_bundle(
        src: &TestDb,
        edit: impl Fn(&mut orca::serde_json::Map<String, orca::serde_json::Value>),
    ) -> std::collections::BTreeMap<String, orca::serde_json::Value> {
        let mut bundle = db::replicate::export_all(&src.conn().unwrap()).unwrap();
        for row in bundle.get_mut("users").unwrap().as_array_mut().unwrap() {
            edit(row.as_object_mut().unwrap());
        }
        bundle
    }

    fn two_hosts() -> (TestDb, TestDb) {
        let src = test_db().unwrap();
        let dst = test_db().unwrap();
        for c in [&src, &dst] {
            c.enter(|| {
                insert(&NewUser {
                    id: "u1",
                    username: "Scott",
                    password_hash: "hash-v1",
                    role: UserRole::Member,
                    now: "2026-01-01T00:00:00Z",
                })
            })
            .unwrap();
        }
        (src, dst)
    }

    #[test]
    fn each_user_has_a_random_handle_a_peer_cannot_rewrite() {
        let (src, dst) = two_hosts();
        let handle = |c: &TestDb| {
            c.enter(|| find_row("u1"))
                .unwrap()
                .unwrap()
                .user_handle
                .unwrap()
        };
        let before = handle(&dst);
        assert_eq!(before.len(), 32);
        assert_ne!(before, handle(&src));
        let bundle = peer_bundle(&src, |r| {
            r.insert("user_handle".into(), orca::serde_json::json!([1, 2, 3]));
            r.insert("updated_at".into(), "2026-02-01T00:00:00Z".into());
        });
        db::replicate::merge_bundle(&dst.conn().unwrap(), bundle).unwrap();
        assert_eq!(handle(&dst), before);
    }

    #[test]
    fn peer_cannot_change_role_or_password_hash() {
        let (src, dst) = two_hosts();
        src.enter(|| set_email("u1", Some("a@example.test"), "2026-02-01T00:00:00Z"))
            .unwrap();
        let bundle = peer_bundle(&src, |r| {
            r.insert("role".into(), "admin".into());
            r.insert("password_hash".into(), "attacker".into());
        });
        db::replicate::merge_bundle(&dst.conn().unwrap(), bundle).unwrap();
        let got = dst
            .enter(|| find_auth_by_username("scott"))
            .unwrap()
            .unwrap();
        assert_eq!(got.role, UserRole::Member);
        assert_eq!(got.password_hash, "hash-v1");
    }

    #[test]
    fn local_email_change_replicates_out() {
        let (src, dst) = two_hosts();
        src.enter(|| set_email("u1", Some("a@example.test"), "2026-02-01T00:00:00Z"))
            .unwrap();
        db::replicate::merge_bundle(
            &dst.conn().unwrap(),
            db::replicate::export_all(&src.conn().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            dst.enter(|| find_by_id("u1"))
                .unwrap()
                .unwrap()
                .email
                .as_deref(),
            Some("a@example.test")
        );
    }

    #[test]
    fn refused_last_admin_delete_never_fires_later() {
        let src = test_db().unwrap();
        let dst = test_db().unwrap();
        for c in [&src, &dst] {
            c.enter(|| {
                insert(&NewUser {
                    id: "root",
                    username: "root",
                    password_hash: "h",
                    role: UserRole::Admin,
                    now: "2026-01-01T00:00:00Z",
                })
            })
            .unwrap();
        }
        assert!(src.enter(|| delete_by_id("root")).unwrap());
        let bundle = || db::replicate::export_all(&src.conn().unwrap()).unwrap();
        db::replicate::merge_bundle(&dst.conn().unwrap(), bundle()).unwrap();
        assert!(dst.enter(|| find_by_id("root")).unwrap().is_some());
        dst.enter(|| {
            insert(&NewUser {
                id: "second",
                username: "second",
                password_hash: "h",
                role: UserRole::Admin,
                now: "2026-01-02T00:00:00Z",
            })
        })
        .unwrap();
        db::replicate::merge_bundle(&dst.conn().unwrap(), bundle()).unwrap();
        assert!(dst.enter(|| find_by_id("root")).unwrap().is_some());
    }

    #[test]
    fn peer_cannot_introduce_a_new_user() {
        let src = test_db().unwrap();
        src.enter(|| {
            insert(&NewUser {
                id: "u9",
                username: "mallory",
                password_hash: "h",
                role: UserRole::Admin,
                now: "2026-01-01T00:00:00Z",
            })
        })
        .unwrap();
        let dst = test_db().unwrap();
        let n = db::replicate::merge_bundle(
            &dst.conn().unwrap(),
            db::replicate::export_all(&src.conn().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(n, 0);
        assert!(
            dst.enter(|| find_auth_by_username("mallory"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn local_admin_write_changes_protected_fields() {
        let (_, dst) = two_hosts();
        assert!(
            dst.enter(|| set_password_hash("u1", "hash-v2", "2026-02-01T00:00:00Z"))
                .unwrap()
        );
        assert_eq!(
            dst.enter(|| find_auth_by_username("scott"))
                .unwrap()
                .unwrap()
                .password_hash,
            "hash-v2"
        );
    }

    #[test]
    fn future_or_unparseable_lww_rejected() {
        for bad in ["9999-01-01T00:00:00Z", "not-a-time"] {
            let (src, dst) = two_hosts();
            let bundle = peer_bundle(&src, |r| {
                r.insert("email".into(), "e@example.test".into());
                r.insert("updated_at".into(), bad.into());
            });
            assert_eq!(
                db::replicate::merge_bundle(&dst.conn().unwrap(), bundle).unwrap(),
                0
            );
            assert_eq!(dst.enter(|| find_by_id("u1")).unwrap().unwrap().email, None);
        }
    }

    #[test]
    fn peer_cannot_rename_a_user_and_rejection_names_the_peer() {
        let (src, dst) = two_hosts();
        let bundle = peer_bundle(&src, |r| {
            r.insert("username".into(), "Mallory".into());
            r.insert("username_lower".into(), "mallory".into());
            r.insert("updated_at".into(), "2026-02-01T00:00:00Z".into());
        });
        ::replicate::replicate_table::with_merge_peer("peer-rename", || {
            db::replicate::merge_bundle(&dst.conn().unwrap(), bundle).unwrap()
        });
        assert!(
            dst.enter(|| find_auth_by_username("mallory"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            dst.enter(|| find_by_id("u1")).unwrap().unwrap().username,
            "Scott"
        );
        assert!(
            ::replicate::replicate_table::rejection_counts().contains_key(&(
                "peer-rename".into(),
                "users".into(),
                "peer change to protected fields dropped".into()
            ))
        );
    }

    #[test]
    fn digit_only_lww_never_wins() {
        let (src, dst) = two_hosts();
        let bundle = peer_bundle(&src, |r| {
            r.insert("email".into(), "e@example.test".into());
            r.insert("updated_at".into(), "9".into());
        });
        assert_eq!(
            db::replicate::merge_bundle(&dst.conn().unwrap(), bundle).unwrap(),
            0
        );
    }

    #[test]
    fn cross_row_unique_poison_is_skipped_not_fatal() {
        let dst = test_db().unwrap();
        dst.enter(|| {
            insert(&NewUser {
                id: "X",
                username: "scott",
                password_hash: "h",
                role: UserRole::Admin,
                now: "2026-01-01T00:00:00Z",
            })
        })
        .unwrap();
        dst.enter(|| {
            insert(&NewUser {
                id: "Y",
                username: "bob",
                password_hash: "h",
                role: UserRole::Member,
                now: "2026-01-01T00:00:00Z",
            })
        })
        .unwrap();
        dst.enter(|| {
            insert(&NewUser {
                id: "Z",
                username: "carol",
                password_hash: "h",
                role: UserRole::Member,
                now: "2026-01-01T00:00:00Z",
            })
        })
        .unwrap();

        let src = test_db().unwrap();
        src.enter(|| {
            insert(&NewUser {
                id: "Y",
                username: "scott",
                password_hash: "h",
                role: UserRole::Admin,
                now: "2026-03-01T00:00:00Z",
            })
        })
        .unwrap();
        src.enter(|| {
            insert(&NewUser {
                id: "Z",
                username: "carol",
                password_hash: "h",
                role: UserRole::Member,
                now: "2026-03-01T00:00:00Z",
            })
        })
        .unwrap();
        let bundle = db::replicate::export_all(&src.conn().unwrap()).unwrap();

        let merged = db::replicate::merge_bundle(&dst.conn().unwrap(), bundle).unwrap();
        assert_eq!(merged, 1, "clean row lands; poison row skipped");
        assert_eq!(
            dst.enter(|| find_auth_by_username("scott"))
                .unwrap()
                .unwrap()
                .id,
            "X",
            "poison row skipped, local row untouched"
        );
    }

    #[test]
    fn delete_records_op_keyed_by_username_lower() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "Scott",
                password_hash: "h",
                role: UserRole::Admin,
                now: "t0",
            })
        })
        .unwrap();
        assert!(conn.enter(|| delete_by_id("u1")).unwrap());
        assert!(
            conn.enter(|| find_by_id("u1")).unwrap().is_none(),
            "row is gone"
        );
        let (entity, op): (String, String) = conn
            .conn()
            .unwrap()
            .query_row(
                "SELECT entity, op FROM replication_ops WHERE key_val = 'scott'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(entity, "users");
        assert_eq!(op, "delete");
    }

    #[test]
    fn recreate_after_delete_supersedes_the_delete_op() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "scott",
                password_hash: "h1",
                role: UserRole::Admin,
                now: "t0",
            })
        })
        .unwrap();
        conn.enter(|| delete_by_id("u1")).unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u2",
                username: "scott",
                password_hash: "h2",
                role: UserRole::Admin,
                now: "t1",
            })
        })
        .unwrap();
        let op: String = conn
            .conn()
            .unwrap()
            .query_row(
                "SELECT op FROM replication_ops WHERE key_val = 'scott'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(op, "upsert", "re-create flips the tombstone");
        db::replication_ops::apply_pending_deletes(&conn.conn().unwrap()).unwrap();
        let got = conn
            .enter(|| find_auth_by_username("scott"))
            .unwrap()
            .unwrap();
        assert_eq!(got.id, "u2", "resurrected account survives");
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
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "example",
                password_hash: "h",
                role: UserRole::Member,
                now: "t0",
            })
        })
        .unwrap();
        assert_eq!(
            conn.enter(|| find_by_id("u1")).unwrap().unwrap().email,
            None
        );

        assert!(
            conn.enter(|| set_email("u1", Some("a@example.test"), "t1"))
                .unwrap()
        );
        assert_eq!(
            conn.enter(|| find_by_id("u1"))
                .unwrap()
                .unwrap()
                .email
                .as_deref(),
            Some("a@example.test")
        );

        assert!(conn.enter(|| set_email("u1", Some("bogus"), "t2")).is_err());
        assert_eq!(
            conn.enter(|| find_by_id("u1"))
                .unwrap()
                .unwrap()
                .email
                .as_deref(),
            Some("a@example.test")
        );

        assert!(conn.enter(|| set_email("u1", None, "t3")).unwrap());
        assert_eq!(
            conn.enter(|| find_by_id("u1")).unwrap().unwrap().email,
            None
        );
    }

    #[test]
    fn set_role_round_trips_and_rejects_unknown_roles() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: UserRole::Admin,
                now: "t0",
            })
        })
        .unwrap();

        assert!(
            conn.enter(|| set_role("u1", UserRole::SuperAdmin, "t1"))
                .unwrap()
        );
        assert_eq!(
            conn.enter(|| find_by_id("u1")).unwrap().unwrap().role,
            UserRole::SuperAdmin
        );

        let err = conn
            .enter(|| set_role("u1", UserRole::Member, "t2"))
            .unwrap_err();
        assert!(err.to_string().contains("is not assignable"), "{err}");
        assert_eq!(
            conn.enter(|| find_by_id("u1")).unwrap().unwrap().role,
            UserRole::SuperAdmin
        );

        assert!(
            !conn
                .enter(|| set_role("no-such-id", UserRole::Admin, "t3"))
                .unwrap()
        );
    }

    #[test]
    fn set_role_refuses_to_demote_the_last_super_admin() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: UserRole::SuperAdmin,
                now: "t0",
            })
        })
        .unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u2",
                username: "bob",
                password_hash: "h",
                role: UserRole::Admin,
                now: "t0",
            })
        })
        .unwrap();

        let err = conn
            .enter(|| set_role("u1", UserRole::Admin, "t1"))
            .unwrap_err();
        assert!(err.to_string().contains("last super-admin"), "{err}");

        assert!(
            conn.enter(|| set_role("u2", UserRole::SuperAdmin, "t2"))
                .unwrap()
        );
        assert!(
            conn.enter(|| set_role("u1", UserRole::Admin, "t3"))
                .unwrap()
        );
    }

    fn seed_credentials(conn: &Connection, uid: &str) {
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

    fn token_roles(conn: &Connection, uid: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT role FROM api_tokens WHERE user_id = ?1 ORDER BY role")
            .unwrap();
        stmt.query_map(params![uid], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn active_sessions(conn: &Connection, uid: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE user_id = ?1 AND revoked_at IS NULL",
            params![uid],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn demotion_deletes_admin_tokens_and_revokes_sessions() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: UserRole::Admin,
                now: "t0",
            })
        })
        .unwrap();
        seed_credentials(&conn.conn().unwrap(), "u1");
        assert!(conn.enter(|| set_role("u1", UserRole::User, "t1")).unwrap());
        assert_eq!(
            token_roles(&conn.conn().unwrap(), "u1"),
            vec!["read".to_owned()]
        );
        assert_eq!(active_sessions(&conn.conn().unwrap(), "u1"), 0);
    }

    #[test]
    fn demotion_within_admin_tier_keeps_admin_tokens_but_revokes_sessions() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u0",
                username: "root",
                password_hash: "h",
                role: UserRole::SuperAdmin,
                now: "t0",
            })
        })
        .unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: UserRole::SuperAdmin,
                now: "t0",
            })
        })
        .unwrap();
        seed_credentials(&conn.conn().unwrap(), "u1");
        assert!(
            conn.enter(|| set_role("u1", UserRole::Admin, "t1"))
                .unwrap()
        );
        assert_eq!(
            token_roles(&conn.conn().unwrap(), "u1"),
            vec!["admin".to_owned(), "read".to_owned()]
        );
        assert_eq!(active_sessions(&conn.conn().unwrap(), "u1"), 0);
    }

    #[test]
    fn promotion_leaves_tokens_and_sessions_alone() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: UserRole::User,
                now: "t0",
            })
        })
        .unwrap();
        seed_credentials(&conn.conn().unwrap(), "u1");
        assert!(
            conn.enter(|| set_role("u1", UserRole::Admin, "t1"))
                .unwrap()
        );
        assert_eq!(
            token_roles(&conn.conn().unwrap(), "u1"),
            vec!["admin".to_owned(), "read".to_owned()]
        );
        assert_eq!(active_sessions(&conn.conn().unwrap(), "u1"), 1);
    }

    fn allowed_roles(conn: &Connection) -> Vec<String> {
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
        let roles = allowed_roles(&test_db().unwrap().conn().unwrap());
        assert!(roles.len() > 1);
        for from in &roles {
            for to in &roles {
                let conn = test_db().unwrap();
                conn.enter(|| {
                    insert(&NewUser {
                        id: "u1",
                        username: "alice",
                        password_hash: "h",
                        role: UserRole::parse(from).unwrap(),
                        now: "t0",
                    })
                })
                .unwrap();
                seed_credentials(&conn.conn().unwrap(), "u1");
                conn.conn()
                    .unwrap()
                    .execute("UPDATE users SET role = ?1 WHERE id = 'u1'", params![to])
                    .unwrap();
                let demoted = contract::roles::role_rank(to) < contract::roles::role_rank(from);
                let admin_kept = !demoted
                    || contract::roles::role_rank(to) >= contract::roles::role_rank("admin");
                let expected_tokens: Vec<String> = if admin_kept {
                    vec!["admin".into(), "read".into()]
                } else {
                    vec!["read".into()]
                };
                assert_eq!(
                    token_roles(&conn.conn().unwrap(), "u1"),
                    expected_tokens,
                    "{from} -> {to}"
                );
                assert_eq!(
                    active_sessions(&conn.conn().unwrap(), "u1"),
                    i64::from(!demoted),
                    "{from} -> {to}"
                );
            }
        }
    }

    #[test]
    fn demotion_revokes_invites_by_role_rank_for_every_pair() {
        const ROLES: [&str; 7] = [
            "super-admin",
            "admin",
            "user",
            "member",
            "read-only",
            "read",
            "bogus",
        ];
        let db = test_db().unwrap();
        let conn = db.conn().unwrap();
        conn.execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        for from in ROLES {
            for to in ROLES {
                conn.execute_batch("DELETE FROM invites; DELETE FROM users;")
                    .unwrap();
                conn.execute(
                    "INSERT INTO users (id, username, username_lower, password_hash, role,
                                        created_at, password_updated_at, updated_at)
                     VALUES ('u1', 'alice', 'alice', 'h', ?1, 't0', 't0', 't0')",
                    params![from],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO invites (id, token_hash, created_by, created_by_name, grants,
                                          max_uses, created_at, expires_at)
                     VALUES ('i1', 'h1', 'u1', 'alice', '[]', 1, 0, 9999999999999)",
                    [],
                )
                .unwrap();
                conn.execute("UPDATE users SET role = ?1 WHERE id = 'u1'", params![to])
                    .unwrap();
                let revoked: bool = conn
                    .query_row(
                        "SELECT revoked_at IS NOT NULL FROM invites WHERE id = 'i1'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                let dropped = contract::roles::role_rank(to) < contract::roles::role_rank(from);
                assert_eq!(revoked, dropped, "{from} -> {to}");
            }
        }
    }

    #[test]
    fn replicated_role_write_applies_the_same_revocation() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: UserRole::Admin,
                now: "t0",
            })
        })
        .unwrap();
        seed_credentials(&conn.conn().unwrap(), "u1");
        conn.conn()
            .unwrap()
            .execute(
                "INSERT INTO users (id, username, username_lower, password_hash, role,
                                created_at, password_updated_at, updated_at)
             VALUES ('u1', 'alice', 'alice', 'h', 'read-only', 't0', 't0', 't9')
             ON CONFLICT(id) DO UPDATE SET role = excluded.role, updated_at = excluded.updated_at",
                [],
            )
            .unwrap();
        assert_eq!(
            token_roles(&conn.conn().unwrap(), "u1"),
            vec!["read".to_owned()]
        );
        assert_eq!(active_sessions(&conn.conn().unwrap(), "u1"), 0);
    }

    #[test]
    fn password_update_bumps_timestamp() {
        let conn = test_db().unwrap();
        conn.enter(|| {
            insert(&NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h1",
                role: UserRole::Member,
                now: "t0",
            })
        })
        .unwrap();
        assert!(conn.enter(|| set_password_hash("u1", "h2", "t1")).unwrap());
        let u = conn.enter(|| find_by_id("u1")).unwrap().unwrap();
        assert_eq!(u.password_updated_at, "t1");
    }

    #[test]
    fn replicated_delete_removes_the_user_on_a_second_store() {
        let (src, dst) = two_hosts();
        dst.enter(|| {
            insert(&NewUser {
                id: "a1",
                username: "root",
                password_hash: "h",
                role: UserRole::Admin,
                now: "2026-01-01T00:00:00Z",
            })
        })
        .unwrap();
        assert!(src.enter(|| delete_by_id("u1")).unwrap());
        ::replicate::replicate_table::with_merge_peer("peer-a", || {
            db::replicate::merge_bundle(
                &dst.conn().unwrap(),
                db::replicate::export_all(&src.conn().unwrap()).unwrap(),
            )
            .unwrap()
        });
        assert!(
            dst.enter(|| find_auth_by_username("scott"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn replicated_delete_never_removes_the_last_admin() {
        let src = test_db().unwrap();
        let dst = test_db().unwrap();
        for c in [&src, &dst] {
            c.enter(|| {
                insert(&NewUser {
                    id: "a1",
                    username: "root",
                    password_hash: "h",
                    role: UserRole::Admin,
                    now: "2026-01-01T00:00:00Z",
                })
            })
            .unwrap();
        }
        assert!(src.enter(|| delete_by_id("a1")).unwrap());
        ::replicate::replicate_table::with_merge_peer("peer-a", || {
            db::replicate::merge_bundle(
                &dst.conn().unwrap(),
                db::replicate::export_all(&src.conn().unwrap()).unwrap(),
            )
            .unwrap()
        });
        assert!(
            dst.enter(|| find_auth_by_username("root"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }
}

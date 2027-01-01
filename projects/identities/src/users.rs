use anyhow::Result;
use db::table::{Tx, value};
use rusqlite::Connection;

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
    pub role: String,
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

const ADMIN_ROLES: [&str; 2] = ["admin", "super-admin"];

fn rows(conn: &Connection) -> Result<Vec<UserRow>> {
    let mut all: Vec<UserRow> = Tx::from(conn).all()?;
    all.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(all)
}

fn row(conn: &Connection, id: &str) -> Result<Option<UserRow>> {
    Tx::from(conn).get(&id)
}

fn changed(conn: &Connection, id: &str, changes: &UserRowChanges) -> Result<bool> {
    let updated = Tx::from(conn).update::<UserRow, _>(&id, changes)?;
    if updated {
        db::replicate::notify_write("users");
    }
    Ok(updated)
}

pub fn insert(conn: &Connection, user: &NewUser<'_>) -> Result<User> {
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
        role: role.to_owned(),
        created_at: now.to_owned(),
        password_updated_at: now.to_owned(),
        updated_at: now.to_owned(),
        email: None,
        disabled: false,
        user_handle: None,
    };
    Tx::from(conn).insert(&row)?;
    db::replication_ops::note_write(
        conn,
        "users",
        "username_lower",
        &row.username_lower,
        utils::time::now_millis_since_epoch(),
    )?;
    db::replicate::notify_write("users");
    Ok(row.into())
}

pub fn find_by_id(conn: &Connection, id: &str) -> Result<Option<User>> {
    Ok(row(conn, id)?.map(User::from))
}

pub fn find_auth_by_username(conn: &Connection, username: &str) -> Result<Option<UserAuth>> {
    let matched: Vec<UserRow> =
        Tx::from(conn).matching(&[("username_lower", value(&username.to_lowercase())?)])?;
    Ok(matched.into_iter().next().map(UserAuth::from))
}

pub fn set_password_hash(conn: &Connection, id: &str, new_hash: &str, now: &str) -> Result<bool> {
    changed(
        conn,
        id,
        &UserRowChanges {
            password_hash: Some(new_hash.to_owned()),
            password_updated_at: Some(now.to_owned()),
            updated_at: Some(now.to_owned()),
            ..UserRowChanges::default()
        },
    )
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

pub fn set_email(conn: &Connection, id: &str, email: Option<&str>, now: &str) -> Result<bool> {
    if let Some(addr) = email
        && !is_plausible_email(addr)
    {
        anyhow::bail!("not a plausible email address");
    }
    changed(
        conn,
        id,
        &UserRowChanges {
            email: Some(email.map(str::to_owned)),
            updated_at: Some(now.to_owned()),
            ..UserRowChanges::default()
        },
    )
}

pub const ASSIGNABLE_ROLES: &[&str] = &["read-only", "user", "admin", "super-admin"];

fn is_active_super_admin(row: &UserRow) -> bool {
    row.role == "super-admin" && !row.disabled
}

pub fn set_role(conn: &Connection, id: &str, role: &str, now: &str) -> Result<bool> {
    anyhow::ensure!(
        ASSIGNABLE_ROLES.contains(&role),
        "unknown role '{role}': must be one of {}",
        ASSIGNABLE_ROLES.join(", ")
    );
    if role != "super-admin" {
        let demoting_a_super_admin = row(conn, id)?.is_some_and(|u| u.role == "super-admin");
        anyhow::ensure!(
            !demoting_a_super_admin || count_super_admins(conn)? > 1,
            "refusing to demote the last super-admin on this system"
        );
    }
    changed(
        conn,
        id,
        &UserRowChanges {
            role: Some(role.to_owned()),
            updated_at: Some(now.to_owned()),
            ..UserRowChanges::default()
        },
    )
}

pub fn set_disabled(conn: &Connection, id: &str, disabled: bool, now: &str) -> Result<bool> {
    if disabled {
        let disabling_a_super_admin = row(conn, id)?.is_some_and(|u| is_active_super_admin(&u));
        anyhow::ensure!(
            !disabling_a_super_admin || count_super_admins(conn)? > 1,
            "refusing to disable the last super-admin on this system"
        );
    }
    changed(
        conn,
        id,
        &UserRowChanges {
            disabled: Some(disabled),
            updated_at: Some(now.to_owned()),
            ..UserRowChanges::default()
        },
    )
}

fn counted(conn: &Connection, keep: impl Fn(&UserRow) -> bool) -> Result<i64> {
    Ok(i64::try_from(
        rows(conn)?.iter().filter(|u| keep(u)).count(),
    )?)
}

pub fn count(conn: &Connection) -> Result<i64> {
    counted(conn, |_| true)
}

pub fn count_admins(conn: &Connection) -> Result<i64> {
    counted(conn, |u| ADMIN_ROLES.contains(&u.role.as_str()))
}

pub fn count_super_admins(conn: &Connection) -> Result<i64> {
    counted(conn, is_active_super_admin)
}

fn peer_row_username_is_valid(_conn: &Connection, row: &UserRow) -> bool {
    is_valid_username(&row.username) && row.username_lower == row.username.to_lowercase()
}

fn peer_may_delete(conn: &Connection, username_lower: &str) -> bool {
    let Ok(all) = rows(conn) else {
        return false;
    };
    let Some(target) = all.iter().find(|u| u.username_lower == username_lower) else {
        return false;
    };
    let admins = all
        .iter()
        .filter(|u| ADMIN_ROLES.contains(&u.role.as_str()))
        .count();
    let super_admins = all.iter().filter(|u| u.role == "super-admin").count();
    let last_admin = ADMIN_ROLES.contains(&target.role.as_str()) && admins <= 1;
    let last_super_admin = target.role == "super-admin" && super_admins <= 1;
    !(last_admin || last_super_admin)
}

pub fn delete_by_id(conn: &Connection, id: &str) -> Result<bool> {
    let Some(target) = row(conn, id)? else {
        return Ok(false);
    };
    if !Tx::from(conn).delete::<UserRow, _>(&id)? {
        return Ok(false);
    }
    db::replication_ops::note_delete(
        conn,
        "users",
        "username_lower",
        &target.username_lower,
        utils::time::now_millis_since_epoch(),
    )?;
    db::replicate::notify_write("users");
    Ok(true)
}

pub fn list_full(conn: &Connection) -> Result<Vec<UserRow>> {
    rows(conn)
}

pub fn first_admin(conn: &Connection) -> Result<Option<User>> {
    Ok(rows(conn)?
        .into_iter()
        .find(|u| ADMIN_ROLES.contains(&u.role.as_str()))
        .map(User::from))
}

pub fn list(conn: &Connection) -> Result<Vec<User>> {
    Ok(rows(conn)?.into_iter().map(User::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;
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
        set_email(&src, "u1", Some("a@example.test"), "2026-02-01T00:00:00Z").unwrap();
        let bundle = peer_bundle(&src, |r| {
            r.insert("username".into(), "Sc\u{430}tt".into());
        });
        db::replicate::merge_bundle(&dst, bundle).unwrap();
        let got = find_by_id(&dst, "u1").unwrap().unwrap();
        assert_eq!(got.username, "Scott");
        assert_eq!(got.email, None);
    }

    #[test]
    fn insert_refuses_an_invalid_username() {
        let conn = test_conn().unwrap();
        assert!(
            insert(
                &conn,
                &NewUser {
                    id: "u1",
                    username: "\u{430}lice",
                    password_hash: "h",
                    role: "user",
                    now: "t0"
                }
            )
            .is_err()
        );
        assert!(
            insert(
                &conn,
                &NewUser {
                    id: "u1",
                    username: "al ice",
                    password_hash: "h",
                    role: "user",
                    now: "t0"
                }
            )
            .is_err()
        );
        assert_eq!(count(&conn).unwrap(), 0);
    }

    #[test]
    fn case_insensitive_unique_and_lookup() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "Scott",
                password_hash: "h1",
                role: "admin",
                now: "t0",
            },
        )
        .unwrap();
        assert!(
            insert(
                &conn,
                &NewUser {
                    id: "u2",
                    username: "scott",
                    password_hash: "h2",
                    role: "member",
                    now: "t0"
                }
            )
            .is_err()
        );

        let by_upper = find_auth_by_username(&conn, "SCOTT").unwrap().unwrap();
        let by_mixed = find_auth_by_username(&conn, "sCoTt").unwrap().unwrap();
        assert_eq!(by_upper.id, "u1");
        assert_eq!(by_mixed.id, "u1");
        assert_eq!(by_upper.username, "Scott");
    }

    #[expect(
        clippy::disallowed_types,
        reason = "replication bundle rows are untyped JSON"
    )]
    fn peer_bundle(
        src: &Connection,
        edit: impl Fn(&mut orca::serde_json::Map<String, orca::serde_json::Value>),
    ) -> std::collections::BTreeMap<String, orca::serde_json::Value> {
        let mut bundle = db::replicate::export_all(src).unwrap();
        for row in bundle.get_mut("users").unwrap().as_array_mut().unwrap() {
            edit(row.as_object_mut().unwrap());
        }
        bundle
    }

    fn two_hosts() -> (Connection, Connection) {
        let src = test_conn().unwrap();
        let dst = test_conn().unwrap();
        for c in [&src, &dst] {
            insert(
                c,
                &NewUser {
                    id: "u1",
                    username: "Scott",
                    password_hash: "hash-v1",
                    role: "member",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
        }
        (src, dst)
    }

    #[test]
    fn each_user_has_a_random_handle_a_peer_cannot_rewrite() {
        let (src, dst) = two_hosts();
        let handle = |c: &Connection| row(c, "u1").unwrap().unwrap().user_handle.unwrap();
        let before = handle(&dst);
        assert_eq!(before.len(), 32);
        assert_ne!(before, handle(&src));
        let bundle = peer_bundle(&src, |r| {
            r.insert("user_handle".into(), orca::serde_json::json!([1, 2, 3]));
            r.insert("updated_at".into(), "2026-02-01T00:00:00Z".into());
        });
        db::replicate::merge_bundle(&dst, bundle).unwrap();
        assert_eq!(handle(&dst), before);
    }

    #[test]
    fn peer_cannot_change_role_or_password_hash() {
        let (src, dst) = two_hosts();
        set_email(&src, "u1", Some("a@example.test"), "2026-02-01T00:00:00Z").unwrap();
        let bundle = peer_bundle(&src, |r| {
            r.insert("role".into(), "admin".into());
            r.insert("password_hash".into(), "attacker".into());
        });
        db::replicate::merge_bundle(&dst, bundle).unwrap();
        let got = find_auth_by_username(&dst, "scott").unwrap().unwrap();
        assert_eq!(got.role, "member");
        assert_eq!(got.password_hash, "hash-v1");
    }

    #[test]
    fn local_email_change_replicates_out() {
        let (src, dst) = two_hosts();
        set_email(&src, "u1", Some("a@example.test"), "2026-02-01T00:00:00Z").unwrap();
        db::replicate::merge_bundle(&dst, db::replicate::export_all(&src).unwrap()).unwrap();
        assert_eq!(
            find_by_id(&dst, "u1").unwrap().unwrap().email.as_deref(),
            Some("a@example.test")
        );
    }

    #[test]
    fn refused_last_admin_delete_never_fires_later() {
        let src = test_conn().unwrap();
        let dst = test_conn().unwrap();
        for c in [&src, &dst] {
            insert(
                c,
                &NewUser {
                    id: "root",
                    username: "root",
                    password_hash: "h",
                    role: "admin",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
        }
        assert!(delete_by_id(&src, "root").unwrap());
        let bundle = || db::replicate::export_all(&src).unwrap();
        db::replicate::merge_bundle(&dst, bundle()).unwrap();
        assert!(find_by_id(&dst, "root").unwrap().is_some());
        insert(
            &dst,
            &NewUser {
                id: "second",
                username: "second",
                password_hash: "h",
                role: "admin",
                now: "2026-01-02T00:00:00Z",
            },
        )
        .unwrap();
        db::replicate::merge_bundle(&dst, bundle()).unwrap();
        assert!(find_by_id(&dst, "root").unwrap().is_some());
    }

    #[test]
    fn peer_cannot_introduce_a_new_user() {
        let src = test_conn().unwrap();
        insert(
            &src,
            &NewUser {
                id: "u9",
                username: "mallory",
                password_hash: "h",
                role: "admin",
                now: "2026-01-01T00:00:00Z",
            },
        )
        .unwrap();
        let dst = test_conn().unwrap();
        let n =
            db::replicate::merge_bundle(&dst, db::replicate::export_all(&src).unwrap()).unwrap();
        assert_eq!(n, 0);
        assert!(find_auth_by_username(&dst, "mallory").unwrap().is_none());
    }

    #[test]
    fn local_admin_write_changes_protected_fields() {
        let (_, dst) = two_hosts();
        assert!(set_password_hash(&dst, "u1", "hash-v2", "2026-02-01T00:00:00Z").unwrap());
        assert_eq!(
            find_auth_by_username(&dst, "scott")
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
            assert_eq!(db::replicate::merge_bundle(&dst, bundle).unwrap(), 0);
            assert_eq!(find_by_id(&dst, "u1").unwrap().unwrap().email, None);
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
            db::replicate::merge_bundle(&dst, bundle).unwrap()
        });
        assert!(find_auth_by_username(&dst, "mallory").unwrap().is_none());
        assert_eq!(find_by_id(&dst, "u1").unwrap().unwrap().username, "Scott");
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
        assert_eq!(db::replicate::merge_bundle(&dst, bundle).unwrap(), 0);
    }

    #[test]
    fn cross_row_unique_poison_is_skipped_not_fatal() {
        let dst = test_conn().unwrap();
        insert(
            &dst,
            &NewUser {
                id: "X",
                username: "scott",
                password_hash: "h",
                role: "admin",
                now: "2026-01-01T00:00:00Z",
            },
        )
        .unwrap();
        insert(
            &dst,
            &NewUser {
                id: "Y",
                username: "bob",
                password_hash: "h",
                role: "member",
                now: "2026-01-01T00:00:00Z",
            },
        )
        .unwrap();
        insert(
            &dst,
            &NewUser {
                id: "Z",
                username: "carol",
                password_hash: "h",
                role: "member",
                now: "2026-01-01T00:00:00Z",
            },
        )
        .unwrap();

        let src = test_conn().unwrap();
        insert(
            &src,
            &NewUser {
                id: "Y",
                username: "scott",
                password_hash: "h",
                role: "admin",
                now: "2026-03-01T00:00:00Z",
            },
        )
        .unwrap();
        insert(
            &src,
            &NewUser {
                id: "Z",
                username: "carol",
                password_hash: "h",
                role: "member",
                now: "2026-03-01T00:00:00Z",
            },
        )
        .unwrap();
        let bundle = db::replicate::export_all(&src).unwrap();

        let merged = db::replicate::merge_bundle(&dst, bundle).unwrap();
        assert_eq!(merged, 1, "clean row lands; poison row skipped");
        assert_eq!(
            find_auth_by_username(&dst, "scott").unwrap().unwrap().id,
            "X",
            "poison row skipped, local row untouched"
        );
    }

    #[test]
    fn delete_records_op_keyed_by_username_lower() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "Scott",
                password_hash: "h",
                role: "admin",
                now: "t0",
            },
        )
        .unwrap();
        assert!(delete_by_id(&conn, "u1").unwrap());
        assert!(find_by_id(&conn, "u1").unwrap().is_none(), "row is gone");
        let (entity, op): (String, String) = conn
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
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "scott",
                password_hash: "h1",
                role: "admin",
                now: "t0",
            },
        )
        .unwrap();
        delete_by_id(&conn, "u1").unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u2",
                username: "scott",
                password_hash: "h2",
                role: "admin",
                now: "t1",
            },
        )
        .unwrap();
        let op: String = conn
            .query_row(
                "SELECT op FROM replication_ops WHERE key_val = 'scott'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(op, "upsert", "re-create flips the tombstone");
        db::replication_ops::apply_pending_deletes(&conn).unwrap();
        let got = find_auth_by_username(&conn, "scott").unwrap().unwrap();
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
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "example",
                password_hash: "h",
                role: "member",
                now: "t0",
            },
        )
        .unwrap();
        assert_eq!(find_by_id(&conn, "u1").unwrap().unwrap().email, None);

        assert!(set_email(&conn, "u1", Some("a@example.test"), "t1").unwrap());
        assert_eq!(
            find_by_id(&conn, "u1").unwrap().unwrap().email.as_deref(),
            Some("a@example.test")
        );

        assert!(set_email(&conn, "u1", Some("bogus"), "t2").is_err());
        assert_eq!(
            find_by_id(&conn, "u1").unwrap().unwrap().email.as_deref(),
            Some("a@example.test")
        );

        assert!(set_email(&conn, "u1", None, "t3").unwrap());
        assert_eq!(find_by_id(&conn, "u1").unwrap().unwrap().email, None);
    }

    #[test]
    fn set_role_round_trips_and_rejects_unknown_roles() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: "admin",
                now: "t0",
            },
        )
        .unwrap();

        assert!(set_role(&conn, "u1", "super-admin", "t1").unwrap());
        assert_eq!(
            find_by_id(&conn, "u1").unwrap().unwrap().role,
            "super-admin"
        );

        let err = set_role(&conn, "u1", "wizard", "t2").unwrap_err();
        assert!(err.to_string().contains("unknown role"), "{err}");
        assert_eq!(
            find_by_id(&conn, "u1").unwrap().unwrap().role,
            "super-admin"
        );

        assert!(!set_role(&conn, "no-such-id", "admin", "t3").unwrap());
    }

    #[test]
    fn set_role_refuses_to_demote_the_last_super_admin() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: "super-admin",
                now: "t0",
            },
        )
        .unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u2",
                username: "bob",
                password_hash: "h",
                role: "admin",
                now: "t0",
            },
        )
        .unwrap();

        let err = set_role(&conn, "u1", "admin", "t1").unwrap_err();
        assert!(err.to_string().contains("last super-admin"), "{err}");

        assert!(set_role(&conn, "u2", "super-admin", "t2").unwrap());
        assert!(set_role(&conn, "u1", "admin", "t3").unwrap());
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
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: "admin",
                now: "t0",
            },
        )
        .unwrap();
        seed_credentials(&conn, "u1");
        assert!(set_role(&conn, "u1", "user", "t1").unwrap());
        assert_eq!(token_roles(&conn, "u1"), vec!["read".to_owned()]);
        assert_eq!(active_sessions(&conn, "u1"), 0);
    }

    #[test]
    fn demotion_within_admin_tier_keeps_admin_tokens_but_revokes_sessions() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u0",
                username: "root",
                password_hash: "h",
                role: "super-admin",
                now: "t0",
            },
        )
        .unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: "super-admin",
                now: "t0",
            },
        )
        .unwrap();
        seed_credentials(&conn, "u1");
        assert!(set_role(&conn, "u1", "admin", "t1").unwrap());
        assert_eq!(
            token_roles(&conn, "u1"),
            vec!["admin".to_owned(), "read".to_owned()]
        );
        assert_eq!(active_sessions(&conn, "u1"), 0);
    }

    #[test]
    fn promotion_leaves_tokens_and_sessions_alone() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: "user",
                now: "t0",
            },
        )
        .unwrap();
        seed_credentials(&conn, "u1");
        assert!(set_role(&conn, "u1", "admin", "t1").unwrap());
        assert_eq!(
            token_roles(&conn, "u1"),
            vec!["admin".to_owned(), "read".to_owned()]
        );
        assert_eq!(active_sessions(&conn, "u1"), 1);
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
        let roles = allowed_roles(&test_conn().unwrap());
        assert!(roles.len() > 1);
        for from in &roles {
            for to in &roles {
                let conn = test_conn().unwrap();
                insert(
                    &conn,
                    &NewUser {
                        id: "u1",
                        username: "alice",
                        password_hash: "h",
                        role: from,
                        now: "t0",
                    },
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
    fn replicated_role_write_applies_the_same_revocation() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h",
                role: "admin",
                now: "t0",
            },
        )
        .unwrap();
        seed_credentials(&conn, "u1");
        conn.execute(
            "INSERT INTO users (id, username, username_lower, password_hash, role,
                                created_at, password_updated_at, updated_at)
             VALUES ('u1', 'alice', 'alice', 'h', 'read-only', 't0', 't0', 't9')
             ON CONFLICT(id) DO UPDATE SET role = excluded.role, updated_at = excluded.updated_at",
            [],
        )
        .unwrap();
        assert_eq!(token_roles(&conn, "u1"), vec!["read".to_owned()]);
        assert_eq!(active_sessions(&conn, "u1"), 0);
    }

    #[test]
    fn password_update_bumps_timestamp() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewUser {
                id: "u1",
                username: "alice",
                password_hash: "h1",
                role: "member",
                now: "t0",
            },
        )
        .unwrap();
        assert!(set_password_hash(&conn, "u1", "h2", "t1").unwrap());
        let u = find_by_id(&conn, "u1").unwrap().unwrap();
        assert_eq!(u.password_updated_at, "t1");
    }

    #[test]
    fn replicated_delete_removes_the_user_on_a_second_store() {
        let (src, dst) = two_hosts();
        insert(
            &dst,
            &NewUser {
                id: "a1",
                username: "root",
                password_hash: "h",
                role: "admin",
                now: "2026-01-01T00:00:00Z",
            },
        )
        .unwrap();
        assert!(delete_by_id(&src, "u1").unwrap());
        ::replicate::replicate_table::with_merge_peer("peer-a", || {
            db::replicate::merge_bundle(&dst, db::replicate::export_all(&src).unwrap()).unwrap()
        });
        assert!(find_auth_by_username(&dst, "scott").unwrap().is_none());
    }

    #[test]
    fn replicated_delete_never_removes_the_last_admin() {
        let src = test_conn().unwrap();
        let dst = test_conn().unwrap();
        for c in [&src, &dst] {
            insert(
                c,
                &NewUser {
                    id: "a1",
                    username: "root",
                    password_hash: "h",
                    role: "admin",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
        }
        assert!(delete_by_id(&src, "a1").unwrap());
        ::replicate::replicate_table::with_merge_peer("peer-a", || {
            db::replicate::merge_bundle(&dst, db::replicate::export_all(&src).unwrap()).unwrap()
        });
        assert!(find_auth_by_username(&dst, "root").unwrap().is_some());
    }

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }
}

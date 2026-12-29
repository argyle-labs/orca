use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Datum, Dialect, Store, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberRole {
    pub system_id: String,
    pub role_name: String,
    pub credential_ref: String,
}

impl MemberRole {
    pub fn for_system(
        system_id: &str,
        dialect: Dialect,
        ref_prefix: &str,
    ) -> Result<Self, StoreError> {
        let is_uuid =
            system_id.len() == 36 && system_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        if !is_uuid {
            return Err(StoreError::InvalidSystemId(system_id.to_owned()));
        }
        let compact: String = system_id
            .chars()
            .filter(|c| *c != '-')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let full = format!("orca_member_{compact}");
        let role_name = match dialect {
            Dialect::Mysql => compact,
            Dialect::Sqlite | Dialect::Postgres => full.clone(),
        };
        Ok(Self {
            system_id: system_id.to_ascii_lowercase(),
            credential_ref: format!("{ref_prefix}{full}/client-tls"),
            role_name,
        })
    }

    fn create_statement(&self, dialect: Dialect) -> Option<String> {
        match dialect {
            Dialect::Postgres => Some(format!("CREATE ROLE {} LOGIN NOINHERIT", self.role_name)),
            Dialect::Mysql => Some(format!(
                "CREATE USER IF NOT EXISTS '{0}'@'%' REQUIRE SUBJECT '/CN={0}'",
                self.role_name
            )),
            Dialect::Sqlite => None,
        }
    }
}

pub async fn provision_member_role(
    store: &dyn Store,
    system_id: &str,
    ref_prefix: &str,
) -> Result<MemberRole, StoreError> {
    let role = MemberRole::for_system(system_id, store.dialect(), ref_prefix)?;
    let existing = store
        .query(
            "SELECT role_name FROM member_roles WHERE system_id = $1",
            &[Datum::Text(role.system_id.clone())],
        )
        .await?;
    if !existing.is_empty() {
        return Ok(role);
    }
    if let Some(statement) = role.create_statement(store.dialect()) {
        store.execute(&statement, &[]).await?;
    }
    store
        .execute(
            "INSERT INTO member_roles (system_id, role_name, credential_ref, created_at_ms) VALUES ($1, $2, $3, $4)",
            &[
                Datum::Text(role.system_id.clone()),
                Datum::Text(role.role_name.clone()),
                Datum::Text(role.credential_ref.clone()),
                Datum::Int(now_ms()),
            ],
        )
        .await?;
    Ok(role)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0193f1a2-7b3c-7d4e-8f90-a1b2c3d4e5f6";
    const PREFIX: &str = "vault://orca/";

    #[test]
    fn names_the_role_after_the_system() {
        let role = MemberRole::for_system(ID, Dialect::Postgres, PREFIX).ok();
        assert_eq!(
            role.map(|r| r.role_name),
            Some("orca_member_0193f1a27b3c7d4e8f90a1b2c3d4e5f6".to_owned())
        );
    }

    #[test]
    fn the_credential_ref_lives_under_the_given_prefix() {
        let role = MemberRole::for_system(ID, Dialect::Postgres, PREFIX).ok();
        assert_eq!(
            role.map(|r| r.credential_ref),
            Some("vault://orca/orca_member_0193f1a27b3c7d4e8f90a1b2c3d4e5f6/client-tls".to_owned())
        );
    }

    #[test]
    fn mysql_role_fits_the_user_name_limit() {
        let role = MemberRole::for_system(ID, Dialect::Mysql, PREFIX).ok();
        assert_eq!(role.map(|r| r.role_name.len()), Some(32));
    }

    #[test]
    fn refuses_ids_that_could_inject_sql() {
        assert!(
            MemberRole::for_system("x'; DROP ROLE postgres; --", Dialect::Postgres, PREFIX)
                .is_err()
        );
    }
}

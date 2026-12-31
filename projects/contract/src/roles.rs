#[derive::orca_struct(args, copy, eq, ord, rename_all = "kebab-case")]
pub enum RoleName {
    Any,
    Read,
    ReadOnly,
    Member,
    User,
    Admin,
    SuperAdmin,
}

impl RoleName {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Read => "read",
            Self::ReadOnly => "read-only",
            Self::Member => "member",
            Self::User => "user",
            Self::Admin => "admin",
            Self::SuperAdmin => "super-admin",
        }
    }

    #[must_use]
    pub fn of_stored(stored: &str) -> Option<Self> {
        [
            Self::Any,
            Self::Read,
            Self::ReadOnly,
            Self::Member,
            Self::User,
            Self::Admin,
            Self::SuperAdmin,
        ]
        .into_iter()
        .find(|role| role.as_str() == stored)
    }
}

#[must_use]
pub fn role_rank(role: &str) -> u8 {
    match role {
        "super-admin" => 4,
        "admin" => 3,
        "user" | "member" => 2,
        "read-only" | "read" => 1,
        _ => 0,
    }
}

#[must_use]
pub fn satisfies(caller_role: &str, required: &str) -> bool {
    let need = role_rank(required);
    (need > 0 || required == "any") && role_rank(caller_role) >= need
}

#[must_use]
pub fn effective_role<'a>(user_role: &'a str, token_role: &'a str) -> &'a str {
    if role_rank(token_role) < role_rank(user_role) {
        token_role
    } else {
        user_role
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Reveal,
}

#[must_use]
pub fn grants(role: &str, capability: Capability) -> bool {
    match capability {
        Capability::Reveal => satisfies(role, RoleName::SuperAdmin.as_str()),
    }
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum CallerRole {
    Any,
    Unranked,
    ReadOnly,
    User,
    Admin,
    SuperAdmin,
}

impl CallerRole {
    #[must_use]
    pub fn of(role: &str) -> Self {
        match role_rank(role) {
            4 => Self::SuperAdmin,
            3 => Self::Admin,
            2 => Self::User,
            1 => Self::ReadOnly,
            _ if role.is_empty() || role == "any" => Self::Any,
            _ => Self::Unranked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_super_admin_may_reveal() {
        assert!(grants("super-admin", Capability::Reveal));
        assert!(!grants("admin", Capability::Reveal));
        assert!(!grants("", Capability::Reveal));
    }

    #[test]
    fn caller_role_keeps_every_distinction_authorization_makes() {
        let roles = ["", "any", "guest", "read", "member", "admin", "super-admin"];
        let typed: Vec<CallerRole> = roles.iter().map(|r| CallerRole::of(r)).collect();
        assert_eq!(
            typed,
            [
                CallerRole::Any,
                CallerRole::Any,
                CallerRole::Unranked,
                CallerRole::ReadOnly,
                CallerRole::User,
                CallerRole::Admin,
                CallerRole::SuperAdmin,
            ]
        );
    }

    #[test]
    fn admin_tiers_pass_admin() {
        assert!(satisfies("admin", "admin"));
        assert!(satisfies("super-admin", "admin"));
    }

    #[test]
    fn lower_tiers_fail_admin() {
        assert!(!satisfies("read", "admin"));
        assert!(!satisfies("member", "admin"));
    }

    #[test]
    fn unknown_roles_fail_closed() {
        assert!(!satisfies("bogus", "read"));
        assert!(!satisfies("super-admin", "bogus"));
        assert!(!satisfies("", "admin"));
    }

    #[test]
    fn any_passes_every_caller() {
        assert!(satisfies("admin", "any"));
        assert!(satisfies("", "any"));
        assert!(satisfies("bogus", "any"));
    }

    #[test]
    fn empty_required_is_refused() {
        assert!(!satisfies("super-admin", ""));
        assert!(!satisfies("", ""));
    }

    #[test]
    fn aliases_rank_with_their_tier() {
        assert!(satisfies("member", "user"));
        assert!(satisfies("read-only", "read"));
    }
}

use serde::Serialize;

#[derive::orca_struct(serialize_only, no_schema, copy, eq, verbatim)]
pub struct GrantDef {
    pub id: &'static str,
    pub preview: &'static str,
    pub role: &'static str,
}

pub const CATALOG: &[GrantDef] = &[
    GrantDef {
        id: "role:read-only",
        preview: "Call orca verbs that require the read role or none. No admin verbs and no writes.",
        role: "read-only",
    },
    GrantDef {
        id: "role:user",
        preview: "Call orca verbs that require the user role or below. No admin verbs.",
        role: "user",
    },
    GrantDef {
        id: "role:admin",
        preview: "Call every orca verb that requires the admin role or below, including inviting users and minting tokens. No super-admin verbs.",
        role: "admin",
    },
];

#[must_use]
pub fn lookup(id: &str) -> Option<&'static GrantDef> {
    CATALOG.iter().find(|g| g.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_role_grant_names_a_ranked_role() {
        for g in CATALOG {
            assert!(crate::roles::role_rank(g.role) > 0, "{}", g.id);
            assert_eq!(g.id, format!("role:{}", g.role));
        }
    }

    #[test]
    fn unknown_and_neighbouring_ids_are_not_found() {
        for id in [
            "role:super-admin",
            "role:admin ",
            "ROLE:admin",
            "service:sonarr:request",
            "vpn:tailscale:device",
            "",
        ] {
            assert!(lookup(id).is_none(), "{id:?}");
        }
    }
}

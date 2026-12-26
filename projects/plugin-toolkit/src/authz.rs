//! Admin gate for tools with `execute_gated = false`. Fail closed: a missing
//! caller is refused, and the check is tier-aware via
//! [`CallerIdentity::satisfies`], never role-string equality.

use crate::contract::{CallerIdentity, ToolCtx};
use anyhow::{Result, bail};

/// Only [`verified_admin`] constructs one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admin(());

pub fn verified_admin(subject: &str, caller: Option<&CallerIdentity>) -> Result<Admin> {
    check_admin(subject, caller).map(|()| Admin(()))
}

pub fn require_admin(subject: &str, ctx: &ToolCtx) -> Result<Admin> {
    verified_admin(subject, ctx.relay_caller().as_ref())
}

pub fn require_caller_admin(subject: &str, caller: Option<&CallerIdentity>) -> Result<()> {
    check_admin(subject, caller)
}

fn check_admin(subject: &str, caller: Option<&CallerIdentity>) -> Result<()> {
    match caller {
        Some(c) if c.satisfies("admin") => Ok(()),
        Some(c) => bail!(
            "{}",
            contract::refusal::deny(
                subject,
                &format!(
                    "requires role 'admin'; caller '{}' has '{}'",
                    c.username, c.role
                ),
            )
        ),
        None => bail!(
            "{}",
            contract::refusal::deny(
                subject,
                "the call carries no caller identity, so admin cannot be verified",
            )
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(role: &str) -> CallerIdentity {
        CallerIdentity {
            user_id: "u".into(),
            username: "op".into(),
            role: role.into(),
            can_mutate: true,
        }
    }

    #[test]
    fn admin_passes() {
        assert!(verified_admin("t", Some(&caller("admin"))).is_ok());
        assert!(require_caller_admin("t", Some(&caller("admin"))).is_ok());
    }

    #[test]
    fn non_admin_refused() {
        for role in ["user", "member", "read-only", "read", ""] {
            let err = verified_admin("t", Some(&caller(role))).unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("permission denied (ref "), "{msg}");
            assert!(!msg.contains("admin") && !msg.contains("op"), "{msg}");
        }
    }

    #[test]
    fn missing_caller_refused() {
        let err = verified_admin("t", None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("permission denied (ref "), "{msg}");
        assert!(
            !msg.contains("caller identity") && !msg.contains("admin"),
            "{msg}"
        );
        assert!(require_caller_admin("t", None).is_err());
    }

    #[test]
    fn gate_uses_satisfies_not_role_equality() {
        assert!(verified_admin("t", Some(&caller("super-admin"))).is_ok());
        assert!(require_caller_admin("t", Some(&caller("super-admin"))).is_ok());
    }

    #[test]
    fn require_admin_reads_the_ctx_caller() {
        let mut ctx = crate::tool_manifest::minimal_ctx(contract::config::OrcaEnv::default());
        assert!(require_admin("t", &ctx).is_err());
        ctx.set_caller(Some(caller("admin")));
        assert!(require_admin("t", &ctx).is_ok());
        ctx.set_caller(Some(caller("user")));
        assert!(require_admin("t", &ctx).is_err());
    }
}

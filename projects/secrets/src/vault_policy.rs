use anyhow::Result;
use contract::OrcaError;

const DEFAULT_VAULT: &str = "orca";
const DEFAULT_VAULT_BACKEND: &str = "onepassword";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("must not be empty")]
    Empty,
    #[error("'{0}' is not allowed")]
    InvalidChar(char),
}

fn check(text: &str, allowed: fn(char) -> bool) -> Result<(), NameError> {
    if text.is_empty() {
        return Err(NameError::Empty);
    }
    text.chars()
        .find(|c| !allowed(*c))
        .map_or(Ok(()), |c| Err(NameError::InvalidChar(c)))
}

macro_rules! validated_name {
    ($name:ident, $description:tt, $allowed:expr) => {
        #[orca_macros::object(eq, ord, verbatim, description = $description)]
        #[orca(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = NameError;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                check(&text, $allowed).map(|()| Self(text))
            }
        }

        impl std::str::FromStr for $name {
            type Err = NameError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::try_from(text.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(name: $name) -> Self {
                name.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

validated_name!(
    ToolDomain,
    "A tool domain, lowercase `[a-z0-9.-]`, e.g. `media`.",
    |c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-')
);

validated_name!(
    VaultName,
    "A vault a secrets source serves, the first segment of its refs.",
    |c| c != '/' && !c.is_whitespace()
);

#[orca_macros::object(
    eq,
    description = "A vault a secrets source serves and the tool domains that may resolve from it; empty `domains` admits no tool caller."
)]
pub struct VaultPolicy {
    pub vault: VaultName,
    pub domains: Vec<ToolDomain>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Tool,
    Operator,
}

enum Domains<'a> {
    Any,
    Only(&'a [ToolDomain]),
}

#[must_use]
pub fn setting_key(backend: &str) -> String {
    format!("secrets.backends.{backend}.vault_policies")
}

pub fn load(backend: &str) -> Result<Vec<VaultPolicy>> {
    settings::get(&setting_key(backend))?
        .map(|raw| {
            serde_json::from_str(&raw).map_err(|e| {
                anyhow::anyhow!("the stored vault policies for '{backend}' are invalid: {e}")
            })
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

pub fn store(backend: &str, policies: &[VaultPolicy]) -> Result<()> {
    crate::allowed_refs::validate_backend_name(backend)?;
    settings::set(&setting_key(backend), &serde_json::to_string(policies)?)
}

fn vault_of(ref_path: &str) -> Option<&str> {
    let path = match ref_path.split_once("://") {
        Some((scheme, rest))
            if !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) =>
        {
            rest
        }
        Some(_) => return None,
        None => ref_path,
    };
    path.split_once('/')
        .filter(|(vault, item)| !vault.is_empty() && !item.is_empty())
        .map(|(vault, _)| vault)
}

fn domains_for<'a>(
    backend: &str,
    policies: &'a [VaultPolicy],
    ref_path: &str,
) -> Result<Option<Domains<'a>>> {
    if policies.is_empty() && backend != DEFAULT_VAULT_BACKEND {
        return Ok(None);
    }
    let vault = vault_of(ref_path);
    let domains = if policies.is_empty() {
        (vault == Some(DEFAULT_VAULT)).then_some(Domains::Any)
    } else {
        policies
            .iter()
            .find(|p| Some(p.vault.as_str()) == vault)
            .map(|p| Domains::Only(&p.domains))
    };
    domains.map(Some).ok_or_else(|| {
        OrcaError::invalid(format!(
            "backend '{backend}' serves no vault '{}'; a super-admin adds it to `vaultPolicies.{backend}` with `orca settings patch`",
            vault.unwrap_or_default()
        ))
        .into()
    })
}

pub fn authorize(
    backend: &str,
    policies: &[VaultPolicy],
    ref_path: &str,
    caller: Option<&ToolDomain>,
) -> Result<Access> {
    let domains = domains_for(backend, policies, ref_path)?;
    let Some(caller) = caller else {
        return Ok(Access::Operator);
    };
    match domains {
        None | Some(Domains::Any) => Ok(Access::Tool),
        Some(Domains::Only(allowed)) if allowed.contains(caller) => Ok(Access::Tool),
        Some(Domains::Only(allowed)) => Err(OrcaError::forbidden(format!(
            "tool domain '{caller}' may not resolve from vault '{}' of backend '{backend}'; allowed domains: [{}]",
            vault_of(ref_path).unwrap_or_default(),
            allowed.iter().map(ToolDomain::as_str).collect::<Vec<_>>().join(", ")
        ))
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn domain(name: &str) -> ToolDomain {
        name.parse().unwrap()
    }

    fn policy(vault: &str, domains: &[&str]) -> VaultPolicy {
        VaultPolicy {
            vault: vault.parse().unwrap(),
            domains: domains.iter().map(|d| domain(d)).collect(),
        }
    }

    #[test]
    fn tool_domains_are_lowercase_alphanumerics_dots_and_dashes() {
        for valid in ["media", "net.dns", "a-1"] {
            assert!(valid.parse::<ToolDomain>().is_ok(), "{valid}");
        }
        assert_eq!("".parse::<ToolDomain>(), Err(NameError::Empty));
        assert_eq!(
            "Media".parse::<ToolDomain>(),
            Err(NameError::InvalidChar('M'))
        );
        assert_eq!(
            "a_b".parse::<ToolDomain>(),
            Err(NameError::InvalidChar('_'))
        );
        assert_eq!(
            "a b".parse::<ToolDomain>(),
            Err(NameError::InvalidChar(' '))
        );
    }

    #[test]
    fn without_policies_onepassword_serves_only_the_orca_vault_to_everyone() {
        let media = domain("media");
        for caller in [None, Some(&media)] {
            assert!(authorize("onepassword", &[], "op://orca/x/y", caller).is_ok());
            for refused in [
                "op://orca-evil/x/y",
                "op://ORCA/x/y",
                "op://orca",
                "op://orca/",
                " op://orca/x/y",
            ] {
                assert!(
                    authorize("onepassword", &[], refused, caller).is_err(),
                    "{refused}"
                );
            }
        }
        assert!(authorize("vault", &[], "kv/orca", Some(&media)).is_ok());
    }

    #[test]
    fn a_vault_admits_only_its_domains_and_operators() {
        let policies = [
            policy("orca", &["media", "network"]),
            policy("orca-media", &["media"]),
        ];
        let authorize = |ref_path, caller: Option<&str>| {
            authorize(
                "onepassword",
                &policies,
                ref_path,
                caller.map(domain).as_ref(),
            )
        };
        assert_eq!(
            authorize("op://orca-media/x/y", Some("media")).unwrap(),
            Access::Tool
        );
        let refused = authorize("op://orca-media/x/y", Some("network"))
            .unwrap_err()
            .to_string();
        for named in ["onepassword", "orca-media", "network", "[media]"] {
            assert!(refused.contains(named), "{refused}");
        }
        assert_eq!(
            authorize("op://orca-media/x/y", None).unwrap(),
            Access::Operator
        );
        let unknown = authorize("op://orca-nope/x/y", None)
            .unwrap_err()
            .to_string();
        assert!(
            unknown.contains("onepassword") && unknown.contains("orca-nope"),
            "{unknown}"
        );
    }

    #[test]
    fn empty_domains_refuse_every_tool_caller() {
        let policies = [policy("orca", &[])];
        assert!(
            authorize(
                "onepassword",
                &policies,
                "op://orca/x/y",
                Some(&domain("media"))
            )
            .is_err()
        );
        assert_eq!(
            authorize("onepassword", &policies, "op://orca/x/y", None).unwrap(),
            Access::Operator
        );
    }

    #[test]
    fn stored_policies_load_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        let policies = vec![policy("orca-media", &["media"])];
        db::with_thread_db_path(&path, || {
            store("onepassword", &policies).unwrap();
            assert_eq!(load("onepassword").unwrap(), policies);
            assert!(load("vault").unwrap().is_empty());
        });
    }
}

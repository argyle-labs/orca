use anyhow::{Result, anyhow};

use crate::abi::SecretOp;
use crate::runtime::secret_op;

pub const BACKEND_INLINE: &str = "inline";

pub use utils::secret::{Secret, SecretRef};

pub trait ResolveSecret {
    fn resolve(&self) -> Result<Secret<String>>;
}

impl ResolveSecret for SecretRef {
    fn resolve(&self) -> Result<Secret<String>> {
        get_required(self.as_str())
    }
}

pub fn scoped_name(provider: &str, instance: &str, field: &str) -> Result<SecretRef> {
    SecretRef::parse(format!("{provider}.{instance}.{field}")).map_err(|e| anyhow!(e))
}

pub fn set(name: &str, value: &str, description: Option<&str>) -> Result<SecretRef> {
    let secret_ref = SecretRef::parse(name).map_err(|e| anyhow!(e))?;
    secret_op(&SecretOp::Set {
        name: name.to_owned(),
        value: value.to_owned(),
        description: description.map(str::to_owned),
    })?;
    Ok(secret_ref)
}

pub fn get(name: &str) -> Result<Option<Secret<String>>> {
    Ok(secret_op(&SecretOp::Get {
        name: name.to_owned(),
    })?
    .value
    .map(Secret::new))
}

pub fn get_required(name: &str) -> Result<Secret<String>> {
    get(name)?.ok_or_else(|| anyhow!("no secret named '{name}'"))
}

pub fn resolve_scoped(provider: &str, instance: &str, field: &str) -> Result<Secret<String>> {
    let name = scoped_name(provider, instance, field)?;
    get(name.as_str())?.ok_or_else(|| {
        MissingSecret {
            name: name.as_str().to_owned(),
        }
        .into()
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingSecret {
    pub name: String,
}

impl std::fmt::Display for MissingSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no secret named '{}' in the secrets store", self.name)
    }
}

impl std::error::Error for MissingSecret {}

pub fn exists(name: &str) -> Result<bool> {
    Ok(secret_op(&SecretOp::Exists {
        name: name.to_owned(),
    })?
    .found)
}

pub fn delete(name: &str) -> Result<bool> {
    Ok(secret_op(&SecretOp::Delete {
        name: name.to_owned(),
    })?
    .found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_name_joins_provider_instance_field() {
        assert_eq!(
            scoped_name("proxmox", "host-d", "token_secret")
                .unwrap()
                .as_str(),
            "proxmox.host-d.token_secret"
        );
        assert!(scoped_name("proxmox", "", "token").is_err());
        assert!(scoped_name("proxmox", "a b", "token").is_err());
    }

    #[test]
    fn missing_secret_names_the_scoped_secret() {
        let e: anyhow::Error = MissingSecret {
            name: scoped_name("gitea", "main", "token")
                .unwrap()
                .as_str()
                .to_owned(),
        }
        .into();
        assert_eq!(
            e.downcast_ref::<MissingSecret>().map(|m| m.name.as_str()),
            Some("gitea.main.token")
        );
    }
}

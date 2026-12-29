use anyhow::{Result, anyhow};

use crate::abi::{CredentialRef, SecretOp};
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
    let segment = instance_segment(instance)
        .ok_or_else(|| anyhow!("invalid instance key '{instance}' for a scoped secret"))?;
    SecretRef::parse(format!("{provider}.{segment}.{field}")).map_err(|e| anyhow!(e))
}

fn instance_segment(instance: &str) -> Option<String> {
    if instance.contains('.') {
        return None;
    }
    match instance.split_once('/') {
        None => Some(instance.to_owned()),
        Some((provider, name)) if !provider.is_empty() && !name.contains('/') => {
            Some(format!("{provider}.{name}"))
        }
        Some(_) => None,
    }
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

pub fn bind(name: &str, reference: &CredentialRef, description: Option<&str>) -> Result<SecretRef> {
    let secret_ref = SecretRef::parse(name).map_err(|e| anyhow!(e))?;
    secret_op(&SecretOp::Bind {
        name: name.to_owned(),
        reference: reference.clone(),
        description: description.map(str::to_owned),
    })?;
    Ok(secret_ref)
}

pub enum CredentialSlot {
    Ref(CredentialRef),
    Plaintext(Secret<String>),
}

impl CredentialSlot {
    #[must_use]
    pub fn from_input(raw: &str) -> Self {
        CredentialRef::parse(raw)
            .map_or_else(|_| Self::Plaintext(Secret::new(raw.to_owned())), Self::Ref)
    }
}

impl std::fmt::Debug for CredentialSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ref(reference) => f.debug_tuple("Ref").field(&reference.as_str()).finish(),
            Self::Plaintext(_) => f.write_str("Plaintext(<redacted>)"),
        }
    }
}

pub fn store(name: &str, slot: &CredentialSlot, description: Option<&str>) -> Result<SecretRef> {
    match slot {
        CredentialSlot::Ref(reference) => bind(name, reference, description),
        CredentialSlot::Plaintext(value) => set(name, value.expose_secret(), description),
    }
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
    fn a_provider_instance_key_encodes_its_slash_as_a_segment() {
        assert_eq!(
            scoped_name("service.instance", "ollama/main", "credential")
                .unwrap()
                .as_str(),
            "service.instance.ollama.main.credential"
        );
        for bad in ["a/b/c", "/main", "ollama/", "a.b", "a.b/c"] {
            assert!(
                scoped_name("service.instance", bad, "credential").is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_scheme_reference_is_a_ref_slot_and_anything_else_is_plaintext() {
        assert!(matches!(
            CredentialSlot::from_input("op://orca/x/y"),
            CredentialSlot::Ref(r) if r.as_str() == "op://orca/x/y"
        ));
        let slot = CredentialSlot::from_input("hunter2");
        assert!(matches!(&slot, CredentialSlot::Plaintext(v) if v.expose_secret() == "hunter2"));
        assert_eq!(format!("{slot:?}"), "Plaintext(<redacted>)");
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

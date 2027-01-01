use std::future::Future;

use anyhow::Result;
use contract::OrcaError;
use db::store::{Store, StoreFilter};

use crate::vault_policy::VaultName;

#[orca::object(
    store = replicated,
    table = "secret_holder_attestations",
    description = "The hardening verdict that decides whether a system may hold secret tokens."
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderAttestation {
    #[orca(key)]
    pub system_id: String,
    pub isolated: bool,
    pub detail: String,
    pub audited_at: String,
}

#[orca::object(
    store = replicated,
    table = "secret_holders",
    description = "A system declared to hold the read-only token of one vault."
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretHolder {
    #[orca(key)]
    pub id: String,
    #[orca(index)]
    pub vault: String,
    pub backend: String,
    pub system_id: String,
    pub declared_at: String,
}

#[must_use]
pub fn holder_id(vault: &VaultName, system_id: &str) -> String {
    format!("{vault}@{system_id}")
}

pub fn attest(system_id: &str, isolated: bool, detail: &str) -> Result<()> {
    Ok(Store::<HolderAttestation>::put(&HolderAttestation {
        system_id: system_id.to_owned(),
        isolated,
        detail: detail.to_owned(),
        audited_at: utils::time::now_rfc3339(),
    })?)
}

pub fn ensure_eligible(system_id: &str) -> Result<()> {
    match Store::<HolderAttestation>::get(system_id)? {
        Some(attested) if attested.isolated => Ok(()),
        Some(attested) => Err(OrcaError::forbidden(format!(
            "system '{system_id}' may not hold secret tokens: {}; harden it (rootless Podman, unprivileged LXC, no runtime socket or privileged workload) and re-run the hardening audit",
            attested.detail
        ))
        .into()),
        None => Err(OrcaError::forbidden(format!(
            "system '{system_id}' may not hold secret tokens: no hardening audit has attested that no third-party workload can reach its host root"
        ))
        .into()),
    }
}

pub fn declare(vault: &VaultName, backend: &str, system_id: &str) -> Result<SecretHolder> {
    ensure_eligible(system_id)?;
    let holder = SecretHolder {
        id: holder_id(vault, system_id),
        vault: vault.to_string(),
        backend: backend.to_owned(),
        system_id: system_id.to_owned(),
        declared_at: utils::time::now_rfc3339(),
    };
    Store::<SecretHolder>::put(&holder)?;
    Ok(holder)
}

pub fn retract(vault: &VaultName, system_id: &str) -> Result<bool> {
    Ok(Store::<SecretHolder>::delete(&holder_id(vault, system_id))?)
}

pub fn of_vault(vault: &VaultName) -> Result<Vec<SecretHolder>> {
    let mut holders =
        Store::<SecretHolder>::find(&StoreFilter::all().eq(SecretHolderColumn::Vault, vault.as_str()))?;
    holders.sort_by(|a, b| a.system_id.cmp(&b.system_id));
    Ok(holders)
}

pub fn ensure_holder(vault: &VaultName, system_id: &str) -> Result<()> {
    ensure_eligible(system_id)?;
    if Store::<SecretHolder>::get(&holder_id(vault, system_id))?.is_none() {
        return Err(OrcaError::forbidden(format!(
            "system '{system_id}' is not a declared holder of vault '{vault}'; declare it first"
        ))
        .into());
    }
    Ok(())
}

pub trait HolderHealth {
    fn healthy(&self, system_id: &str) -> bool;
}

impl<F: Fn(&str) -> bool> HolderHealth for F {
    fn healthy(&self, system_id: &str) -> bool {
        self(system_id)
    }
}

#[must_use]
pub fn failover_order(
    holders: Vec<SecretHolder>,
    local_system: &str,
    health: &impl HolderHealth,
) -> Vec<SecretHolder> {
    let (mut healthy, unhealthy): (Vec<_>, Vec<_>) = holders
        .into_iter()
        .filter(|h| h.system_id != local_system)
        .partition(|h| health.healthy(&h.system_id));
    healthy.extend(unhealthy);
    healthy
}

pub async fn forward<T, F, Fut>(
    vault: &VaultName,
    local_system: &str,
    health: &impl HolderHealth,
    call: F,
) -> Result<T>
where
    F: FnMut(SecretHolder) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    forward_among(vault, of_vault(vault)?, local_system, health, call).await
}

async fn forward_among<T, F, Fut>(
    vault: &VaultName,
    holders: Vec<SecretHolder>,
    local_system: &str,
    health: &impl HolderHealth,
    mut call: F,
) -> Result<T>
where
    F: FnMut(SecretHolder) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let candidates = failover_order(holders, local_system, health);
    if candidates.is_empty() {
        return Err(OrcaError::unavailable(format!(
            "no other system holds vault '{vault}'; declare a hardened holder for it"
        ))
        .into());
    }
    let mut failures = Vec::with_capacity(candidates.len());
    for holder in candidates {
        let system = holder.system_id.clone();
        match call(holder).await {
            Ok(value) => return Ok(value),
            Err(e) => {
                tracing::warn!(vault = %vault, holder = %system, "secret holder failed; trying the next: {e:#}");
                failures.push(format!("{system}: {e:#}"));
            }
        }
    }
    Err(OrcaError::unavailable(format!(
        "every holder of vault '{vault}' failed: {}",
        failures.join("; ")
    ))
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(name: &str) -> VaultName {
        name.parse().unwrap()
    }

    fn in_db(test: impl FnOnce()) {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        db::with_thread_db_path(&path, test);
    }

    #[test]
    fn only_an_attested_isolated_system_may_be_declared_a_holder() {
        in_db(|| {
            let media = vault("orca-media");
            assert!(declare(&media, "onepassword", "baldur").is_err());
            attest("baldur", false, "docker.sock mounted into a third-party container").unwrap();
            let refused = declare(&media, "onepassword", "baldur").unwrap_err().to_string();
            assert!(refused.contains("docker.sock"), "{refused}");
            attest("loki", true, "unprivileged LXC, rootless Podman").unwrap();
            declare(&media, "onepassword", "loki").unwrap();
            assert_eq!(of_vault(&media).unwrap().len(), 1);
            assert!(ensure_holder(&media, "loki").is_ok());
            assert!(ensure_holder(&vault("orca"), "loki").is_err());
        });
    }

    #[test]
    fn a_holder_that_loses_its_attestation_stops_holding() {
        in_db(|| {
            let media = vault("orca-media");
            attest("frigg", true, "ok").unwrap();
            declare(&media, "onepassword", "frigg").unwrap();
            attest("frigg", false, "privileged container added").unwrap();
            assert!(ensure_holder(&media, "frigg").is_err());
        });
    }

    #[tokio::test]
    async fn forwarding_fails_over_healthy_holders_first_and_skips_self() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        db::consistent::testing::solo();
        let media = vault("orca-media");
        db::with_thread_db_path(&path, || {
            for system in ["frigg", "loki", "thor"] {
                attest(system, true, "ok").unwrap();
                declare(&media, "onepassword", system).unwrap();
            }
        });
        let order = db::with_thread_db_path(&path, || {
            failover_order(of_vault(&media).unwrap(), "thor", &|s: &str| s != "frigg")
        });
        let ids: Vec<_> = order.iter().map(|h| h.system_id.as_str()).collect();
        assert_eq!(ids, ["loki", "frigg"]);

        let holders = db::with_thread_db_path(&path, || of_vault(&media).unwrap());
        let tried = std::sync::Mutex::new(Vec::new());
        let served = forward_among(&media, holders.clone(), "thor", &|_: &str| true, |h| {
            tried.lock().unwrap().push(h.system_id.clone());
            async move {
                if h.system_id == "frigg" {
                    anyhow::bail!("connection refused")
                }
                Ok(format!("value from {}", h.system_id))
            }
        })
        .await
        .unwrap();
        assert_eq!(served, "value from loki");
        assert_eq!(*tried.lock().unwrap(), ["frigg", "loki"]);

        let all_down = forward_among(&media, holders, "thor", &|_: &str| true, |h| async move {
            anyhow::bail!("{} down", h.system_id)
        })
        .await
        .map(|()| ())
        .unwrap_err()
        .to_string();
        assert!(all_down.contains("frigg down") && all_down.contains("loki down"), "{all_down}");
    }}

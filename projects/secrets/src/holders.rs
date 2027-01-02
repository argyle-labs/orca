use std::future::Future;

use anyhow::Result;
use contract::OrcaError;
use db::store::{Store, StoreFilter};

use crate::vault_policy::{ToolDomain, VaultName, vault_name_of};

pub const RESOLVE_TOOL: &str = "mesh/secret-resolve";

#[orca_macros::object(
    args,
    no_default,
    description = "A vault read forwarded over the mesh to a declared holder of the vault."
)]
pub struct HolderResolveRequest {
    #[arg(long)]
    #[orca(description = "The holder addressed, `<vault>@<system>`.")]
    pub id: String,
    #[arg(long)]
    pub backend: String,
    #[arg(long)]
    pub ref_path: String,
    #[arg(long)]
    #[orca(
        optional,
        description = "The tool domain the read is made for; absent for an operator read."
    )]
    pub tool_domain: Option<String>,
}

#[orca_macros::object(no_debug, description = "The value a holder resolved.")]
pub struct HolderResolved {
    #[schemars(extend("x-orca-secret" = true))]
    pub value: String,
}

impl std::fmt::Debug for HolderResolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HolderResolved")
            .field("value", &"<redacted>")
            .finish()
    }
}

#[orca::object(store = replicated, table = "secret_holder_attestations")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderAttestation {
    #[orca(key)]
    pub system_id: String,
    pub isolated: bool,
    pub detail: String,
    pub audited_at: String,
}

#[orca::object(store = replicated, table = "secret_holders")]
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

pub fn all() -> Result<Vec<SecretHolder>> {
    let mut holders = Store::<SecretHolder>::find(&StoreFilter::all())?;
    holders.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(holders)
}

pub fn get(id: &str) -> Result<Option<SecretHolder>> {
    Ok(Store::<SecretHolder>::get(id)?)
}

pub fn local_system_id() -> Result<String> {
    let id = db::pool::Db::process().read(|c| Ok(db::config_store::local_system_id(c)))?;
    if id.is_empty() {
        return Err(OrcaError::unavailable(
            "this system has no id yet; it cannot route vault reads",
        )
        .into());
    }
    Ok(id)
}

#[must_use]
pub fn holds(vault: &VaultName, system_id: &str) -> bool {
    ensure_holder(vault, system_id).is_ok()
}

#[must_use]
pub fn mesh_health(system_id: &str) -> bool {
    db::reachability::reachability(system_id).is_none_or(|seen| !seen.suppressed())
}

pub fn of_vault(vault: &VaultName) -> Result<Vec<SecretHolder>> {
    let mut holders = Store::<SecretHolder>::find(
        &StoreFilter::all().eq(SecretHolderColumn::Vault, vault.as_str()),
    )?;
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

pub trait HolderHealth: Sync {
    fn healthy(&self, system_id: &str) -> bool;
}

impl<F: Fn(&str) -> bool + Sync> HolderHealth for F {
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
    T: Send,
    F: FnMut(SecretHolder) -> Fut + Send,
    Fut: Future<Output = Result<T>> + Send,
{
    forward_among(vault, of_vault(vault)?, local_system, health, call).await
}

pub async fn resolve(backend: &str, ref_path: &str, caller: Option<&ToolDomain>) -> Result<String> {
    let Some(vault) = vault_name_of(ref_path) else {
        return contract::secrets_backend::resolve(backend, ref_path).await;
    };
    let declared = of_vault(&vault)?;
    if declared.is_empty() {
        return contract::secrets_backend::resolve(backend, ref_path).await;
    }
    let local = local_system_id()?;
    if holds(&vault, &local) {
        return contract::secrets_backend::resolve(backend, ref_path).await;
    }
    let transport = contract::secrets_backend::holder_transport().ok_or_else(|| {
        OrcaError::unavailable(format!(
            "system '{local}' does not hold vault '{vault}' and has no mesh transport to reach a holder"
        ))
    })?;
    let tool_domain = caller.map(ToString::to_string);
    forward_among(&vault, declared, &local, &mesh_health, |holder| {
        let transport = std::sync::Arc::clone(&transport);
        let request = HolderResolveRequest {
            id: holder.id.clone(),
            backend: backend.to_owned(),
            ref_path: ref_path.to_owned(),
            tool_domain: tool_domain.clone(),
        };
        async move {
            let reply = transport
                .exec(
                    &holder.system_id,
                    RESOLVE_TOOL,
                    serde_json::to_value(&request)?,
                    contract::RemoteCallOrigin::default(),
                )
                .await?;
            Ok(serde_json::from_value::<HolderResolved>(reply)?.value)
        }
    })
    .await
}

async fn forward_among<T, F, Fut>(
    vault: &VaultName,
    holders: Vec<SecretHolder>,
    local_system: &str,
    health: &impl HolderHealth,
    mut call: F,
) -> Result<T>
where
    T: Send,
    F: FnMut(SecretHolder) -> Fut + Send,
    Fut: Future<Output = Result<T>> + Send,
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
            attest(
                "baldur",
                false,
                "docker.sock mounted into a third-party container",
            )
            .unwrap();
            let refused = declare(&media, "onepassword", "baldur")
                .unwrap_err()
                .to_string();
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
                (h.system_id != "frigg")
                    .then(|| format!("value from {}", h.system_id))
                    .ok_or_else(|| anyhow::anyhow!("connection refused"))
            }
        })
        .await
        .unwrap();
        assert_eq!(served, "value from loki");
        assert_eq!(*tried.lock().unwrap(), ["frigg", "loki"]);

        let all_down =
            forward_among::<(), _, _>(&media, holders, "thor", &|_: &str| true, |h| async move {
                anyhow::bail!("{} down", h.system_id)
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(
            all_down.contains("frigg down") && all_down.contains("loki down"),
            "{all_down}"
        );
    }

    struct Answering;

    #[async_trait::async_trait]
    impl contract::RemoteExec for Answering {
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            args: utils::json::JsonRpcValue,
            _origin: contract::RemoteCallOrigin,
        ) -> Result<utils::json::JsonRpcValue> {
            assert_eq!(tool, RESOLVE_TOOL);
            let request: HolderResolveRequest = serde_json::from_value(args)?;
            assert_eq!(request.id, format!("orca-fwd@{peer}"));
            assert_eq!(request.tool_domain.as_deref(), Some("sonarr"));
            Ok(serde_json::to_value(HolderResolved {
                value: format!("from {peer}"),
            })?)
        }
    }

    #[tokio::test]
    async fn a_non_holder_forwards_vault_reads_over_the_mesh_transport() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        let fwd = vault("orca-fwd");
        db::with_thread_db_path(&path, || {
            db::pool::Db::process()
                .write(|c| {
                    c.execute(
                        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, 'thor')",
                        [db::config_store::LOCAL_SYSTEM_ID_SETTING],
                    )?;
                    Ok(())
                })
                .unwrap();
            attest("loki", true, "ok").unwrap();
            declare(&fwd, "onepassword", "loki").unwrap();
        });
        contract::secrets_backend::install_holder_transport(std::sync::Arc::new(Answering));
        let domain: ToolDomain = "sonarr".parse().unwrap();
        let value = db::with_db_path(path.clone(), async {
            resolve("onepassword", "op://orca-fwd/sonarr/api_key", Some(&domain)).await
        })
        .await
        .unwrap();
        assert_eq!(value, "from loki");
    }
}

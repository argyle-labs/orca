use std::sync::Arc;

use anyhow::{Result, bail};
use contract::account::{
    AccountOutcome, AccountProvider, AccountRef, ConsumerApplyRequest, ConsumerAuthorizer,
    ConsumerDecl, ConsumerVerifyRequest, SetSecretRequest, VerifyOutcome, VerifyRequest,
};
use rand::Rng;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::secret::Secret;

use super::store::{self, Account};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Holder {
    Owner,
    Consumer,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RotateStatus {
    Planned,
    Rotated,
    Failed,
    RolledBack,
    RollbackIncomplete,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RotateStep {
    Store,
    ApplyOwner,
    ApplyConsumer,
    Verify,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RotateTarget {
    pub unit_id: Id,
    pub provider: String,
    pub holder: Holder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setting: Option<String>,
    pub applied: bool,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled_back: Option<bool>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RotateFailure {
    pub step: RotateStep,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<Id>,
    pub error: String,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountRotateReport {
    pub account_id: Id,
    pub name: String,
    pub secret_ref: String,
    pub status: RotateStatus,
    pub targets: Vec<RotateTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<RotateFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_restored: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rollback_errors: Vec<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VerifyTarget {
    pub unit_id: Id,
    pub provider: String,
    pub holder: Holder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setting: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountVerifyReport {
    pub account_id: Id,
    pub name: String,
    pub secret_ref: String,
    pub in_sync: bool,
    pub targets: Vec<VerifyTarget>,
}

pub fn provider_named(name: &str) -> Result<Arc<dyn AccountProvider>> {
    contract::account::providers()
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(|| anyhow::anyhow!("no account provider '{name}' is registered on this host"))
}

struct Target {
    provider: Arc<dyn AccountProvider>,
    holding: Option<ConsumerDecl>,
    unit_id: Id,
}

impl Target {
    fn holder(&self) -> Holder {
        match self.holding {
            Some(_) => Holder::Consumer,
            None => Holder::Owner,
        }
    }

    fn setting(&self) -> Option<String> {
        self.holding.as_ref().map(|h| h.setting.to_string())
    }

    async fn apply(
        &self,
        owner: &AccountRef,
        value: &str,
        rollback: bool,
    ) -> Result<AccountOutcome> {
        let secret = Some(Secret::new(value.to_string()));
        let out = match &self.holding {
            None => {
                self.provider
                    .set_secret(SetSecretRequest {
                        account: owner.clone(),
                        secret,
                        dry_run: false,
                        rollback,
                    })
                    .await?
            }
            Some(holding) => {
                self.provider
                    .apply_consumer(ConsumerApplyRequest {
                        holding: holding.clone(),
                        secret,
                        dry_run: false,
                        rollback,
                    })
                    .await?
            }
        };
        if !out.executed {
            bail!(
                "provider '{}' reported the change as not applied",
                self.provider.name()
            );
        }
        Ok(out)
    }

    async fn verify(&self, owner: &AccountRef, value: &str) -> Result<VerifyOutcome> {
        let secret = Secret::new(value.to_string());
        match &self.holding {
            None => {
                self.provider
                    .verify(VerifyRequest {
                        account: owner.clone(),
                        secret,
                    })
                    .await
            }
            Some(holding) => {
                self.provider
                    .verify_consumer(ConsumerVerifyRequest {
                        holding: holding.clone(),
                        secret,
                    })
                    .await
            }
        }
    }
}

async fn targets_of(account: &Account, owner: &AccountRef) -> Result<Vec<Target>> {
    let mut targets = vec![Target {
        provider: provider_named(&account.provider)?,
        holding: None,
        unit_id: account.unit_id.clone(),
    }];
    let managed = db::pool::Db::process().read(store::units_managed_by)?;
    let authorizer: ConsumerAuthorizer = Arc::new(move |provider: &str, unit: &Id| {
        managed.iter().any(|(p, u)| p == provider && u == unit)
    });
    let found =
        contract::account::consumers_in(&contract::account::providers(), Some(&authorizer), owner)
            .await?;
    if let Some((provider, holding)) = found.rejected.first() {
        bail!(
            "provider '{provider}' holds this account on unit {} but has no account on that unit",
            holding.consumer_unit_id
        );
    }
    for (name, holding) in found.held {
        targets.push(Target {
            provider: provider_named(&name)?,
            unit_id: holding.consumer_unit_id.clone(),
            holding: Some(holding),
        });
    }
    Ok(targets)
}

async fn ensure_rotatable(account: &Account, targets: &[Target]) -> Result<()> {
    let owner = &targets[0];
    let caps = owner.provider.decl().await?.capabilities_for(account.kind);
    if !(caps.set_secret && caps.rollback_secret && caps.verify) {
        bail!(
            "provider '{}' cannot set, roll back and verify a {:?} account",
            owner.provider.name(),
            account.kind
        );
    }
    if let Some(t) = targets[1..]
        .iter()
        .find(|t| t.holding.as_ref().is_some_and(|h| !h.supports_rotation()))
    {
        bail!(
            "consumer on unit {} ({}) cannot apply, verify and roll back a new value",
            t.unit_id,
            t.provider.name()
        );
    }
    Ok(())
}

const GENERATED_LEN: usize = 32;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn generate() -> String {
    let mut raw = [0u8; GENERATED_LEN];
    rand::rng().fill_bytes(&mut raw);
    raw.iter()
        .map(|b| ALPHABET[usize::from(b % 64)] as char)
        .collect()
}

struct Scrub<'a>(&'a [&'a str]);

impl Scrub<'_> {
    fn error(&self, e: &anyhow::Error) -> String {
        utils::scrub::redact_values(&format!("{e:#}"), self.0)
    }
}

pub async fn rotate(account: &Account, dry_run: bool) -> Result<AccountRotateReport> {
    let owner = account.owner_ref()?;
    let targets = targets_of(account, &owner).await?;
    ensure_rotatable(account, &targets).await?;
    let mut report = AccountRotateReport {
        account_id: account.id.clone(),
        name: account.name.clone(),
        secret_ref: account.secret_ref.clone(),
        status: RotateStatus::Planned,
        targets: targets
            .iter()
            .map(|t| RotateTarget {
                unit_id: t.unit_id.clone(),
                provider: t.provider.name().to_string(),
                holder: t.holder(),
                setting: t.setting(),
                applied: false,
                verified: false,
                rolled_back: None,
            })
            .collect(),
        failure: None,
        vault_restored: None,
        rollback_errors: Vec::new(),
    };
    if dry_run {
        return Ok(report);
    }

    let (_, previous) = crate::secrets::get_secret(&account.secret_ref).await?;
    let previous = previous.expose_secret().clone();
    let generated = generate();
    let known = [previous.as_str(), generated.as_str()];
    let scrub = Scrub(&known);

    if let Err(e) = crate::secrets::put_secret(&account.secret_ref, &generated).await {
        report.status = RotateStatus::Failed;
        report.failure = Some(RotateFailure {
            step: RotateStep::Store,
            unit_id: None,
            error: scrub.error(&e),
        });
        return Ok(report);
    }

    for (i, target) in targets.iter().enumerate() {
        if let Err(e) = target.apply(&owner, &generated, false).await {
            let step = match target.holder() {
                Holder::Owner => RotateStep::ApplyOwner,
                Holder::Consumer => RotateStep::ApplyConsumer,
            };
            report.failure = Some(RotateFailure {
                step,
                unit_id: Some(target.unit_id.clone()),
                error: scrub.error(&e),
            });
            roll_back(
                &mut report,
                &targets[..=i],
                account,
                &owner,
                &previous,
                &scrub,
            )
            .await;
            return Ok(report);
        }
        report.targets[i].applied = true;
    }

    for (i, target) in targets.iter().enumerate() {
        let failed = match target.verify(&owner, &generated).await {
            Ok(out) if out.matches => None,
            Ok(_) => Some("the live value does not match the stored value".to_string()),
            Err(e) => Some(scrub.error(&e)),
        };
        if let Some(error) = failed {
            report.failure = Some(RotateFailure {
                step: RotateStep::Verify,
                unit_id: Some(target.unit_id.clone()),
                error,
            });
            roll_back(&mut report, &targets, account, &owner, &previous, &scrub).await;
            return Ok(report);
        }
        report.targets[i].verified = true;
    }

    report.status = RotateStatus::Rotated;
    Ok(report)
}

async fn roll_back(
    report: &mut AccountRotateReport,
    touched: &[Target],
    account: &Account,
    owner: &AccountRef,
    previous: &str,
    scrub: &Scrub<'_>,
) {
    for (i, target) in touched.iter().enumerate().rev() {
        let restored = match target.apply(owner, previous, true).await {
            Ok(out) => out.restored == Some(true),
            Err(e) => {
                report.rollback_errors.push(format!(
                    "unit {} ({}): {}",
                    target.unit_id,
                    target.provider.name(),
                    scrub.error(&e)
                ));
                false
            }
        };
        report.targets[i].rolled_back = Some(restored);
    }
    let vault_restored = match crate::secrets::restore_secret(&account.secret_ref).await {
        Ok(_) => true,
        Err(e) => {
            report.rollback_errors.push(format!(
                "secret '{}': {}",
                account.secret_ref,
                scrub.error(&e)
            ));
            false
        }
    };
    report.vault_restored = Some(vault_restored);
    let complete = vault_restored
        && report
            .targets
            .iter()
            .all(|t| t.rolled_back.is_none_or(|r| r));
    report.status = if complete {
        RotateStatus::RolledBack
    } else {
        RotateStatus::RollbackIncomplete
    };
}

pub async fn verify(account: &Account) -> Result<AccountVerifyReport> {
    let owner = account.owner_ref()?;
    let targets = targets_of(account, &owner).await?;
    let (_, current) = crate::secrets::get_secret(&account.secret_ref).await?;
    let current = current.expose_secret().clone();
    let known = [current.as_str()];
    let scrub = Scrub(&known);
    let mut checked = Vec::with_capacity(targets.len());
    for target in &targets {
        let (matches, error) = match target.verify(&owner, &current).await {
            Ok(out) => (Some(out.matches), None),
            Err(e) => (None, Some(scrub.error(&e))),
        };
        checked.push(VerifyTarget {
            unit_id: target.unit_id.clone(),
            provider: target.provider.name().to_string(),
            holder: target.holder(),
            setting: target.setting(),
            matches,
            error,
        });
    }
    Ok(AccountVerifyReport {
        account_id: account.id.clone(),
        name: account.name.clone(),
        secret_ref: account.secret_ref.clone(),
        in_sync: checked.iter().all(|t| t.matches == Some(true)),
        targets: checked,
    })
}

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use contract::account::{
    AccountOutcome, AccountProvider, AccountRef, ConsumerApplyRequest, ConsumerAuthorizer,
    ConsumerDecl, ConsumerVerifyRequest, SecretPolicy, SetSecretRequest, VerifyOutcome,
    VerifyRequest,
};
use rand::Rng;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::secret::Secret;

use super::lock;
use super::store::{self, Account, AccountState, JournalStatus, JournalStep};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HolderRole {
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
    Recovered,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RotateStep {
    Store,
    ApplyOwner,
    ApplyConsumer,
    Verify,
    Recover,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RotateTarget {
    pub unit_id: Id,
    pub provider: String,
    pub role: HolderRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setting: Option<String>,
    pub applied: bool,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled_back: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_verified: Option<bool>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RotateFailure {
    pub step: RotateStep,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<Id>,
    pub error: String,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccountRotateReport {
    pub account_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_id: Option<Id>,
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
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VerifyTarget {
    pub unit_id: Id,
    pub provider: String,
    pub role: HolderRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setting: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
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
        .ok_or_else(|| anyhow!("no account provider '{name}' is registered on this host"))
}

pub struct Scrub(Vec<String>);

impl std::fmt::Debug for Scrub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Scrub").field(&self.0.len()).finish()
    }
}

impl Scrub {
    pub fn of<'a>(secrets: impl IntoIterator<Item = &'a Secret<String>>) -> Self {
        let mut values = Vec::new();
        for s in secrets {
            let v = s.expose_secret();
            let hex = utils::hash::hex_encode(v.as_bytes());
            values.push(hex.to_uppercase());
            values.push(hex);
            values.push(v.clone());
        }
        Self(values)
    }

    pub fn text(&self, text: &str) -> String {
        let values: Vec<&str> = self.0.iter().map(String::as_str).collect();
        utils::scrub::redact_values(text, &values)
    }

    #[must_use]
    pub fn error(&self, e: &anyhow::Error) -> String {
        self.text(&format!("{e:#}"))
    }
}

struct RotationTarget {
    provider: Arc<dyn AccountProvider>,
    holding: Option<ConsumerDecl>,
    unit_id: Id,
}

impl RotationTarget {
    const fn role(&self) -> HolderRole {
        match self.holding {
            Some(_) => HolderRole::Consumer,
            None => HolderRole::Owner,
        }
    }

    fn setting(&self) -> Option<String> {
        self.holding.as_ref().map(|h| h.setting.to_string())
    }

    fn label(&self) -> String {
        format!("unit {} ({})", self.unit_id, self.provider.name())
    }

    async fn apply(
        &self,
        owner: &AccountRef,
        value: &Secret<String>,
        rollback: bool,
    ) -> Result<AccountOutcome> {
        let secret = Some(value.clone());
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

    async fn verify(&self, owner: &AccountRef, value: &Secret<String>) -> Result<VerifyOutcome> {
        match &self.holding {
            None => {
                self.provider
                    .verify(VerifyRequest {
                        account: owner.clone(),
                        secret: value.clone(),
                    })
                    .await
            }
            Some(holding) => {
                self.provider
                    .verify_consumer(ConsumerVerifyRequest {
                        holding: holding.clone(),
                        secret: value.clone(),
                    })
                    .await
            }
        }
    }
}

async fn targets_of(account: &Account, owner: &AccountRef) -> Result<Vec<RotationTarget>> {
    let mut targets = vec![RotationTarget {
        provider: provider_named(&account.provider)?,
        holding: None,
        unit_id: account.unit_id.clone(),
    }];
    let bindings = db::pool::Db::process().read(|c| store::holders_of(c, &account.id))?;
    let bound = bindings.clone();
    let authorizer: ConsumerAuthorizer = Arc::new(move |provider: &str, unit: &Id| {
        bound
            .iter()
            .any(|b| b.provider == provider && &b.consumer_unit_id == unit)
    });
    let found =
        contract::account::consumers_in(&contract::account::providers(), Some(&authorizer), owner)
            .await?;
    if let Some((provider, holding)) = found.rejected.first() {
        bail!(
            "provider '{provider}' declares it holds this account on unit {} ({}), but no holder binding records it; add one with `account holder create`",
            holding.consumer_unit_id,
            holding.setting
        );
    }
    for (name, holding) in found.held {
        if !bindings.iter().any(|b| {
            b.provider == name
                && b.consumer_unit_id == holding.consumer_unit_id
                && b.setting == holding.setting.as_str()
        }) {
            bail!(
                "provider '{name}' declares setting '{}' on unit {}, which no holder binding records",
                holding.setting,
                holding.consumer_unit_id
            );
        }
        targets.push(RotationTarget {
            provider: provider_named(&name)?,
            unit_id: holding.consumer_unit_id.clone(),
            holding: Some(holding),
        });
    }
    if let Some(missing) = bindings.iter().find(|b| {
        !targets.iter().any(|t| {
            t.provider.name() == b.provider
                && t.unit_id == b.consumer_unit_id
                && t.setting().as_deref() == Some(b.setting.as_str())
        })
    }) {
        bail!(
            "holder binding on unit {} ({}, setting '{}') is not declared by that provider",
            missing.consumer_unit_id,
            missing.provider,
            missing.setting
        );
    }
    Ok(targets)
}

async fn ensure_rotatable(account: &Account, targets: &[RotationTarget]) -> Result<SecretPolicy> {
    if !account.managed {
        bail!(
            "account {} is not managed by orca; it cannot be rotated",
            account.id
        );
    }
    if !account.enabled {
        bail!(
            "account {} is disabled; enable it before rotating",
            account.id
        );
    }
    if account.state != AccountState::Active {
        bail!("account {} is still pending creation", account.id);
    }
    let Some((owner, consumers)) = targets.split_first() else {
        bail!("account {} has no rotation targets", account.id);
    };
    let decl = owner.provider.decl().await?;
    decl.validate().map_err(anyhow::Error::msg)?;
    let caps = decl.capabilities_for(account.kind);
    if !(caps.secret_write.set_secret && caps.secret_write.rollback_secret && caps.verify) {
        bail!(
            "provider '{}' cannot set, roll back and verify a {:?} account",
            owner.provider.name(),
            account.kind
        );
    }
    if let Some(t) = consumers
        .iter()
        .find(|t| t.holding.as_ref().is_some_and(|h| !h.supports_rotation()))
    {
        bail!(
            "consumer on {} cannot apply, verify and roll back a new value",
            t.label()
        );
    }
    Ok(caps.secret_policy.unwrap_or_default())
}

#[must_use]
pub fn generate(policy: SecretPolicy) -> Secret<String> {
    let alphabet = policy.charset.alphabet();
    let n = alphabet.len();
    let limit = 256 - 256 % n;
    let mut out = String::with_capacity(policy.length);
    let mut rng = rand::rng();
    while out.len() < policy.length {
        let mut raw = [0u8; 64];
        rng.fill_bytes(&mut raw);
        for b in raw.iter().map(|b| usize::from(*b)).filter(|b| *b < limit) {
            if out.len() == policy.length {
                break;
            }
            if let Some(&symbol) = alphabet.get(b % n) {
                out.push(char::from(symbol));
            }
        }
    }
    Secret::new(out)
}

fn now() -> i64 {
    utils::time::now_millis_since_epoch()
}

fn journal(rotation: &Id, step: JournalStep, status: JournalStatus, error: Option<&str>) {
    if let Err(e) = db::pool::Db::process().write(|c| {
        let entry = store::RotationJournalEntry {
            step,
            status,
            error,
        };
        store::record_rotation(c, rotation, entry, now())
    }) {
        tracing::error!(target: "audit", rotation_id = %rotation, error = %e, "account rotation journal write failed");
    }
}

fn plan(account: &Account, targets: &[RotationTarget]) -> AccountRotateReport {
    AccountRotateReport {
        account_id: account.id.clone(),
        rotation_id: None,
        name: account.name.clone(),
        secret_ref: account.secret_ref.clone(),
        status: RotateStatus::Planned,
        targets: targets
            .iter()
            .map(|t| RotateTarget {
                unit_id: t.unit_id.clone(),
                provider: t.provider.name().to_owned(),
                role: t.role(),
                setting: t.setting(),
                applied: false,
                verified: false,
                rolled_back: None,
                restore_verified: None,
            })
            .collect(),
        failure: None,
        vault_restored: None,
        rollback_errors: Vec::new(),
    }
}

pub async fn rotate(account: Account, dry_run: bool) -> Result<AccountRotateReport> {
    let db_path = db::db_path_override_snapshot();
    let work = async move { rotate_locked(&account, dry_run).await };
    let handle = match db_path {
        Some(path) => tokio::spawn(db::with_db_path(path, work)),
        None => tokio::spawn(work),
    };
    handle
        .await
        .map_err(|e| anyhow!("account rotation task failed: {e}"))?
}

async fn rotate_locked(account: &Account, dry_run: bool) -> Result<AccountRotateReport> {
    let owner = account.owner_ref()?;
    let targets = targets_of(account, &owner).await?;
    let policy = ensure_rotatable(account, &targets).await?;
    let mut report = plan(account, &targets);
    if dry_run {
        return Ok(report);
    }

    let _guard = lock::lock_rotation(account.id.as_str(), &account.secret_ref).await?;
    let rotation = db::pool::Db::process().tx(|c| store::begin_rotation(c, account, now()))?;
    report.rotation_id = Some(rotation.id.clone());

    let previous = match crate::secrets::get_secret(&account.secret_ref).await {
        Ok((_, value)) => value,
        Err(e) => {
            journal(
                &rotation.id,
                JournalStep::Done,
                JournalStatus::Failed,
                Some(&format!("{e:#}")),
            );
            return Err(e);
        }
    };
    let generated = generate(policy);
    let scrub = Scrub::of([&previous, &generated]);
    let run = RotationRun {
        rotation: &rotation.id,
        account,
        owner: &owner,
        targets: &targets,
        previous: &previous,
        generated: &generated,
        scrub: &scrub,
    };

    if let Err(e) = crate::secrets::put_secret(&account.secret_ref, generated.expose_secret()).await
    {
        let error = scrub.error(&e);
        journal(
            &rotation.id,
            JournalStep::Done,
            JournalStatus::Failed,
            Some(&error),
        );
        report.status = RotateStatus::Failed;
        report.failure = Some(RotateFailure {
            step: RotateStep::Store,
            unit_id: None,
            error,
        });
        return Ok(report);
    }
    journal(
        &rotation.id,
        JournalStep::Stored,
        JournalStatus::Running,
        None,
    );

    if !run.apply_all(&mut report).await {
        return Ok(report);
    }
    journal(
        &rotation.id,
        JournalStep::Applied,
        JournalStatus::Running,
        None,
    );
    if !run.verify_all(&mut report).await {
        return Ok(report);
    }

    journal(
        &rotation.id,
        JournalStep::Done,
        JournalStatus::Rotated,
        None,
    );
    report.status = RotateStatus::Rotated;
    Ok(report)
}

#[derive(Clone, Copy)]
struct RotationRun<'a> {
    rotation: &'a Id,
    account: &'a Account,
    owner: &'a AccountRef,
    targets: &'a [RotationTarget],
    previous: &'a Secret<String>,
    generated: &'a Secret<String>,
    scrub: &'a Scrub,
}

impl RotationRun<'_> {
    async fn apply_all(self, report: &mut AccountRotateReport) -> bool {
        for (i, target) in self.targets.iter().enumerate() {
            if let Err(e) = target.apply(self.owner, self.generated, false).await {
                let step = match target.role() {
                    HolderRole::Owner => RotateStep::ApplyOwner,
                    HolderRole::Consumer => RotateStep::ApplyConsumer,
                };
                report.failure = Some(RotateFailure {
                    step,
                    unit_id: Some(target.unit_id.clone()),
                    error: self.scrub.error(&e),
                });
                let touched = self.targets.get(..=i).unwrap_or(self.targets);
                self.roll_back(report, touched).await;
                return false;
            }
            if let Some(row) = report.targets.get_mut(i) {
                row.applied = true;
            }
        }
        true
    }

    async fn verify_all(self, report: &mut AccountRotateReport) -> bool {
        for (i, target) in self.targets.iter().enumerate() {
            let failed = match target.verify(self.owner, self.generated).await {
                Ok(out) if out.matches => None,
                Ok(_) => Some("the live value does not match the stored value".to_owned()),
                Err(e) => Some(self.scrub.error(&e)),
            };
            if let Some(error) = failed {
                report.failure = Some(RotateFailure {
                    step: RotateStep::Verify,
                    unit_id: Some(target.unit_id.clone()),
                    error,
                });
                self.roll_back(report, self.targets).await;
                return false;
            }
            if let Some(row) = report.targets.get_mut(i) {
                row.verified = true;
            }
        }
        true
    }

    async fn roll_back(self, report: &mut AccountRotateReport, touched: &[RotationTarget]) {
        roll_back(
            report,
            RollBack {
                rotation: self.rotation,
                touched,
                account: self.account,
                owner: self.owner,
                previous: self.previous,
                scrub: self.scrub,
                restore_vault: true,
            },
        )
        .await;
    }
}

#[derive(Clone, Copy)]
struct RollBack<'a> {
    rotation: &'a Id,
    touched: &'a [RotationTarget],
    account: &'a Account,
    owner: &'a AccountRef,
    previous: &'a Secret<String>,
    scrub: &'a Scrub,
    restore_vault: bool,
}

async fn roll_back(report: &mut AccountRotateReport, roll_back: RollBack<'_>) {
    let RollBack {
        rotation,
        touched,
        account,
        owner,
        previous,
        scrub,
        restore_vault,
    } = roll_back;
    let failure = report.failure.as_ref().map(|f| f.error.clone());
    journal(
        rotation,
        JournalStep::RollingBack,
        JournalStatus::Running,
        failure.as_deref(),
    );
    for (i, target) in touched.iter().enumerate().rev() {
        let (restored, confirmed) =
            restore_target(target, owner, previous, scrub, &mut report.rollback_errors).await;
        if let Some(row) = report.targets.get_mut(i) {
            row.rolled_back = Some(restored);
            row.restore_verified = Some(confirmed);
        }
    }
    let vault_restored = if restore_vault {
        match restore_vault_to(&account.secret_ref, previous).await {
            Ok(()) => true,
            Err(e) => {
                report.rollback_errors.push(format!(
                    "secret '{}': {}",
                    account.secret_ref,
                    scrub.error(&e)
                ));
                false
            }
        }
    } else {
        true
    };
    report.vault_restored = Some(vault_restored);
    finish_roll_back(report, rotation, vault_restored);
}

async fn restore_target(
    target: &RotationTarget,
    owner: &AccountRef,
    previous: &Secret<String>,
    scrub: &Scrub,
    errors: &mut Vec<String>,
) -> (bool, bool) {
    let restored = match target.apply(owner, previous, true).await {
        Ok(out) => {
            if out.restored != Some(true) {
                errors.push(format!(
                    "{}: provider did not report the value restored",
                    target.label()
                ));
            }
            out.restored == Some(true)
        }
        Err(e) => {
            errors.push(format!("{}: {}", target.label(), scrub.error(&e)));
            false
        }
    };
    let confirmed = match target.verify(owner, previous).await {
        Ok(out) => out.matches,
        Err(e) => {
            errors.push(format!(
                "{} verify after rollback: {}",
                target.label(),
                scrub.error(&e)
            ));
            false
        }
    };
    if !confirmed {
        errors.push(format!(
            "{}: the previous value is not live after rollback",
            target.label()
        ));
    }
    (restored, confirmed)
}

fn finish_roll_back(report: &mut AccountRotateReport, rotation: &Id, vault_restored: bool) {
    let complete = vault_restored
        && report
            .targets
            .iter()
            .all(|t| t.rolled_back.is_none_or(|r| r) && t.restore_verified.is_none_or(|r| r));
    report.status = if complete {
        RotateStatus::RolledBack
    } else {
        RotateStatus::RollbackIncomplete
    };
    let status = if complete {
        JournalStatus::RolledBack
    } else {
        JournalStatus::RollbackIncomplete
    };
    let errors = report.rollback_errors.join("; ");
    journal(
        rotation,
        JournalStep::Done,
        status,
        (!errors.is_empty()).then_some(errors.as_str()),
    );
}

async fn restore_vault_to(secret_ref: &str, previous: &Secret<String>) -> Result<()> {
    crate::secrets::restore_secret(secret_ref).await?;
    let (_, now_stored) = crate::secrets::get_secret(secret_ref).await?;
    if now_stored.expose_secret() != previous.expose_secret() {
        bail!("the restored value is not the value held before the rotation");
    }
    Ok(())
}

pub async fn recover(account: &Account) -> Result<AccountRotateReport> {
    let _guard = lock::try_lock_rotation(account.id.as_str(), &account.secret_ref)?;
    let rotation = db::pool::Db::process()
        .read(|c| store::running_rotation(c, &account.id))?
        .ok_or_else(|| anyhow!("account {} has no unfinished rotation", account.id))?;
    let owner = account.owner_ref()?;
    let targets = targets_of(account, &owner).await?;
    let mut report = plan(account, &targets);
    report.rotation_id = Some(rotation.id.clone());
    report.failure = Some(RotateFailure {
        step: RotateStep::Recover,
        unit_id: None,
        error: format!("rotation interrupted at step {:?}", rotation.step),
    });
    let nothing_stored = rotation.step == JournalStep::Started;
    let vault_restored = nothing_stored
        || crate::secrets::restore_secret(&account.secret_ref)
            .await
            .is_ok();
    let (_, previous) = crate::secrets::get_secret(&account.secret_ref).await?;
    let scrub = Scrub::of([&previous]);
    if !vault_restored && !nothing_stored {
        report.rollback_errors.push(format!(
            "secret '{}': the value held before the rotation could not be restored",
            account.secret_ref
        ));
    }
    roll_back(
        &mut report,
        RollBack {
            rotation: &rotation.id,
            touched: &targets,
            account,
            owner: &owner,
            previous: &previous,
            scrub: &scrub,
            restore_vault: false,
        },
    )
    .await;
    report.vault_restored = Some(vault_restored);
    if report.status == RotateStatus::RolledBack && report.vault_restored == Some(true) {
        report.status = RotateStatus::Recovered;
        journal(
            &rotation.id,
            JournalStep::Done,
            JournalStatus::Recovered,
            None,
        );
    } else {
        report.status = RotateStatus::RollbackIncomplete;
        journal(
            &rotation.id,
            JournalStep::Done,
            JournalStatus::RollbackIncomplete,
            None,
        );
    }
    Ok(report)
}

pub async fn verify(account: &Account) -> Result<AccountVerifyReport> {
    let owner = account.owner_ref()?;
    let targets = targets_of(account, &owner).await?;
    let (_, current) = crate::secrets::get_secret(&account.secret_ref).await?;
    let scrub = Scrub::of([&current]);
    let mut checked = Vec::with_capacity(targets.len());
    for target in &targets {
        let (matches, error) = match target.verify(&owner, &current).await {
            Ok(out) => (Some(out.matches), None),
            Err(e) => (None, Some(scrub.error(&e))),
        };
        checked.push(VerifyTarget {
            unit_id: target.unit_id.clone(),
            provider: target.provider.name().to_owned(),
            role: target.role(),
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

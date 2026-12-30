use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use contract::BoxFuture;
use contract::account::{
    AccountDecl, AccountKind, AccountOutcome, AccountProvider, ConsumerApplyRequest,
    ConsumerCapabilities, ConsumerDecl, ConsumerVerifyRequest, ConsumersRequest, KindCapabilities,
    SecretCharset, SecretPolicy, SetSecretRequest, VerifyOutcome, VerifyRequest,
};
use utils::id::Id;

use super::rotate::{self, HolderRole, RotateStatus, RotateStep};
use super::store::{self, Account, AccountHolder, AccountState, JournalStatus};

const ORIGINAL: &str = "original-credential-value";
const SETTING: &str = "indexer_key";
const POLICY: SecretPolicy = SecretPolicy {
    length: 40,
    charset: SecretCharset::Alphanumeric,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Fault {
    OwnerApply,
    ConsumerApply,
    ConsumerVerifyMismatch,
    EchoValueInError,
    RollbackError,
    RestoredNone,
    ReplaceVaultOnRollback,
}

type Faults = HashSet<Fault>;
type Gate = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[derive(Default)]
struct Live {
    values: HashMap<String, String>,
    attempted: Vec<String>,
}

struct FakeProvider {
    name: String,
    secret: String,
    holds: Option<(Id, Id)>,
    faults: Mutex<Faults>,
    live: Mutex<Live>,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    gate: Mutex<Option<Gate>>,
}

impl FakeProvider {
    fn new(name: &str, secret: &str, holds: Option<(Id, Id)>) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_owned(),
            secret: secret.to_owned(),
            holds,
            faults: Mutex::default(),
            live: Mutex::default(),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            gate: Mutex::new(None),
        })
    }

    fn value(&self, key: &str) -> Option<String> {
        self.live.lock().unwrap().values.get(key).cloned()
    }

    fn seed(&self, key: &str, value: &str) {
        self.live
            .lock()
            .unwrap()
            .values
            .insert(key.to_owned(), value.to_owned());
    }

    async fn store(
        &self,
        key: String,
        value: &str,
        rollback: bool,
        refusal: Fault,
    ) -> anyhow::Result<AccountOutcome> {
        let fail = self.faults.lock().unwrap().contains(&refusal);
        let depth = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(depth, Ordering::SeqCst);
        let gate = self.gate.lock().unwrap().take();
        if let Some((reached, release)) = gate {
            reached.notify_one();
            release.notified().await;
        }
        tokio::task::yield_now().await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.live.lock().unwrap().attempted.push(value.to_owned());
        let faults = self.faults.lock().unwrap();
        if rollback && faults.contains(&Fault::ReplaceVaultOnRollback) {
            db::pool::Db::process()
                .write(|c| {
                    secrets::upsert(c, &self.secret, "inline", "", None)?;
                    secrets::write_inline_value(c, &self.secret, "operator-replaced-value")
                })
                .unwrap();
        }
        if rollback && faults.contains(&Fault::RollbackError) {
            anyhow::bail!("unit could not take back {value}");
        }
        if fail && !rollback {
            if faults.contains(&Fault::EchoValueInError) {
                anyhow::bail!("unit refused password {value}");
            }
            anyhow::bail!("unit refused the change");
        }
        let restored = match (rollback, faults.contains(&Fault::RestoredNone)) {
            (true, false) => Some(true),
            _ => None,
        };
        drop(faults);
        self.live
            .lock()
            .unwrap()
            .values
            .insert(key, value.to_owned());
        Ok(AccountOutcome {
            executed: true,
            restored,
            ..Default::default()
        })
    }

    fn matches(&self, key: &str, value: &str) -> VerifyOutcome {
        VerifyOutcome {
            matches: self.value(key).as_deref() == Some(value),
            detail: serde_json::Value::Null,
        }
    }
}

fn owner_key(unit: &Id, name: &str) -> String {
    format!("{unit}/{name}")
}

impl AccountProvider for FakeProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn decl(&self) -> BoxFuture<'_, anyhow::Result<AccountDecl>> {
        Box::pin(async {
            Ok(AccountDecl {
                unit_kinds: vec!["app".into()],
                account_kinds: vec![AccountKind::ApiKey],
                capabilities: vec![KindCapabilities {
                    kind: AccountKind::ApiKey,
                    secret_write: contract::account::SecretWriteCaps {
                        set_secret: true,
                        rollback_secret: true,
                    },
                    regenerate: false,
                    verify: true,
                    secret_policy: Some(POLICY),
                }],
            })
        })
    }

    fn set_secret(&self, req: SetSecretRequest) -> BoxFuture<'_, anyhow::Result<AccountOutcome>> {
        Box::pin(async move {
            let value = req.secret.expect("secret").expose_secret().clone();
            self.store(
                owner_key(&req.account.unit_id, req.account.account.as_str()),
                &value,
                req.rollback,
                Fault::OwnerApply,
            )
            .await
        })
    }

    fn verify(&self, req: VerifyRequest) -> BoxFuture<'_, anyhow::Result<VerifyOutcome>> {
        Box::pin(async move {
            Ok(self.matches(
                &owner_key(&req.account.unit_id, req.account.account.as_str()),
                req.secret.expose_secret(),
            ))
        })
    }

    fn consumers(
        &self,
        _req: ConsumersRequest,
    ) -> BoxFuture<'_, anyhow::Result<Vec<ConsumerDecl>>> {
        let held = self
            .holds
            .clone()
            .map(|(owner_unit, consumer_unit)| ConsumerDecl {
                account: contract::account::AccountRef {
                    unit_id: owner_unit,
                    account: "api".parse().unwrap(),
                },
                consumer_unit_id: consumer_unit,
                setting: SETTING.parse().unwrap(),
                capabilities: ConsumerCapabilities {
                    write: contract::account::ConsumerWriteCaps {
                        apply: true,
                        rollback: true,
                    },
                    verify: true,
                },
            });
        Box::pin(async move { Ok(held.into_iter().collect()) })
    }

    fn apply_consumer(
        &self,
        req: ConsumerApplyRequest,
    ) -> BoxFuture<'_, anyhow::Result<AccountOutcome>> {
        Box::pin(async move {
            let value = req.secret.expect("secret").expose_secret().clone();
            self.store(
                req.holding.setting.to_string(),
                &value,
                req.rollback,
                Fault::ConsumerApply,
            )
            .await
        })
    }

    fn verify_consumer(
        &self,
        req: ConsumerVerifyRequest,
    ) -> BoxFuture<'_, anyhow::Result<VerifyOutcome>> {
        Box::pin(async move {
            let mut out = self.matches(req.holding.setting.as_str(), req.secret.expose_secret());
            if self
                .faults
                .lock()
                .unwrap()
                .contains(&Fault::ConsumerVerifyMismatch)
                && req.secret.expose_secret() != ORIGINAL
            {
                out.matches = false;
            }
            Ok(out)
        })
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    account: Account,
    owner: Arc<FakeProvider>,
    consumer: Arc<FakeProvider>,
}

fn id() -> Id {
    utils::id::new().parse().unwrap()
}

fn account(unit: &Id, name: &str, provider: &str, secret: &str) -> Account {
    Account {
        id: id(),
        unit_id: unit.clone(),
        name: name.to_owned(),
        kind: AccountKind::ApiKey,
        provider: provider.to_owned(),
        roles: Vec::new(),
        secret_ref: secret.to_owned(),
        managed: true,
        enabled: true,
        state: AccountState::Active,
        tags: Vec::new(),
        created_at: 0,
        updated_at: 0,
        owner_user_id: None,
    }
}

fn fixture(tag: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    let conn = db::open_unencrypted(&path).unwrap();
    let secret = format!("acct-secret-{tag}");
    secrets::upsert(&conn, &secret, "inline", "", None).unwrap();
    secrets::write_inline_value(&conn, &secret, ORIGINAL).unwrap();

    let owner_unit = id();
    let consumer_unit = id();
    let owner = FakeProvider::new(&format!("acct-owner-{tag}"), &secret, None);
    let consumer = FakeProvider::new(
        &format!("acct-consumer-{tag}"),
        &secret,
        Some((owner_unit.clone(), consumer_unit.clone())),
    );
    owner.seed(&owner_key(&owner_unit, "api"), ORIGINAL);
    consumer.seed(SETTING, ORIGINAL);
    contract::account::register_provider(Arc::<FakeProvider>::clone(&owner));
    contract::account::register_provider(Arc::<FakeProvider>::clone(&consumer));

    let main = account(&owner_unit, "api", owner.name(), &secret);
    store::insert(&conn, &main).unwrap();
    store::insert_holder(
        &conn,
        &AccountHolder {
            account_id: main.id.clone(),
            consumer_unit_id: consumer_unit,
            provider: consumer.name().to_owned(),
            setting: SETTING.to_owned(),
            created_at: 0,
        },
    )
    .unwrap();
    Fixture {
        _dir: dir,
        path,
        account: main,
        owner,
        consumer,
    }
}

impl Fixture {
    fn owner_value(&self) -> Option<String> {
        self.owner
            .value(&owner_key(&self.account.unit_id, &self.account.name))
    }

    fn consumer_value(&self) -> Option<String> {
        self.consumer.value(SETTING)
    }

    async fn stored(&self) -> String {
        crate::secrets::get_secret(&self.account.secret_ref)
            .await
            .unwrap()
            .1
            .expose_secret()
            .clone()
    }

    fn generated(&self) -> String {
        self.owner.live.lock().unwrap().attempted[0].clone()
    }

    fn journal(&self) -> Vec<store::Rotation> {
        db::pool::Db::process()
            .read(|c| store::rotations_of(c, &self.account.id))
            .unwrap()
    }

    fn assert_restored(&self) {
        assert_eq!(self.owner_value().as_deref(), Some(ORIGINAL));
        assert_eq!(self.consumer_value().as_deref(), Some(ORIGINAL));
    }
}

#[tokio::test]
async fn rotate_stores_applies_to_owner_and_holders_then_verifies() {
    let f = fixture("happy");
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), false).await.unwrap();
        assert_eq!(report.status, RotateStatus::Rotated, "{report:?}");
        let stored = f.stored().await;
        assert_ne!(stored, ORIGINAL);
        assert_eq!(stored.len(), POLICY.length);
        assert!(
            stored.chars().all(|c| c.is_ascii_alphanumeric()),
            "{stored}"
        );
        assert_eq!(f.owner_value().as_deref(), Some(stored.as_str()));
        assert_eq!(f.consumer_value().as_deref(), Some(stored.as_str()));
        assert_eq!(report.targets[1].role, HolderRole::Consumer);
        assert!(report.targets.iter().all(|t| t.applied && t.verified));
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            !json.contains(&stored) && !json.contains(ORIGINAL),
            "{json}"
        );
        let journal = f.journal();
        assert_eq!(journal.len(), 1);
        assert_eq!(journal[0].status, JournalStatus::Rotated);
    })
    .await;
}

#[tokio::test]
async fn dry_run_lists_targets_and_changes_nothing() {
    let f = fixture("dry");
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), true).await.unwrap();
        assert_eq!(report.status, RotateStatus::Planned);
        assert_eq!(report.targets[1].setting.as_deref(), Some(SETTING));
        assert_eq!(f.stored().await, ORIGINAL);
        f.assert_restored();
        assert_eq!(f.owner.live.lock().unwrap().attempted.len(), 0);
        assert_eq!(f.journal().len(), 0);
    })
    .await;
}

#[tokio::test]
async fn unmanaged_disabled_and_pending_accounts_are_refused() {
    let f = fixture("refused");
    db::with_db_path(f.path.clone(), async {
        let changes: [fn(&mut Account); 3] = [
            |a: &mut Account| a.managed = false,
            |a: &mut Account| a.enabled = false,
            |a: &mut Account| a.state = AccountState::Pending,
        ];
        for change in changes {
            let mut account = f.account.clone();
            change(&mut account);
            assert!(rotate::rotate(account, false).await.is_err());
        }
        assert_eq!(f.stored().await, ORIGINAL);
        assert_eq!(f.owner.live.lock().unwrap().attempted.len(), 0);
    })
    .await;
}

#[tokio::test]
async fn owner_apply_failure_restores_the_stored_value() {
    let f = fixture("owner-fail");
    f.owner.faults.lock().unwrap().insert(Fault::OwnerApply);
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), false).await.unwrap();
        assert_eq!(report.status, RotateStatus::RolledBack, "{report:?}");
        assert_eq!(
            report.failure.as_ref().unwrap().step,
            RotateStep::ApplyOwner
        );
        assert_eq!(report.vault_restored, Some(true));
        assert_eq!(report.targets[0].restore_verified, Some(true));
        assert_eq!(f.stored().await, ORIGINAL);
        f.assert_restored();
        assert_eq!(f.consumer.live.lock().unwrap().attempted.len(), 0);
        assert_eq!(f.journal()[0].status, JournalStatus::RolledBack);
    })
    .await;
}

#[tokio::test]
async fn consumer_failure_rolls_back_owner_consumer_and_stored_value() {
    let f = fixture("consumer-fail");
    f.consumer
        .faults
        .lock()
        .unwrap()
        .insert(Fault::ConsumerApply);
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), false).await.unwrap();
        assert_eq!(report.status, RotateStatus::RolledBack, "{report:?}");
        assert_eq!(
            report.failure.as_ref().unwrap().step,
            RotateStep::ApplyConsumer
        );
        assert!(report.targets.iter().all(|t| t.rolled_back == Some(true)));
        assert_eq!(report.vault_restored, Some(true));
        assert_eq!(f.stored().await, ORIGINAL);
        f.assert_restored();
    })
    .await;
}

#[tokio::test]
async fn verify_failure_rolls_back_every_verified_target() {
    let f = fixture("verify-fail");
    f.consumer
        .faults
        .lock()
        .unwrap()
        .insert(Fault::ConsumerVerifyMismatch);
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), false).await.unwrap();
        assert_eq!(report.status, RotateStatus::RolledBack, "{report:?}");
        assert_eq!(report.failure.as_ref().unwrap().step, RotateStep::Verify);
        assert!(report.targets[0].verified);
        assert!(report.targets.iter().all(|t| t.rolled_back == Some(true)));
        assert!(
            report
                .targets
                .iter()
                .all(|t| t.restore_verified == Some(true))
        );
        assert_eq!(f.stored().await, ORIGINAL);
        f.assert_restored();
    })
    .await;
}

#[tokio::test]
async fn a_rollback_apply_error_is_incomplete_and_scrubbed() {
    let f = fixture("rollback-error");
    {
        let mut faults = f.consumer.faults.lock().unwrap();
        faults.insert(Fault::ConsumerApply);
        faults.insert(Fault::RollbackError);
    }
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), false).await.unwrap();
        assert_eq!(
            report.status,
            RotateStatus::RollbackIncomplete,
            "{report:?}"
        );
        assert_eq!(report.targets[1].rolled_back, Some(false));
        let errors = report.rollback_errors.join("\n");
        assert!(errors.contains("could not take back"), "{errors}");
        assert!(!errors.contains(ORIGINAL), "{errors}");
        assert_eq!(f.journal()[0].status, JournalStatus::RollbackIncomplete);
    })
    .await;
}

#[tokio::test]
async fn a_rollback_without_restored_is_incomplete() {
    let f = fixture("restored-none");
    {
        let mut faults = f.owner.faults.lock().unwrap();
        faults.insert(Fault::OwnerApply);
        faults.insert(Fault::RestoredNone);
    }
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), false).await.unwrap();
        assert_eq!(
            report.status,
            RotateStatus::RollbackIncomplete,
            "{report:?}"
        );
        assert_eq!(report.targets[0].rolled_back, Some(false));
    })
    .await;
}

#[tokio::test]
async fn a_failed_vault_restore_is_incomplete() {
    let f = fixture("vault-fail");
    {
        let mut faults = f.owner.faults.lock().unwrap();
        faults.insert(Fault::OwnerApply);
        faults.insert(Fault::ReplaceVaultOnRollback);
    }
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), false).await.unwrap();
        assert_eq!(
            report.status,
            RotateStatus::RollbackIncomplete,
            "{report:?}"
        );
        assert_eq!(report.vault_restored, Some(false));
        let errors = report.rollback_errors.join("\n");
        assert!(errors.contains(&f.account.secret_ref), "{errors}");
        assert!(!errors.contains(&f.generated()), "{errors}");
    })
    .await;
}

#[tokio::test]
async fn verify_reports_a_holder_with_a_stale_value_as_drift() {
    let f = fixture("drift");
    f.consumer.seed(SETTING, "stale-credential-value");
    db::with_db_path(f.path.clone(), async {
        let report = rotate::verify(&f.account).await.unwrap();
        assert!(!report.in_sync);
        assert_eq!(report.targets[0].matches, Some(true));
        assert_eq!(report.targets[1].matches, Some(false));
    })
    .await;
}

#[tokio::test]
async fn a_provider_error_never_carries_the_value_or_its_encodings() {
    let f = fixture("scrub");
    {
        let mut faults = f.owner.faults.lock().unwrap();
        faults.insert(Fault::OwnerApply);
        faults.insert(Fault::EchoValueInError);
    }
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(f.account.clone(), false).await.unwrap();
        let generated = f.generated();
        let error = &report.failure.as_ref().unwrap().error;
        assert!(error.contains("unit refused password"), "{error}");
        assert!(!error.contains(&generated), "{error}");
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            !json.contains(&generated) && !json.contains(ORIGINAL),
            "{json}"
        );
    })
    .await;
    let value = utils::secret::Secret::new(ORIGINAL.to_owned());
    let scrub = rotate::Scrub::of([&value]);
    let hex = utils::hash::hex_encode(ORIGINAL.as_bytes());
    for leaked in [hex.clone(), hex.to_uppercase()] {
        let text = scrub.text(&format!("got {leaked} back"));
        assert!(!text.contains(&leaked), "{text}");
    }
}

#[tokio::test]
async fn an_unrecorded_holder_blocks_rotation() {
    let f = fixture("unbound");
    db::with_db_path(f.path.clone(), async {
        db::pool::Db::process()
            .write(|c| {
                c.execute("DELETE FROM account_holders", [])?;
                Ok(())
            })
            .unwrap();
        let err = rotate::rotate(f.account.clone(), false).await.unwrap_err();
        assert!(
            err.to_string().contains("no holder binding records it"),
            "{err}"
        );
        assert_eq!(f.stored().await, ORIGINAL);
    })
    .await;
}

#[tokio::test]
async fn concurrent_rotations_of_one_account_run_one_at_a_time() {
    let f = fixture("concurrent");
    db::with_db_path(f.path.clone(), async {
        let (a, b) = tokio::join!(
            rotate::rotate(f.account.clone(), false),
            rotate::rotate(f.account.clone(), false)
        );
        assert_eq!(a.unwrap().status, RotateStatus::Rotated);
        assert_eq!(b.unwrap().status, RotateStatus::Rotated);
        assert_eq!(f.owner.max_in_flight.load(Ordering::SeqCst), 1);
        let stored = f.stored().await;
        assert_eq!(f.owner_value().as_deref(), Some(stored.as_str()));
        assert_eq!(f.consumer_value().as_deref(), Some(stored.as_str()));
        assert_eq!(f.journal().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_request_does_not_abandon_the_rotation() {
    let f = fixture("cancel");
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *f.consumer.gate.lock().unwrap() = Some((Arc::clone(&reached), Arc::clone(&release)));
    db::with_db_path(f.path.clone(), async {
        let account = f.account.clone();
        let request = tokio::spawn(db::with_db_path(f.path.clone(), async move {
            rotate::rotate(account, false).await
        }));
        reached.notified().await;
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        release.notify_one();
        let _wait = super::lock::lock_rotation(f.account.id.as_str(), &f.account.secret_ref)
            .await
            .unwrap();
        assert_eq!(f.journal()[0].status, JournalStatus::Rotated);
        let stored = f.stored().await;
        assert_eq!(f.consumer_value().as_deref(), Some(stored.as_str()));
    })
    .await;
}

#[tokio::test]
async fn recover_finishes_an_interrupted_rotation() {
    let f = fixture("recover");
    db::with_db_path(f.path.clone(), async {
        let rotation = db::pool::Db::process()
            .tx(|c| store::begin_rotation(c, &f.account, 0))
            .unwrap();
        crate::secrets::put_secret(&f.account.secret_ref, "half-rotated-value")
            .await
            .unwrap();
        f.owner
            .seed(&owner_key(&f.account.unit_id, "api"), "half-rotated-value");
        db::pool::Db::process()
            .write(|c| {
                store::record_rotation(
                    c,
                    &rotation.id,
                    store::RotationJournalEntry {
                        step: store::JournalStep::Applied,
                        status: JournalStatus::Running,
                        error: None,
                    },
                    1,
                )
            })
            .unwrap();
        assert!(rotate::rotate(f.account.clone(), false).await.is_err());
        let report = rotate::recover(&f.account).await.unwrap();
        assert_eq!(report.status, RotateStatus::Recovered, "{report:?}");
        assert_eq!(f.stored().await, ORIGINAL);
        f.assert_restored();
        assert_eq!(f.journal()[0].status, JournalStatus::Recovered);
        assert!(rotate::recover(&f.account).await.is_err());
    })
    .await;
}

fn person(user: &Id, role: &str) -> contract::CallerIdentity {
    contract::CallerIdentity {
        user_id: user.to_string(),
        username: "someone".to_owned(),
        role: role.to_owned(),
        can_mutate: false,
    }
}

fn signed_in(user: &Id, role: &str, in_person: bool) -> contract::ToolCtx {
    let mut ctx = tool_registry::test_ctx();
    ctx.set_verified_caller(Some(person(user, role)));
    ctx.set_caller(Some(person(user, role)));
    ctx.set_in_person(in_person);
    ctx
}

fn refusal_code(e: &anyhow::Error) -> Option<String> {
    e.downcast_ref::<contract::OrcaError>()
        .and_then(|oe| oe.code.clone())
}

#[tokio::test]
async fn only_the_owner_signed_in_may_reveal_or_rotate_an_app_login() {
    use tool_registry::ErasedTool;
    let f = fixture("ownership");
    db::with_db_path(f.path.clone(), async {
        let maria = id();
        let sam = id();
        let login_secret = "acct-secret-ownership-login";
        db::pool::Db::process()
            .write(|c| secrets::upsert(c, login_secret, "inline", "", None))
            .unwrap();
        let mut login = account(&id(), "maria", f.owner.name(), login_secret);
        login.kind = AccountKind::AppUser;
        login.owner_user_id = Some(maria.clone());
        db::pool::Db::process()
            .write(|c| store::insert(c, &login))
            .unwrap();
        let args = serde_json::json!({ "accountId": login.id.as_str() });
        let reveal = tool_registry::ToolWrapper::<super::credential::AccountCredentialReveal>(
            std::marker::PhantomData,
        );
        let rotate = tool_registry::ToolWrapper::<super::credential::AccountCredentialRotate>(
            std::marker::PhantomData,
        );
        let tools: [&dyn ErasedTool; 2] = [&reveal, &rotate];
        for tool in tools {
            let stranger = tool.authorize(&args, &signed_in(&sam, "member", true));
            assert_eq!(
                refusal_code(&stranger.unwrap_err()).as_deref(),
                Some("credential.not_owner")
            );
            let token = tool.authorize(&args, &signed_in(&maria, "member", false));
            assert_eq!(
                refusal_code(&token.unwrap_err()).as_deref(),
                Some("credential.not_owner")
            );
            tool.authorize(&args, &signed_in(&maria, "member", true))
                .unwrap();
        }
        let dry_run = serde_json::json!({ "accountId": login.id.as_str(), "dryRun": true });
        let planned = rotate
            .run_json(dry_run, &signed_in(&sam, "member", true))
            .await;
        assert_eq!(
            refusal_code(&planned.unwrap_err()).as_deref(),
            Some("credential.not_owner")
        );
    })
    .await;
}

#[test]
fn accounts_migration_adds_then_drops_the_tables() {
    let has_tables = |c: &rusqlite::Connection| {
        ["accounts", "account_holders", "account_rotations"]
            .iter()
            .all(|t| c.prepare(&format!("SELECT * FROM {t}")).is_ok())
    };
    let conn = db::testing::test_conn().unwrap();
    assert!(has_tables(&conn));
    db::testing::revert_through(&conn, "accounts").unwrap();
    assert!(!has_tables(&conn));
    db::migrate(&conn, db::MigrateDirection::Up, usize::MAX).unwrap();
    assert!(has_tables(&conn));
}

#[test]
fn accounts_reject_null_units_bad_ids_and_duplicates() {
    const ID_A: &str = "019a0000-0000-7000-8000-00000000000a";
    const ID_B: &str = "019a0000-0000-7000-8000-00000000000b";
    const UNIT: &str = "019a0000-0000-7000-8000-0000000000aa";
    let conn = db::testing::test_conn().unwrap();
    let insert = |id: &str, unit: Option<&str>, name: &str, kind: &str, secret: &str| {
        conn.execute(
            "INSERT INTO accounts (id, unit_id, name, kind, provider, secret_ref, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'p', ?5, 'active', 0, 0)",
            rusqlite::params![id, unit, name, kind, secret],
        )
    };
    insert(ID_A, Some(UNIT), "api", "api_key", "s1").unwrap();
    assert!(insert(ID_B, None, "other", "api_key", "s2").is_err());
    assert!(insert(ID_B, Some("not-a-uuid"), "other", "api_key", "s2").is_err());
    assert!(insert("host-a", Some(UNIT), "other", "api_key", "s2").is_err());
    assert!(insert(ID_B, Some(UNIT), "other", "wizard", "s2").is_err());
    assert!(insert(ID_B, Some(UNIT), "api", "api_key", "s2").is_err());
    assert!(insert(ID_B, Some(UNIT), "other", "api_key", "s1").is_err());
    insert(ID_B, Some(UNIT), "other", "api_key", "s2").unwrap();
    let running = |id: &str, account: &str, secret: &str| {
        conn.execute(
            "INSERT INTO account_rotations (id, account_id, secret_ref, step, status, started_at, updated_at)
             VALUES (?1, ?2, ?3, 'started', 'running', 0, 0)",
            rusqlite::params![id, account, secret],
        )
    };
    running(ID_A, ID_A, "s1").unwrap();
    assert!(running(ID_B, ID_A, "s9").is_err());
    assert!(running(ID_B, ID_B, "s1").is_err());
}

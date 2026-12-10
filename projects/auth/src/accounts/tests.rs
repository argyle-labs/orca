use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use contract::BoxFuture;
use contract::account::{
    AccountDecl, AccountKind, AccountOutcome, AccountProvider, ConsumerApplyRequest,
    ConsumerCapabilities, ConsumerDecl, ConsumerVerifyRequest, ConsumersRequest, KindCapabilities,
    SetSecretRequest, VerifyOutcome, VerifyRequest,
};
use utils::id::Id;

use super::rotate::{self, Holder, RotateStatus, RotateStep};
use super::store::{self, Account};

const ORIGINAL: &str = "original-credential-value";
const SECRET: &str = "acct-secret";

#[derive(Default)]
struct Faults {
    owner_apply: bool,
    consumer_apply: bool,
    echo_value_in_error: bool,
}

#[derive(Default)]
struct Live {
    values: HashMap<String, String>,
    attempted: Vec<String>,
}

struct FakeProvider {
    name: String,
    holds: Option<(Id, Id)>,
    faults: Mutex<Faults>,
    live: Mutex<Live>,
}

impl FakeProvider {
    fn new(name: &str, holds: Option<(Id, Id)>) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_string(),
            holds,
            faults: Mutex::default(),
            live: Mutex::default(),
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
            .insert(key.to_string(), value.to_string());
    }

    fn store(
        &self,
        key: String,
        value: &str,
        rollback: bool,
        fail: bool,
    ) -> anyhow::Result<AccountOutcome> {
        self.live.lock().unwrap().attempted.push(value.to_string());
        if fail && !rollback {
            if self.faults.lock().unwrap().echo_value_in_error {
                anyhow::bail!("unit refused password {value}");
            }
            anyhow::bail!("unit refused the change");
        }
        self.live
            .lock()
            .unwrap()
            .values
            .insert(key, value.to_string());
        Ok(AccountOutcome {
            executed: true,
            restored: rollback.then_some(true),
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
                    set_secret: true,
                    regenerate: false,
                    rollback_secret: true,
                    verify: true,
                }],
            })
        })
    }

    fn set_secret(&self, req: SetSecretRequest) -> BoxFuture<'_, anyhow::Result<AccountOutcome>> {
        Box::pin(async move {
            let fail = self.faults.lock().unwrap().owner_apply;
            let value = req.secret.expect("secret").expose_secret().clone();
            self.store(
                owner_key(&req.account.unit_id, req.account.account.as_str()),
                &value,
                req.rollback,
                fail,
            )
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
                setting: "indexer_key".parse().unwrap(),
                capabilities: ConsumerCapabilities {
                    apply: true,
                    verify: true,
                    rollback: true,
                },
            });
        Box::pin(async move { Ok(held.into_iter().collect()) })
    }

    fn apply_consumer(
        &self,
        req: ConsumerApplyRequest,
    ) -> BoxFuture<'_, anyhow::Result<AccountOutcome>> {
        Box::pin(async move {
            let fail = self.faults.lock().unwrap().consumer_apply;
            let value = req.secret.expect("secret").expose_secret().clone();
            self.store(req.holding.setting.to_string(), &value, req.rollback, fail)
        })
    }

    fn verify_consumer(
        &self,
        req: ConsumerVerifyRequest,
    ) -> BoxFuture<'_, anyhow::Result<VerifyOutcome>> {
        Box::pin(async move {
            Ok(self.matches(req.holding.setting.as_str(), req.secret.expose_secret()))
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

fn account(unit: &Id, name: &str, provider: &str) -> Account {
    Account {
        id: id(),
        unit_id: unit.clone(),
        name: name.to_string(),
        kind: AccountKind::ApiKey,
        provider: provider.to_string(),
        roles: Vec::new(),
        secret_ref: SECRET.to_string(),
        managed: false,
        enabled: true,
        tags: Vec::new(),
        created_at: 0,
        updated_at: 0,
    }
}

fn fixture(tag: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    let conn = db::open_unencrypted(&path).unwrap();
    secrets::upsert(&conn, SECRET, "inline", "", None).unwrap();
    secrets::write_inline_value(&conn, SECRET, ORIGINAL).unwrap();

    let owner_unit = id();
    let consumer_unit = id();
    let owner = FakeProvider::new(&format!("acct-owner-{tag}"), None);
    let consumer = FakeProvider::new(
        &format!("acct-consumer-{tag}"),
        Some((owner_unit.clone(), consumer_unit.clone())),
    );
    owner.seed(&owner_key(&owner_unit, "api"), ORIGINAL);
    consumer.seed("indexer_key", ORIGINAL);
    contract::account::register_provider(owner.clone());
    contract::account::register_provider(consumer.clone());

    let main = account(&owner_unit, "api", owner.name());
    store::insert(&conn, &main).unwrap();
    store::insert(&conn, &account(&consumer_unit, "admin", consumer.name())).unwrap();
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
        self.consumer.value("indexer_key")
    }

    async fn stored(&self) -> String {
        crate::secrets::get_secret(SECRET)
            .await
            .unwrap()
            .1
            .expose_secret()
            .clone()
    }

    fn generated(&self) -> String {
        self.owner.live.lock().unwrap().attempted[0].clone()
    }
}

#[tokio::test]
async fn rotate_stores_applies_to_owner_and_consumers_then_verifies() {
    let f = fixture("happy");
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(&f.account, false).await.unwrap();
        assert_eq!(report.status, RotateStatus::Rotated, "{report:?}");
        let stored = f.stored().await;
        assert_ne!(stored, ORIGINAL);
        assert!(stored.chars().count() >= 32);
        assert_eq!(f.owner_value().as_deref(), Some(stored.as_str()));
        assert_eq!(f.consumer_value().as_deref(), Some(stored.as_str()));
        assert_eq!(report.targets.len(), 2);
        assert_eq!(report.targets[1].holder, Holder::Consumer);
        assert!(report.targets.iter().all(|t| t.applied && t.verified));
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            !json.contains(&stored) && !json.contains(ORIGINAL),
            "{json}"
        );
    })
    .await;
}

#[tokio::test]
async fn dry_run_lists_targets_and_changes_nothing() {
    let f = fixture("dry");
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(&f.account, true).await.unwrap();
        assert_eq!(report.status, RotateStatus::Planned);
        assert_eq!(report.targets.len(), 2);
        assert_eq!(report.targets[1].setting.as_deref(), Some("indexer_key"));
        assert_eq!(f.stored().await, ORIGINAL);
        assert_eq!(f.owner_value().as_deref(), Some(ORIGINAL));
        assert!(f.owner.live.lock().unwrap().attempted.is_empty());
    })
    .await;
}

#[tokio::test]
async fn owner_apply_failure_restores_the_stored_value() {
    let f = fixture("owner-fail");
    f.owner.faults.lock().unwrap().owner_apply = true;
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(&f.account, false).await.unwrap();
        assert_eq!(report.status, RotateStatus::RolledBack, "{report:?}");
        assert_eq!(
            report.failure.as_ref().unwrap().step,
            RotateStep::ApplyOwner
        );
        assert_eq!(report.vault_restored, Some(true));
        assert_eq!(f.stored().await, ORIGINAL);
        assert_eq!(f.owner_value().as_deref(), Some(ORIGINAL));
        assert_eq!(f.consumer_value().as_deref(), Some(ORIGINAL));
        assert!(f.consumer.live.lock().unwrap().attempted.is_empty());
    })
    .await;
}

#[tokio::test]
async fn consumer_failure_rolls_back_owner_consumer_and_stored_value() {
    let f = fixture("consumer-fail");
    f.consumer.faults.lock().unwrap().consumer_apply = true;
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(&f.account, false).await.unwrap();
        assert_eq!(report.status, RotateStatus::RolledBack, "{report:?}");
        let failure = report.failure.as_ref().unwrap();
        assert_eq!(failure.step, RotateStep::ApplyConsumer);
        assert_eq!(failure.unit_id.as_ref(), Some(&report.targets[1].unit_id));
        assert_eq!(report.targets[0].rolled_back, Some(true));
        assert_eq!(report.targets[1].rolled_back, Some(true));
        assert_eq!(report.vault_restored, Some(true));
        assert_eq!(f.stored().await, ORIGINAL);
        assert_eq!(f.owner_value().as_deref(), Some(ORIGINAL));
        assert_eq!(f.consumer_value().as_deref(), Some(ORIGINAL));
    })
    .await;
}

#[tokio::test]
async fn verify_reports_a_consumer_holding_a_stale_value_as_drift() {
    let f = fixture("drift");
    f.consumer.seed("indexer_key", "stale-credential-value");
    db::with_db_path(f.path.clone(), async {
        let report = rotate::verify(&f.account).await.unwrap();
        assert!(!report.in_sync);
        assert_eq!(report.targets[0].matches, Some(true));
        assert_eq!(report.targets[1].matches, Some(false));
        assert_eq!(report.targets[1].holder, Holder::Consumer);
    })
    .await;
}

#[tokio::test]
async fn a_provider_error_never_carries_the_value_into_the_report() {
    let f = fixture("scrub");
    {
        let mut faults = f.owner.faults.lock().unwrap();
        faults.owner_apply = true;
        faults.echo_value_in_error = true;
    }
    db::with_db_path(f.path.clone(), async {
        let report = rotate::rotate(&f.account, false).await.unwrap();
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
}

#[tokio::test]
async fn a_holder_without_an_account_on_its_unit_blocks_rotation() {
    let f = fixture("unauthorized");
    db::with_db_path(f.path.clone(), async {
        db::pool::Db::process()
            .write(|c| {
                c.execute("DELETE FROM accounts WHERE name = 'admin'", [])?;
                Ok(())
            })
            .unwrap();
        let err = rotate::rotate(&f.account, false).await.unwrap_err();
        assert!(
            err.to_string().contains("has no account on that unit"),
            "{err}"
        );
        assert_eq!(f.stored().await, ORIGINAL);
    })
    .await;
}

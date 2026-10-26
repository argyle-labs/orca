#![allow(clippy::disallowed_types)]

use std::sync::{Arc, LazyLock, RwLock};

use anyhow::Result;
#[cfg(feature = "in-process")]
use anyhow::anyhow;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;

use crate::BoxFuture;

#[derive(
    Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub struct ItemId {
    pub unit: Id,
    pub key: String,
}

impl ItemId {
    pub fn new(unit: Id, kind: &str, name: &str) -> std::result::Result<Self, String> {
        format!("{unit}:{kind}/{name}").parse()
    }

    pub fn kind(&self) -> &str {
        self.key.split_once('/').map_or("", |(k, _)| k)
    }

    pub fn name(&self) -> &str {
        self.key.split_once('/').map_or("", |(_, n)| n)
    }
}

impl std::fmt::Display for ItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.unit, self.key)
    }
}

impl std::str::FromStr for ItemId {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let (unit, key) = s
            .split_once(':')
            .ok_or_else(|| format!("item id `{s}` must be `<unit-uuid>:<kind>/<name>`"))?;
        let unit: Id = unit.parse().map_err(|e| format!("item id `{s}`: {e}"))?;
        match key.split_once('/') {
            Some((kind, name))
                if !kind.is_empty()
                    && !name.is_empty()
                    && !key.chars().any(|c| c.is_control() || c.is_whitespace()) =>
            {
                Ok(ItemId {
                    unit,
                    key: key.to_string(),
                })
            }
            _ => Err(format!("item id `{s}` must be `<unit-uuid>:<kind>/<name>`")),
        }
    }
}

impl TryFrom<String> for ItemId {
    type Error = String;

    fn try_from(s: String) -> std::result::Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<ItemId> for String {
    fn from(id: ItemId) -> Self {
        id.to_string()
    }
}

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default,
)]
#[serde(rename_all = "camelCase")]
pub enum Risk {
    #[default]
    Low,
    Reboot,
    Kernel,
    Gateway,
    Major,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum Granularity {
    #[default]
    Single,
    Bundle(String),
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateItem {
    pub id: ItemId,
    pub kind: String,
    pub name: String,
    pub current: String,
    pub latest: String,
    #[serde(default)]
    pub risk: Risk,
    #[serde(default)]
    pub needs_reboot: bool,
    #[serde(default)]
    pub granularity: Granularity,
    #[serde(default)]
    pub requires: Vec<ItemId>,
    #[serde(default)]
    pub locked: bool,
}

impl UpdateItem {
    pub fn outdated(&self) -> bool {
        self.current != self.latest
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub unit_id: Id,
    pub items: Vec<UpdateItem>,
    pub checked_at: i64,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Selection {
    Items(Vec<ItemId>),
    Unit(Id),
    Outdated,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub requested: Vec<ItemId>,
    pub closure: Vec<ItemId>,
    pub plan_hash: String,
    pub check_seq: u64,
}

/// SHA-256 over the closure's ids and target versions, independent of input
/// order and duplicates. Any change to membership or to a `latest` changes it.
pub fn plan_hash(closure: &[UpdateItem]) -> String {
    let mut lines: Vec<String> = closure
        .iter()
        .map(|i| format!("{}\0{}\n", i.id, i.latest))
        .collect();
    lines.sort();
    lines.dedup();
    utils::hash::sha256_hex(lines.concat().as_bytes())
}

impl Plan {
    pub fn new(requested: Vec<ItemId>, closure: &[UpdateItem], check_seq: u64) -> Self {
        let mut ids: Vec<ItemId> = closure.iter().map(|i| i.id.clone()).collect();
        ids.sort();
        ids.dedup();
        Plan {
            requested,
            closure: ids,
            plan_hash: plan_hash(closure),
            check_seq,
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum BackupPolicy {
    #[default]
    Required,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ApplyOpts {
    #[serde(default)]
    pub allow_reboot: bool,
    #[serde(default)]
    pub backup: BackupPolicy,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ItemOutcome {
    Applied,
    Skipped(String),
    Failed(String),
    NotAttempted,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ItemResult {
    pub id: ItemId,
    pub outcome: ItemOutcome,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReport {
    pub items: Vec<ItemResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_ref: Option<String>,
    #[serde(default)]
    pub needs_reboot: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_record: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Lock {
    pub item_id: ItemId,
    pub locked_to: String,
    pub reason: String,
    pub by: String,
    pub at: i64,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CheckRequest {
    pub unit_id: Id,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlanRequest {
    pub unit_id: Id,
    pub items: Vec<ItemId>,
    #[serde(default)]
    pub check_seq: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ApplyRequest {
    pub unit_id: Id,
    pub items: Vec<ItemId>,
    #[serde(default)]
    pub opts: ApplyOpts,
}

pub trait UpdateProvider: Send + Sync {
    fn name(&self) -> &str;

    fn kinds(&self) -> Vec<String>;

    fn handles(&self, kind: &str) -> bool {
        self.kinds().iter().any(|k| k == kind)
    }

    fn check(&self, request: CheckRequest) -> BoxFuture<'_, Result<UpdateStatus>>;

    fn plan(&self, request: PlanRequest) -> BoxFuture<'_, Result<Plan>>;

    fn apply(&self, request: ApplyRequest) -> BoxFuture<'_, Result<UpdateReport>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn UpdateProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

/// Re-registering the same `name()` replaces the existing entry (plugin
/// reload). The plugin loader binds an `update` backend name to its plugin
/// id, so a different plugin cannot take over an existing name through it.
pub fn register_provider(provider: Arc<dyn UpdateProvider>) {
    let mut g = GLOBAL.write().expect("update registry poisoned");
    let name = provider.name().to_string();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        tracing::warn!(provider = %name, "update provider re-registered; replacing");
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn UpdateProvider>> {
    GLOBAL.read().expect("update registry poisoned").clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().expect("update registry poisoned");
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            serde_json::Value,
            Option<crate::invocation_scope::BackendCall>,
        ) -> std::result::Result<serde_json::Value, serde_json::Value>
        + Send
        + Sync
        + 'static,
>;

pub const KINDS_OP: &str = "kinds";
pub const CHECK_OP: &str = "check";
pub const PLAN_OP: &str = "plan";
pub const APPLY_OP: &str = "apply";

pub async fn dispatch_op(
    provider: &dyn UpdateProvider,
    op: &str,
    args: serde_json::Value,
) -> std::result::Result<serde_json::Value, serde_json::Value> {
    fn err(msg: impl Into<String>) -> serde_json::Value {
        serde_json::Value::String(msg.into())
    }
    fn decode<T: serde::de::DeserializeOwned>(
        op: &str,
        args: serde_json::Value,
    ) -> std::result::Result<T, serde_json::Value> {
        serde_json::from_value(args).map_err(|e| err(format!("decode {op} args: {e}")))
    }
    fn encode<T: Serialize>(
        out: Result<T>,
    ) -> std::result::Result<serde_json::Value, serde_json::Value> {
        let out = out.map_err(|e| err(format!("{e:#}")))?;
        serde_json::to_value(&out).map_err(|e| err(e.to_string()))
    }
    match op {
        KINDS_OP => encode(Ok(provider.kinds())),
        CHECK_OP => encode(provider.check(decode(op, args)?).await),
        PLAN_OP => encode(provider.plan(decode(op, args)?).await),
        APPLY_OP => encode(provider.apply(decode(op, args)?).await),
        other => Err(err(format!("unknown update op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    let kinds_value = invoke(KINDS_OP, serde_json::json!({}), None).map_err(|e| {
        anyhow!(
            "update '{name}' kinds failed: {}",
            crate::render_invoke_error(&e)
        )
    })?;
    let kinds: Vec<String> = serde_json::from_value(kinds_value)
        .map_err(|e| anyhow!("update '{name}' kinds returned invalid JSON: {e}"))?;
    register_provider(Arc::new(UpdateProxy {
        name,
        kinds,
        invoke,
    }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct UpdateProxy {
    name: String,
    kinds: Vec<String>,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl UpdateProxy {
    fn call<Req, Resp>(&self, op: &'static str, request: Req) -> BoxFuture<'_, Result<Resp>>
    where
        Req: Serialize + Send + 'static,
        Resp: serde::de::DeserializeOwned + Send + 'static,
    {
        let invoke = self.invoke.clone();
        let name = self.name.clone();
        Box::pin(async move {
            let args = serde_json::to_value(&request)?;
            let call = crate::invocation_scope::capture("update", &name);
            let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow!("update '{name}' {op} task panicked: {e}"))?
                .map_err(|e| {
                    anyhow!(
                        "update '{name}' {op} failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow!("update '{name}' {op} returned invalid JSON: {e}"))
        })
    }
}

#[cfg(feature = "in-process")]
impl UpdateProvider for UpdateProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn kinds(&self) -> Vec<String> {
        self.kinds.clone()
    }

    fn check(&self, request: CheckRequest) -> BoxFuture<'_, Result<UpdateStatus>> {
        self.call(CHECK_OP, request)
    }

    fn plan(&self, request: PlanRequest) -> BoxFuture<'_, Result<Plan>> {
        self.call(PLAN_OP, request)
    }

    fn apply(&self, request: ApplyRequest) -> BoxFuture<'_, Result<UpdateReport>> {
        self.call(APPLY_OP, request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(unit: &Id, key: &str, latest: &str) -> UpdateItem {
        let id: ItemId = format!("{unit}:{key}").parse().unwrap();
        UpdateItem {
            kind: id.kind().to_string(),
            name: id.name().to_string(),
            id,
            current: "1".into(),
            latest: latest.into(),
            risk: Risk::Low,
            needs_reboot: false,
            granularity: Granularity::Single,
            requires: vec![],
            locked: false,
        }
    }

    struct Fake;

    impl UpdateProvider for Fake {
        fn name(&self) -> &str {
            "update-contract-fake"
        }
        fn kinds(&self) -> Vec<String> {
            vec!["apt".into()]
        }
        fn check(&self, request: CheckRequest) -> BoxFuture<'_, Result<UpdateStatus>> {
            Box::pin(async move {
                Ok(UpdateStatus {
                    items: vec![item(&request.unit_id, "apt/openssl", "2")],
                    unit_id: request.unit_id,
                    checked_at: 7,
                })
            })
        }
        fn plan(&self, request: PlanRequest) -> BoxFuture<'_, Result<Plan>> {
            Box::pin(async move {
                let closure: Vec<UpdateItem> = request
                    .items
                    .iter()
                    .map(|i| item(&i.unit, &i.key, "2"))
                    .collect();
                Ok(Plan::new(request.items, &closure, request.check_seq))
            })
        }
        fn apply(&self, request: ApplyRequest) -> BoxFuture<'_, Result<UpdateReport>> {
            Box::pin(async move {
                Ok(UpdateReport {
                    items: request
                        .items
                        .into_iter()
                        .map(|id| ItemResult {
                            id,
                            outcome: if request.opts.allow_reboot {
                                ItemOutcome::Applied
                            } else {
                                ItemOutcome::Skipped("reboot".into())
                            },
                        })
                        .collect(),
                    ..Default::default()
                })
            })
        }
    }

    #[test]
    fn item_id_round_trips_and_rejects_malformed() {
        let unit = utils::id::new();
        let text = format!("{unit}:apt/openssl");
        let id: ItemId = text.parse().unwrap();
        assert_eq!(id.to_string(), text);
        assert_eq!((id.kind(), id.name()), ("apt", "openssl"));
        let json = serde_json::to_value(&id).unwrap();
        assert_eq!(json, serde_json::Value::String(text.clone()));
        assert_eq!(serde_json::from_value::<ItemId>(json).unwrap(), id);
        let tagged: ItemId = format!("{unit}:image/web:latest").parse().unwrap();
        assert_eq!(tagged.name(), "web:latest");
        assert_eq!(ItemId::new(unit.clone(), "apt", "openssl").unwrap(), id);
        for bad in [
            "openssl".to_string(),
            "mimir:apt/openssl".to_string(),
            format!("{unit}:openssl"),
            format!("{unit}:/openssl"),
            format!("{unit}:apt/"),
            format!("{unit}:apt/open ssl"),
            format!("{unit}:apt/a\nb"),
        ] {
            assert!(bad.parse::<ItemId>().is_err(), "{bad}");
        }
    }

    #[test]
    fn plan_hash_is_order_and_duplicate_independent_and_version_sensitive() {
        let unit = utils::id::new();
        let a = item(&unit, "apt/a", "2");
        let b = item(&unit, "apt/b", "3");
        let h = plan_hash(&[a.clone(), b.clone()]);
        assert_eq!(h.len(), 64);
        assert_eq!(h, plan_hash(&[b.clone(), a.clone()]));
        assert_eq!(h, plan_hash(&[a.clone(), b.clone(), a.clone()]));
        assert_ne!(h, plan_hash(std::slice::from_ref(&a)));
        assert_ne!(h, plan_hash(&[a.clone(), item(&unit, "apt/b", "4")]));
        let plan = Plan::new(vec![a.id.clone()], &[b.clone(), a.clone()], 5);
        assert_eq!(plan.plan_hash, h);
        assert_eq!(plan.closure, vec![a.id, b.id]);
        assert_eq!(plan.check_seq, 5);
    }

    #[test]
    fn types_serialize_camel_case_and_apply_defaults() {
        let unit = utils::id::new();
        let mut it = item(&unit, "fw/base", "2");
        it.granularity = Granularity::Bundle("base".into());
        it.risk = Risk::Gateway;
        let v = serde_json::to_value(&it).unwrap();
        assert_eq!(v["needsReboot"], false);
        assert_eq!(v["granularity"], serde_json::json!({ "bundle": "base" }));
        assert_eq!(v["risk"], "gateway");
        assert_eq!(serde_json::from_value::<UpdateItem>(v).unwrap(), it);
        assert!(it.outdated());
        assert!(Risk::Low < Risk::Reboot && Risk::Gateway < Risk::Major);

        let opts: ApplyOpts = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(!opts.allow_reboot);
        assert_eq!(opts.backup, BackupPolicy::Required);

        for sel in [
            Selection::Items(vec![it.id.clone()]),
            Selection::Unit(unit.clone()),
            Selection::Outdated,
        ] {
            let back: Selection =
                serde_json::from_value(serde_json::to_value(&sel).unwrap()).unwrap();
            assert_eq!(back, sel);
        }

        for outcome in [
            ItemOutcome::Applied,
            ItemOutcome::Skipped("locked".into()),
            ItemOutcome::Failed("boom".into()),
            ItemOutcome::NotAttempted,
        ] {
            let back: ItemOutcome =
                serde_json::from_value(serde_json::to_value(&outcome).unwrap()).unwrap();
            assert_eq!(back, outcome);
        }

        let lock = Lock {
            item_id: it.id.clone(),
            locked_to: "sha256:abc".into(),
            reason: "pin".into(),
            by: "admin".into(),
            at: 9,
        };
        let v = serde_json::to_value(&lock).unwrap();
        assert_eq!(v["lockedTo"], "sha256:abc");
        assert_eq!(serde_json::from_value::<Lock>(v).unwrap(), lock);

        let status = UpdateStatus {
            unit_id: unit,
            items: vec![it],
            checked_at: 1,
        };
        let v = serde_json::to_value(&status).unwrap();
        assert_eq!(v["checkedAt"], 1);
        assert_eq!(serde_json::from_value::<UpdateStatus>(v).unwrap(), status);

        let report = UpdateReport::default();
        let v = serde_json::to_value(&report).unwrap();
        assert!(v.get("backupRef").is_none() && v.get("runRecord").is_none());
        assert_eq!(v["needsReboot"], false);
    }

    #[tokio::test]
    async fn dispatch_op_round_trips_every_op_and_rejects_bad_input() {
        let unit = utils::id::new();
        let kinds = dispatch_op(&Fake, KINDS_OP, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(kinds, serde_json::json!(["apt"]));

        let out = dispatch_op(&Fake, CHECK_OP, serde_json::json!({ "unitId": unit }))
            .await
            .unwrap();
        let s: UpdateStatus = serde_json::from_value(out).unwrap();
        assert_eq!(s.items[0].id.to_string(), format!("{unit}:apt/openssl"));

        let out = dispatch_op(
            &Fake,
            PLAN_OP,
            serde_json::json!({ "unitId": unit, "items": [format!("{unit}:apt/a")], "checkSeq": 3 }),
        )
        .await
        .unwrap();
        let p: Plan = serde_json::from_value(out).unwrap();
        assert_eq!(p.check_seq, 3);
        assert_eq!(p.closure.len(), 1);

        let out = dispatch_op(
            &Fake,
            APPLY_OP,
            serde_json::json!({ "unitId": unit, "items": [format!("{unit}:apt/a")] }),
        )
        .await
        .unwrap();
        let r: UpdateReport = serde_json::from_value(out).unwrap();
        assert_eq!(
            r.items[0].outcome,
            ItemOutcome::Skipped("reboot".to_string())
        );

        assert!(
            dispatch_op(&Fake, CHECK_OP, serde_json::json!({ "unitId": "mimir" }))
                .await
                .is_err()
        );
        assert!(
            dispatch_op(
                &Fake,
                APPLY_OP,
                serde_json::json!({ "unitId": unit, "items": ["bad"] })
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_op(&Fake, "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn registry_replaces_by_name_and_deregisters() {
        register_provider(Arc::new(Fake));
        register_provider(Arc::new(Fake));
        assert_eq!(
            providers()
                .iter()
                .filter(|p| p.name() == "update-contract-fake")
                .count(),
            1
        );
        assert!(Fake.handles("apt") && !Fake.handles("apk"));
        assert!(deregister_provider("update-contract-fake"));
        assert!(!deregister_provider("update-contract-fake"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_dispatches_through_the_invoke_thunk() {
        let unit = utils::id::new();
        let seen = Arc::new(RwLock::new(Vec::<String>::new()));
        let log = seen.clone();
        let thunk: InvokeThunk = Arc::new(move |op, args, _| {
            log.write().unwrap().push(op.to_string());
            let fut = dispatch_op(&Fake, op, args);
            std::thread::scope(|s| {
                s.spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .build()
                        .unwrap()
                        .block_on(fut)
                })
                .join()
                .unwrap()
            })
        });
        register_from_def("update-contract-proxy".into(), thunk).unwrap();
        let p = providers()
            .into_iter()
            .find(|p| p.name() == "update-contract-proxy")
            .unwrap();
        assert!(p.handles("apt") && !p.handles("image"));
        let s = p
            .check(CheckRequest {
                unit_id: unit.clone(),
            })
            .await
            .unwrap();
        assert_eq!(s.checked_at, 7);
        let plan = p
            .plan(PlanRequest {
                unit_id: unit.clone(),
                items: vec![format!("{unit}:apt/a").parse().unwrap()],
                check_seq: 2,
            })
            .await
            .unwrap();
        assert_eq!(plan.check_seq, 2);
        let rep = p
            .apply(ApplyRequest {
                unit_id: unit.clone(),
                items: vec![format!("{unit}:apt/a").parse().unwrap()],
                opts: ApplyOpts {
                    allow_reboot: true,
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert_eq!(rep.items[0].outcome, ItemOutcome::Applied);
        assert_eq!(
            *seen.read().unwrap(),
            vec!["kinds", "check", "plan", "apply"]
        );
        assert!(deregister_provider("update-contract-proxy"));
    }
}

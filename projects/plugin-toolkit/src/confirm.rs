//! Two-phase confirm for mutating tools that own their dry run.
//!
//! A dry run returns the exact items an execute would touch. The execute call
//! echoes back what the operator confirmed, and [`run`] re-plans before
//! applying so nothing absent from the fresh plan is ever acted on:
//!
//! - [`Confirm::Items`]: the caller passes item keys; only keys present in the
//!   fresh plan are applied, the rest come back as [`Outcome::Changed`].
//!   A kept key is applied as freshly planned, even if its action or detail
//!   changed since the dry run.
//! - [`Confirm::WholePlan`]: the caller passes `planFingerprint`; any
//!   difference from the fresh plan applies nothing and returns
//!   [`RunResult::Changed`] with the current plan.
//!
//! Both phases require an admin caller.
//!
//! [`PlanItem`] change fields feed the fingerprint, so they must not carry
//! volatile values (timestamps, ages, live counters); a plan that differs on
//! every call can never be confirmed whole.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authz::require_caller_admin;
use crate::contract::CallerIdentity;
use crate::contract::json_any::JsonAny;
use crate::contract::plan::{ExecutionPlan, PlannedChange};

pub const FINGERPRINT_VERSION: &str = "v1:";
pub const FINGERPRINT_PATTERN: &str = "^v1:[0-9a-f]{64}$";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Items,
    WholePlan,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlanItem {
    key: String,
    #[serde(flatten)]
    change: PlannedChange,
}

impl PlanItem {
    pub fn new(key: impl Into<String>, mut change: PlannedChange) -> Self {
        // `key` is flattened alongside `change`; a second one would serialize twice.
        change.key = None;
        Self {
            key: key.into(),
            change,
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn change(&self) -> &PlannedChange {
        &self.change
    }
}

/// A fresh plan. `basis` is state the items alone do not show but an apply
/// depends on (e.g. the current content being replaced).
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub summary: String,
    pub items: Vec<PlanItem>,
    pub basis: String,
    /// Set when nothing may apply yet; shown by the dry run, refused by execute.
    pub blocked: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmArgs {
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = FINGERPRINT_PATTERN))]
    pub plan_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "outcome")]
pub enum Outcome {
    Applied {
        key: String,
    },
    NotDone {
        key: String,
        reason: String,
    },
    /// Confirmed but no longer in the fresh plan; not acted on.
    Changed {
        key: String,
    },
}

impl Outcome {
    fn key(&self) -> &str {
        match self {
            Outcome::Applied { key } | Outcome::NotDone { key, .. } | Outcome::Changed { key } => {
                key
            }
        }
    }
}

#[derive(Debug)]
pub enum RunResult {
    Plan(ExecutionPlan),
    Executed(Vec<Outcome>),
    /// Whole-plan fingerprint no longer matches; nothing was applied.
    Changed {
        fingerprint: String,
        current: ExecutionPlan,
    },
}

#[async_trait::async_trait]
pub trait TwoPhase: Send + Sync {
    const TOOL: &'static str;
    const MODE: Confirm;

    async fn plan(&self) -> Result<Plan>;

    /// Apply `items`, all drawn from a plan made in this same call, returning
    /// exactly one outcome per item.
    ///
    /// The re-plan narrows the window since the dry run but does not close it;
    /// implementers that can compare-and-swap against the plan's `basis` should.
    async fn apply(&self, items: &[PlanItem]) -> Result<Vec<Outcome>>;
}

pub fn fingerprint(tool: &str, items: &[PlanItem], basis: &str) -> String {
    fn field(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }
    let mut buf = Vec::new();
    field(&mut buf, tool);
    buf.extend_from_slice(&(items.len() as u64).to_le_bytes());
    for item in items {
        field(&mut buf, &item.key);
        field(&mut buf, &item.change.target);
        field(&mut buf, &item.change.action);
        // Tagged so `None` and `Some("")` differ.
        match &item.change.detail {
            None => buf.push(0),
            Some(d) => {
                buf.push(1);
                field(&mut buf, d);
            }
        }
    }
    field(&mut buf, basis);
    format!("{FINGERPRINT_VERSION}{}", utils::hash::sha256_hex(&buf))
}

/// An execute must echo the plan it confirms; an empty confirmation is only
/// accepted when there is nothing to do.
pub fn require_confirmed(tool: &str, confirmed: &[String], current: &[PlanItem]) -> Result<()> {
    if confirmed.is_empty() && !current.is_empty() {
        bail!(
            "{tool}: execute needs the items from the dry run; re-run with `dryRun` and pass its items"
        );
    }
    Ok(())
}

/// `(act_on, changed)`: confirmed keys still in `current`, in confirmed order
/// and deduplicated, and those that are not.
pub fn intersect(confirmed: &[String], current: &[PlanItem]) -> (Vec<PlanItem>, Vec<String>) {
    let now: BTreeMap<&str, &PlanItem> = current.iter().map(|i| (i.key.as_str(), i)).collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut act = Vec::new();
    let mut changed = Vec::new();
    for key in confirmed {
        if !seen.insert(key.as_str()) {
            continue;
        }
        match now.get(key.as_str()) {
            Some(item) => act.push((*item).clone()),
            None => changed.push(key.clone()),
        }
    }
    (act, changed)
}

fn render<T: TwoPhase>(plan: Plan, inputs: JsonAny) -> (String, ExecutionPlan) {
    let tool = T::TOOL;
    let fp = fingerprint(tool, &plan.items, &plan.basis);
    let changes = plan
        .items
        .into_iter()
        .map(|i| PlannedChange {
            key: Some(i.key),
            ..i.change
        })
        .collect();
    let mut out = ExecutionPlan::generic(tool, inputs).detailed(plan.summary, changes);
    out.blocked = plan.blocked;
    if out.blocked.is_some() {
        out.how_to_execute.clear();
        return (fp, out);
    }
    out = out.with_fingerprint(fp.clone());
    out.how_to_execute = match T::MODE {
        Confirm::Items => format!(
            "re-invoke {tool} without `dryRun`, with `items` set to the change keys to apply"
        ),
        Confirm::WholePlan => {
            format!("re-invoke {tool} without `dryRun`, with `planFingerprint` set to this plan's")
        }
    };
    (fp, out)
}

async fn fresh_plan<T: TwoPhase>(op: &T) -> Result<Plan> {
    let plan = op.plan().await?;
    let mut seen = std::collections::BTreeSet::new();
    if let Some(dup) = plan.items.iter().find(|i| !seen.insert(i.key.as_str())) {
        bail!("{}: plan has duplicate key `{}`", T::TOOL, dup.key);
    }
    Ok(plan)
}

async fn apply<T: TwoPhase>(op: &T, items: &[PlanItem]) -> Result<Vec<Outcome>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let mut reported: BTreeMap<String, Outcome> = BTreeMap::new();
    for outcome in op.apply(items).await? {
        if !items.iter().any(|i| i.key == outcome.key()) {
            tracing::warn!(
                tool = T::TOOL,
                key = outcome.key(),
                "dropping outcome for unplanned key"
            );
            continue;
        }
        reported.entry(outcome.key().to_string()).or_insert(outcome);
    }
    Ok(items
        .iter()
        .map(|i| {
            reported.remove(&i.key).unwrap_or_else(|| Outcome::NotDone {
                key: i.key.clone(),
                reason: "no outcome reported".into(),
            })
        })
        .collect())
}

pub async fn run<T: TwoPhase>(
    op: &T,
    caller: Option<&CallerIdentity>,
    args: &ConfirmArgs,
    inputs: JsonAny,
) -> Result<RunResult> {
    let tool = T::TOOL;
    if args.dry_run {
        require_caller_admin(&format!("{tool}: dry run"), caller)?;
        if !args.items.is_empty() || args.plan_fingerprint.is_some() {
            bail!("{tool}: a dry run takes neither `items` nor `planFingerprint`");
        }
        let plan = fresh_plan(op).await?;
        return Ok(RunResult::Plan(render::<T>(plan, inputs).1));
    }
    require_caller_admin(&format!("{tool}: execute"), caller)?;
    match T::MODE {
        Confirm::Items if args.plan_fingerprint.is_some() => {
            bail!("{tool}: confirms by `items`, not `planFingerprint`")
        }
        Confirm::WholePlan if !args.items.is_empty() => {
            bail!("{tool}: confirms by `planFingerprint`, not `items`")
        }
        _ => {}
    }
    let plan = fresh_plan(op).await?;
    if let Some(reason) = &plan.blocked {
        bail!("{tool}: blocked: {reason}; nothing was applied");
    }
    match T::MODE {
        Confirm::Items => {
            require_confirmed(tool, &args.items, &plan.items)?;
            let (act, changed) = intersect(&args.items, &plan.items);
            let changed: std::collections::BTreeSet<String> = changed.into_iter().collect();
            let mut applied = apply(op, &act).await?.into_iter();
            let mut seen = std::collections::BTreeSet::new();
            let outcomes = args
                .items
                .iter()
                .filter(|key| seen.insert(key.as_str()))
                .filter_map(|key| {
                    if changed.contains(key) {
                        Some(Outcome::Changed { key: key.clone() })
                    } else {
                        applied.next()
                    }
                })
                .collect();
            Ok(RunResult::Executed(outcomes))
        }
        Confirm::WholePlan => {
            let Some(confirmed) = args.plan_fingerprint.as_deref() else {
                bail!(
                    "{tool}: execute needs `planFingerprint` from the dry run; re-run with `dryRun` and pass it"
                );
            };
            if confirmed != fingerprint(tool, &plan.items, &plan.basis) {
                let (fingerprint, current) = render::<T>(plan, inputs);
                return Ok(RunResult::Changed {
                    fingerprint,
                    current,
                });
            }
            apply(op, &plan.items).await.map(RunResult::Executed)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn item(key: &str, target: &str, action: &str, detail: Option<&str>) -> PlanItem {
        let mut c = PlannedChange::new(target, action);
        c.detail = detail.map(str::to_string);
        PlanItem::new(key, c)
    }

    fn caller(role: &str) -> CallerIdentity {
        CallerIdentity {
            user_id: "u".into(),
            username: "op".into(),
            role: role.into(),
            can_mutate: true,
        }
    }

    struct Op<const WHOLE: bool> {
        plan: Mutex<Plan>,
        applied: Mutex<Vec<Vec<String>>>,
        report: Mutex<Option<Vec<Outcome>>>,
    }

    impl<const WHOLE: bool> Op<WHOLE> {
        fn new(items: Vec<PlanItem>) -> Self {
            Self {
                plan: Mutex::new(Plan {
                    summary: "s".into(),
                    items,
                    basis: "b".into(),
                    blocked: None,
                }),
                applied: Mutex::new(Vec::new()),
                report: Mutex::new(None),
            }
        }
        fn applied(&self) -> Vec<Vec<String>> {
            self.applied.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl<const WHOLE: bool> TwoPhase for Op<WHOLE> {
        const TOOL: &'static str = "t.sync";
        const MODE: Confirm = if WHOLE {
            Confirm::WholePlan
        } else {
            Confirm::Items
        };
        async fn plan(&self) -> Result<Plan> {
            Ok(self.plan.lock().unwrap().clone())
        }
        async fn apply(&self, items: &[PlanItem]) -> Result<Vec<Outcome>> {
            let keys: Vec<String> = items.iter().map(|i| i.key.clone()).collect();
            self.applied.lock().unwrap().push(keys.clone());
            if let Some(report) = self.report.lock().unwrap().clone() {
                return Ok(report);
            }
            Ok(keys
                .into_iter()
                .map(|key| Outcome::Applied { key })
                .collect())
        }
    }

    fn two() -> Vec<PlanItem> {
        vec![
            item("a", "ta", "create", None),
            item("b", "tb", "delete", Some("d")),
        ]
    }

    fn admin() -> CallerIdentity {
        caller("admin")
    }

    async fn dry<const W: bool>(op: &Op<W>) -> ExecutionPlan {
        let args = ConfirmArgs {
            dry_run: true,
            ..Default::default()
        };
        match run(op, Some(&admin()), &args, JsonAny::default())
            .await
            .unwrap()
        {
            RunResult::Plan(p) => {
                assert!(p.detailed);
                assert_eq!(p.changes.len(), op.plan.lock().unwrap().items.len());
                p
            }
            _ => panic!("dry run executed"),
        }
    }

    async fn dry_fp<const W: bool>(op: &Op<W>) -> String {
        dry(op).await.plan_fingerprint.unwrap()
    }

    async fn exec<const W: bool>(op: &Op<W>, args: ConfirmArgs) -> Result<RunResult> {
        run(op, Some(&admin()), &args, JsonAny::default()).await
    }

    #[test]
    fn fingerprint_is_deterministic_and_well_formed() {
        let a = fingerprint("t", &two(), "b");
        assert_eq!(a, fingerprint("t", &two(), "b"));
        assert!(a.starts_with("v1:"));
        assert_eq!(a.len(), 3 + 64);
        assert!(a[3..].chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    }

    #[test]
    fn fingerprint_is_sensitive_to_every_field_and_order() {
        let base = fingerprint("t", &two(), "b");
        let mut variants = vec![
            fingerprint("u", &two(), "b"),
            fingerprint("t", &two(), "c"),
            fingerprint("t", &two()[..1], "b"),
        ];
        for edit in 0..5 {
            let mut items = two();
            let c = &mut items[1];
            match edit {
                0 => c.key = "x".into(),
                1 => c.change.target = "x".into(),
                2 => c.change.action = "x".into(),
                3 => c.change.detail = Some("x".into()),
                _ => c.change.detail = None,
            }
            variants.push(fingerprint("t", &items, "b"));
        }
        let mut rev = two();
        rev.reverse();
        variants.push(fingerprint("t", &rev, "b"));
        let mut empty_detail = two();
        empty_detail[0].change.detail = Some(String::new());
        variants.push(fingerprint("t", &empty_detail, "b"));
        for v in &variants {
            assert_ne!(v, &base);
        }
    }

    #[test]
    fn fingerprint_length_prefix_prevents_boundary_ambiguity() {
        assert_ne!(
            fingerprint("t", &[item("ab", "c", "x", None)], ""),
            fingerprint("t", &[item("a", "bc", "x", None)], "")
        );
    }

    #[tokio::test]
    async fn non_admin_refused_on_both_phases() {
        let op = Op::<false>::new(two());
        for dry_run in [true, false] {
            let args = ConfirmArgs {
                dry_run,
                items: if dry_run { vec![] } else { vec!["a".into()] },
                plan_fingerprint: None,
            };
            for who in [Some(caller("user")), None] {
                let err = run(&op, who.as_ref(), &args, JsonAny::default())
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains("t.sync"), "{err}");
            }
        }
        assert!(op.applied().is_empty());
    }

    #[tokio::test]
    async fn items_mode_applies_only_confirmed_keys_still_planned() {
        let op = Op::<false>::new(two());
        let args = ConfirmArgs {
            items: vec!["gone".into(), "b".into(), "gone".into(), "a".into()],
            ..Default::default()
        };
        let RunResult::Executed(out) = run(&op, Some(&admin()), &args, JsonAny::default())
            .await
            .unwrap()
        else {
            panic!("expected execute");
        };
        assert_eq!(op.applied(), vec![vec!["b".to_string(), "a".to_string()]]);
        assert_eq!(
            out,
            vec![
                Outcome::Changed { key: "gone".into() },
                Outcome::Applied { key: "b".into() },
                Outcome::Applied { key: "a".into() },
            ]
        );
    }

    #[tokio::test]
    async fn items_mode_refuses_empty_confirmation() {
        let op = Op::<false>::new(two());
        let err = run(
            &op,
            Some(&admin()),
            &ConfirmArgs::default(),
            JsonAny::default(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("items from the dry run"), "{err}");
        assert!(op.applied().is_empty());
    }

    #[tokio::test]
    async fn whole_plan_missing_fingerprint_refused() {
        let op = Op::<true>::new(two());
        let err = run(
            &op,
            Some(&admin()),
            &ConfirmArgs::default(),
            JsonAny::default(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("planFingerprint"), "{err}");
        assert!(op.applied().is_empty());
    }

    #[tokio::test]
    async fn whole_plan_mismatch_refused_with_current_items() {
        let op = Op::<true>::new(two());
        let fp = dry_fp(&op).await;
        op.plan.lock().unwrap().items[0].change.action = "overwrite".into();
        let args = ConfirmArgs {
            plan_fingerprint: Some(fp.clone()),
            ..Default::default()
        };
        let RunResult::Changed {
            fingerprint,
            current,
        } = exec(&op, args).await.unwrap()
        else {
            panic!("expected Changed");
        };
        assert_ne!(fingerprint, fp);
        assert_eq!(
            current.plan_fingerprint.as_deref(),
            Some(fingerprint.as_str())
        );
        assert_eq!(current.changes[0].action, "overwrite");
        assert_eq!(current.changes.len(), 2);
        assert!(op.applied().is_empty());
    }

    #[tokio::test]
    async fn whole_plan_match_applies_all() {
        let op = Op::<true>::new(two());
        let fp = dry_fp(&op).await;
        let args = ConfirmArgs {
            plan_fingerprint: Some(fp),
            ..Default::default()
        };
        let RunResult::Executed(out) = run(&op, Some(&admin()), &args, JsonAny::default())
            .await
            .unwrap()
        else {
            panic!("expected execute");
        };
        assert_eq!(op.applied(), vec![vec!["a".to_string(), "b".to_string()]]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn plan_fingerprint_schema_carries_the_pattern() {
        let schema = serde_json::to_string(&schemars::schema_for!(ConfirmArgs)).unwrap();
        assert!(
            schema.contains(&format!(r#""pattern":"{FINGERPRINT_PATTERN}""#)),
            "{schema}"
        );
    }

    #[tokio::test]
    async fn items_mode_executes_with_keys_read_from_the_dry_run() {
        let op = Op::<false>::new(two());
        let keys: Vec<String> = dry(&op)
            .await
            .changes
            .into_iter()
            .map(|c| c.key.expect("dry run carries keys"))
            .collect();
        let RunResult::Executed(out) = exec(
            &op,
            ConfirmArgs {
                items: keys,
                ..Default::default()
            },
        )
        .await
        .unwrap() else {
            panic!("expected execute");
        };
        assert_eq!(op.applied(), vec![vec!["a".to_string(), "b".to_string()]]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn plan_item_serializes_one_key() {
        let mut c = PlannedChange::new("t", "create");
        c.key = Some("inner".into());
        let json = serde_json::to_string(&PlanItem::new("k", c)).unwrap();
        assert_eq!(json.matches("\"key\"").count(), 1, "{json}");
    }

    #[test]
    fn plan_item_deserialized_key_is_the_outer_one() {
        let item: PlanItem =
            serde_json::from_value(serde_json::json!({"key": "k", "target": "t", "action": "a"}))
                .unwrap();
        assert_eq!(item.key(), "k");
        assert_eq!(item.change().key, None);
        let json = serde_json::to_string(&item).unwrap();
        assert_eq!(json.matches("\"key\"").count(), 1, "{json}");
    }

    #[tokio::test]
    async fn missing_outcome_becomes_not_done() {
        let op = Op::<false>::new(two());
        *op.report.lock().unwrap() = Some(vec![Outcome::Applied { key: "b".into() }]);
        let args = ConfirmArgs {
            items: vec!["a".into(), "b".into()],
            ..Default::default()
        };
        let RunResult::Executed(out) = exec(&op, args).await.unwrap() else {
            panic!("expected execute");
        };
        assert_eq!(
            out,
            vec![
                Outcome::NotDone {
                    key: "a".into(),
                    reason: "no outcome reported".into(),
                },
                Outcome::Applied { key: "b".into() },
            ]
        );
    }

    #[tokio::test]
    async fn outcome_for_unplanned_key_is_dropped() {
        let op = Op::<false>::new(two());
        *op.report.lock().unwrap() = Some(vec![
            Outcome::Applied { key: "zz".into() },
            Outcome::Applied { key: "a".into() },
        ]);
        let args = ConfirmArgs {
            items: vec!["a".into()],
            ..Default::default()
        };
        let RunResult::Executed(out) = exec(&op, args).await.unwrap() else {
            panic!("expected execute");
        };
        assert_eq!(out, vec![Outcome::Applied { key: "a".into() }]);
    }

    #[tokio::test]
    async fn first_duplicate_outcome_wins() {
        let op = Op::<false>::new(two());
        *op.report.lock().unwrap() = Some(vec![
            Outcome::NotDone {
                key: "a".into(),
                reason: "first".into(),
            },
            Outcome::Applied { key: "a".into() },
        ]);
        let args = ConfirmArgs {
            items: vec!["a".into()],
            ..Default::default()
        };
        let RunResult::Executed(out) = exec(&op, args).await.unwrap() else {
            panic!("expected execute");
        };
        assert_eq!(
            out,
            vec![Outcome::NotDone {
                key: "a".into(),
                reason: "first".into(),
            }]
        );
    }

    #[tokio::test]
    async fn blocked_dry_run_has_no_fingerprint_or_hint() {
        let op = Op::<true>::new(two());
        op.plan.lock().unwrap().blocked = Some("busy".into());
        let plan = dry(&op).await;
        assert_eq!(plan.blocked.as_deref(), Some("busy"));
        assert!(plan.plan_fingerprint.is_none());
        assert!(plan.how_to_execute.is_empty(), "{}", plan.how_to_execute);
        let json = serde_json::to_value(&plan).unwrap();
        assert!(json.get("howToExecute").is_none(), "{json}");
    }

    #[tokio::test]
    async fn wrong_mode_args_refused() {
        let fp = Some(fingerprint("t.sync", &two(), "b"));
        let items_op = Op::<false>::new(two());
        let whole_op = Op::<true>::new(two());
        let cases: [(bool, ConfirmArgs); 4] = [
            (
                false,
                ConfirmArgs {
                    items: vec!["a".into()],
                    plan_fingerprint: fp.clone(),
                    ..Default::default()
                },
            ),
            (
                true,
                ConfirmArgs {
                    items: vec!["a".into()],
                    plan_fingerprint: fp.clone(),
                    ..Default::default()
                },
            ),
            (
                false,
                ConfirmArgs {
                    dry_run: true,
                    items: vec!["a".into()],
                    ..Default::default()
                },
            ),
            (
                true,
                ConfirmArgs {
                    dry_run: true,
                    plan_fingerprint: fp.clone(),
                    ..Default::default()
                },
            ),
        ];
        for (whole, args) in cases {
            let res = if whole {
                exec(&whole_op, args).await
            } else {
                exec(&items_op, args).await
            };
            assert!(res.is_err(), "wrong-mode args accepted");
        }
        assert!(items_op.applied().is_empty());
        assert!(whole_op.applied().is_empty());
    }

    #[tokio::test]
    async fn blocked_plan_shown_by_dry_run_and_refused_by_execute() {
        let op = Op::<false>::new(two());
        op.plan.lock().unwrap().blocked = Some("2 unresolved entries".into());
        assert_eq!(
            dry(&op).await.blocked.as_deref(),
            Some("2 unresolved entries")
        );
        let err = exec(
            &op,
            ConfirmArgs {
                items: vec!["a".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("2 unresolved entries"), "{err}");
        assert!(op.applied().is_empty());
    }

    #[tokio::test]
    async fn duplicate_plan_keys_refused() {
        let op = Op::<false>::new(vec![
            item("a", "x", "create", None),
            item("a", "y", "delete", None),
        ]);
        let err = exec(
            &op,
            ConfirmArgs {
                dry_run: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("duplicate key `a`"), "{err}");
        let err = exec(
            &op,
            ConfirmArgs {
                items: vec!["a".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("duplicate key"), "{err}");
        assert!(op.applied().is_empty());
    }

    #[tokio::test]
    async fn empty_plan_executes_nothing_in_both_modes() {
        let items_op = Op::<false>::new(vec![]);
        let RunResult::Executed(out) = exec(&items_op, ConfirmArgs::default()).await.unwrap()
        else {
            panic!("expected execute");
        };
        assert!(out.is_empty());
        assert!(items_op.applied().is_empty());

        let whole_op = Op::<true>::new(vec![]);
        let fp = dry_fp(&whole_op).await;
        let RunResult::Executed(out) = exec(
            &whole_op,
            ConfirmArgs {
                plan_fingerprint: Some(fp),
                ..Default::default()
            },
        )
        .await
        .unwrap() else {
            panic!("expected execute");
        };
        assert!(out.is_empty());
        assert!(whole_op.applied().is_empty());
    }
}

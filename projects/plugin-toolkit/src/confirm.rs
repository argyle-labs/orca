//! Two-phase confirm for mutating tools that own their dry run.
//!
//! A dry run returns the exact items an execute would touch. The execute call
//! echoes back what the operator confirmed, and [`run`] re-plans before
//! applying so nothing absent from the fresh plan is ever acted on:
//!
//! - [`Confirm::Items`]: the caller passes item keys; only keys present in the
//!   fresh plan are applied, the rest come back as [`Outcome::Changed`].
//! - [`Confirm::WholePlan`]: the caller passes `planFingerprint`; any
//!   difference from the fresh plan refuses with [`PlanChanged`].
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
    pub key: String,
    #[serde(flatten)]
    pub change: PlannedChange,
}

impl PlanItem {
    pub fn new(key: impl Into<String>, change: PlannedChange) -> Self {
        Self {
            key: key.into(),
            change,
        }
    }
}

/// A fresh plan. `basis` is state the items alone do not show but an apply
/// depends on (e.g. the current content being replaced).
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub summary: String,
    pub items: Vec<PlanItem>,
    pub basis: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmArgs {
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = "^v1:[0-9a-f]{64}$"))]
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

#[derive(Debug)]
pub enum RunResult {
    Plan(ExecutionPlan),
    Executed(Vec<Outcome>),
}

#[derive(Debug, thiserror::Error)]
#[error(
    "{tool}: the plan changed since the dry run; nothing was applied; review the current plan and confirm its planFingerprint"
)]
pub struct PlanChanged {
    pub tool: String,
    pub fingerprint: String,
    pub current: Vec<PlanItem>,
}

#[async_trait::async_trait]
pub trait TwoPhase: Send + Sync {
    const TOOL: &'static str;
    const MODE: Confirm;

    async fn plan(&self) -> Result<Plan>;

    /// Apply `items`, all drawn from a plan made in this same call.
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

pub async fn run<T: TwoPhase>(
    op: &T,
    caller: Option<&CallerIdentity>,
    args: &ConfirmArgs,
    inputs: JsonAny,
) -> Result<RunResult> {
    let tool = T::TOOL;
    if args.dry_run {
        require_caller_admin(&format!("{tool}: dry run"), caller)?;
        let plan = op.plan().await?;
        let fp = fingerprint(tool, &plan.items, &plan.basis);
        let changes = plan.items.into_iter().map(|i| i.change).collect();
        let mut out = ExecutionPlan::generic(tool, inputs)
            .detailed(plan.summary, changes)
            .with_fingerprint(fp);
        out.how_to_execute = match T::MODE {
            Confirm::Items => format!(
                "re-invoke {tool} without `dryRun`, with `items` set to the item keys to apply"
            ),
            Confirm::WholePlan => format!(
                "re-invoke {tool} without `dryRun`, with `planFingerprint` set to this plan's"
            ),
        };
        return Ok(RunResult::Plan(out));
    }
    require_caller_admin(&format!("{tool}: execute"), caller)?;
    let plan = op.plan().await?;
    match T::MODE {
        Confirm::Items => {
            require_confirmed(tool, &args.items, &plan.items)?;
            let (act, changed) = intersect(&args.items, &plan.items);
            let mut outcomes = if act.is_empty() {
                Vec::new()
            } else {
                op.apply(&act).await?
            };
            outcomes.extend(changed.into_iter().map(|key| Outcome::Changed { key }));
            Ok(RunResult::Executed(outcomes))
        }
        Confirm::WholePlan => {
            let Some(confirmed) = args.plan_fingerprint.as_deref() else {
                bail!(
                    "{tool}: execute needs `planFingerprint` from the dry run; re-run with `dryRun` and pass it"
                );
            };
            let fp = fingerprint(tool, &plan.items, &plan.basis);
            if confirmed != fp {
                return Err(PlanChanged {
                    tool: tool.to_string(),
                    fingerprint: fp,
                    current: plan.items,
                }
                .into());
            }
            if plan.items.is_empty() {
                return Ok(RunResult::Executed(Vec::new()));
            }
            op.apply(&plan.items).await.map(RunResult::Executed)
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
    }

    impl<const WHOLE: bool> Op<WHOLE> {
        fn new(items: Vec<PlanItem>) -> Self {
            Self {
                plan: Mutex::new(Plan {
                    summary: "s".into(),
                    items,
                    basis: "b".into(),
                }),
                applied: Mutex::new(Vec::new()),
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

    async fn dry_fp<const W: bool>(op: &Op<W>) -> String {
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
                p.plan_fingerprint.unwrap()
            }
            RunResult::Executed(_) => panic!("dry run executed"),
        }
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
                items: vec!["a".into()],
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
            items: vec!["b".into(), "gone".into(), "b".into()],
            ..Default::default()
        };
        let RunResult::Executed(out) = run(&op, Some(&admin()), &args, JsonAny::default())
            .await
            .unwrap()
        else {
            panic!("expected execute");
        };
        assert_eq!(op.applied(), vec![vec!["b".to_string()]]);
        assert_eq!(
            out,
            vec![
                Outcome::Applied { key: "b".into() },
                Outcome::Changed { key: "gone".into() },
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
        let err = run(&op, Some(&admin()), &args, JsonAny::default())
            .await
            .unwrap_err();
        let changed = err.downcast_ref::<PlanChanged>().expect("PlanChanged");
        assert_ne!(changed.fingerprint, fp);
        assert_eq!(changed.current[0].change.action, "overwrite");
        assert_eq!(changed.current.len(), 2);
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
            schema.contains(r#""pattern":"^v1:[0-9a-f]{64}$""#),
            "{schema}"
        );
        assert!(FINGERPRINT_PATTERN.starts_with('^'));
    }
}

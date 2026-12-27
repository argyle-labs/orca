use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use contract::plan::{Confirmation, ExecutionPlan, PlannedChange};
use contract::{JsonAny, OrcaError, Risk, ToolCtx};
use derive_tool::orca_tool;
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use crate::args::ActionPlanArgs;
use crate::build::{status, txt, word};
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, ItemKey, PlanChange, PlanConfirmation, PlanGroup,
    PlanView, RefusalView, Status, Tone,
};

const OFFERS_SQL: &str = "CREATE TABLE IF NOT EXISTS view_offers (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    verb TEXT NOT NULL,
    args TEXT NOT NULL,
    offered_at INTEGER NOT NULL,
    UNIQUE (user_id, verb, args)
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: "view_offers", sql: OFFERS_SQL }
}

const OFFERS_PER_PERSON: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct OfferKey {
    user: String,
    verb: String,
    args: String,
}

#[derive(Debug, Clone)]
struct Offer {
    key: OfferKey,
    offered_at: i64,
}

#[derive(Debug, Default)]
struct Offers {
    by_key: HashMap<OfferKey, Uuid>,
    by_id: HashMap<Uuid, Offer>,
}

impl Offers {
    fn forget_oldest_of(&mut self, user: &str) -> Option<Uuid> {
        let oldest = self
            .by_id
            .iter()
            .filter(|(_, o)| o.key.user == user)
            .min_by_key(|(_, o)| o.offered_at)
            .map(|(id, _)| *id)?;
        if let Some(gone) = self.by_id.remove(&oldest) {
            self.by_key.remove(&gone.key);
        }
        Some(oldest)
    }

    fn held_by(&self, user: &str) -> usize {
        self.by_id.values().filter(|o| o.key.user == user).count()
    }
}

static OFFERS: LazyLock<Mutex<Offers>> = LazyLock::new(Mutex::default);

fn in_background(write: impl FnOnce(&rusqlite::Connection) -> anyhow::Result<()> + Send + 'static) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        drop(runtime.spawn_blocking(move || {
            if let Err(e) = db::pool::Db::process().write(write) {
                tracing::warn!(error = %e, "a view offer was not saved");
            }
        }));
    }
}

fn remember(key: OfferKey) -> Uuid {
    let now = utils::time::now_millis_since_epoch();
    let mut offers = OFFERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(id) = offers.by_key.get(&key).copied() {
        if let Some(o) = offers.by_id.get_mut(&id) {
            o.offered_at = now;
        }
        return id;
    }
    let evicted = (offers.held_by(&key.user) >= OFFERS_PER_PERSON)
        .then(|| offers.forget_oldest_of(&key.user))
        .flatten();
    let id = Uuid::now_v7();
    offers.by_key.insert(key.clone(), id);
    offers.by_id.insert(
        id,
        Offer {
            key: key.clone(),
            offered_at: now,
        },
    );
    drop(offers);
    in_background(move |c| {
        if let Some(old) = evicted {
            c.execute(
                "DELETE FROM view_offers WHERE id = ?1",
                params![old.to_string()],
            )?;
        }
        c.execute(
            "INSERT OR IGNORE INTO view_offers (id, user_id, verb, args, offered_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.to_string(), key.user, key.verb, key.args, now],
        )?;
        Ok(())
    });
    id
}

fn offered(user: &str, id: Uuid) -> anyhow::Result<Option<OfferKey>> {
    let held = OFFERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .by_id
        .get(&id)
        .filter(|o| o.key.user == user)
        .map(|o| o.key.clone());
    if held.is_some() {
        return Ok(held);
    }
    db::pool::Db::process().read(|c| {
        Ok(c.query_row(
            "SELECT verb, args FROM view_offers WHERE id = ?1 AND user_id = ?2",
            params![id.to_string(), user],
            |r| {
                Ok(OfferKey {
                    user: user.to_owned(),
                    verb: r.get(0)?,
                    args: r.get(1)?,
                })
            },
        )
        .optional()?)
    })
}

fn person(ctx: &ToolCtx) -> String {
    ctx.verified_caller()
        .map(|c| c.user_id.clone())
        .unwrap_or_default()
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct DryRunArgs<'a> {
    #[serde(flatten)]
    args: &'a JsonAny,
    #[serde(rename = "dryRun")]
    dry_run: bool,
}

fn plannable(verb: &str) -> bool {
    dispatch::execute_gated_names().contains(&verb)
        || dispatch::tool_roles::plugin_execute_gated(verb)
}

#[derive(Debug)]
pub(crate) struct Offered<'a> {
    pub(crate) key: ItemKey,
    pub(crate) verb: &'a str,
    pub(crate) label: &'a str,
    pub(crate) intent: ActionIntent,
}

fn unavailable(offered: Offered<'_>, reason: &str) -> AllowedAction {
    AllowedAction {
        key: offered.key,
        label: txt(offered.label),
        aria_label: txt(offered.label),
        intent: offered.intent,
        available: false,
        reason: Some(txt(reason)),
        opens: ActionOpens::Steps {
            reason: reason.to_owned(),
            steps: Vec::new(),
        },
    }
}

#[must_use]
pub(crate) fn offer(ctx: &ToolCtx, offered: Offered<'_>, args: &JsonAny) -> AllowedAction {
    if !plannable(offered.verb) {
        return unavailable(offered, "This fix cannot show its plan before it runs.");
    }
    if dispatch::authorize(offered.verb, &args.0, ctx).is_err() {
        return unavailable(offered, "You are not allowed to run this fix.");
    }
    let Ok(raw) = serde_json::to_string(&DryRunArgs {
        args,
        dry_run: true,
    }) else {
        return unavailable(offered, "This fix could not be prepared.");
    };
    let id = remember(OfferKey {
        user: person(ctx),
        verb: offered.verb.to_owned(),
        args: raw,
    });
    AllowedAction {
        key: offered.key,
        label: txt(offered.label),
        aria_label: txt(offered.label),
        intent: offered.intent,
        available: true,
        reason: None,
        opens: ActionOpens::Plan { offer: id },
    }
}

fn risk_status(risk: Risk) -> Status {
    match risk {
        Risk::Low => status("low risk", Tone::Info),
        Risk::Medium => status("medium risk", Tone::Warning),
        Risk::High => status("high risk", Tone::Error),
    }
}

fn groups(changes: &[PlannedChange]) -> Vec<PlanGroup> {
    let mut out: Vec<PlanGroup> = Vec::new();
    for c in changes {
        let change = PlanChange {
            badge: status(&c.action, Tone::Info),
            subject: txt(&c.target),
            summary: txt(c.detail.as_deref().unwrap_or(&c.action)),
        };
        match out.iter_mut().find(|g| g.title == c.action) {
            Some(g) => g.changes.push(change),
            None => out.push(PlanGroup {
                key: ItemKey::of(&[&c.action]),
                title: c.action.clone(),
                changes: vec![change],
            }),
        }
    }
    out
}

pub(crate) fn view_plan(plan: ExecutionPlan) -> anyhow::Result<PlanView> {
    let (Some(plan_id), Some(expires_at)) = (plan.plan_id, plan.expires_at_ms) else {
        return Err(OrcaError::forbidden(
            "this plan was not recorded: a plan belongs to the signed-in person who asked for it",
        )
        .with_code("plan_caller_required")
        .into());
    };
    let id = Uuid::parse_str(plan_id.as_str())
        .map_err(|e| OrcaError::internal(format!("plan id {plan_id} is not a UUID: {e}")))?;
    let summary = if plan.detailed {
        txt(&crate::build::count(
            plan.changes.len(),
            "change",
            "changes",
        ))
    } else {
        vec![
            word("Applying runs "),
            word(&plan.tool),
            word(" exactly as planned. This verb does not list its changes in advance yet."),
        ]
    };
    Ok(PlanView {
        id,
        title: txt(&plan.summary),
        summary,
        risk: risk_status(plan.risk),
        confirm_intent: if plan.risk == Risk::High {
            ActionIntent::Destructive
        } else {
            ActionIntent::Primary
        },
        groups: groups(&plan.changes),
        refusals: plan
            .refusals
            .iter()
            .map(|r| RefusalView {
                subject: txt(&r.item),
                reason: txt(&r.reason),
            })
            .collect(),
        confirmation: match plan.confirmation {
            Confirmation::Click => PlanConfirmation::Click,
            Confirmation::Typed { phrase } => PlanConfirmation::Typed {
                prompt: vec![word("Type "), word(&phrase), word(" to confirm")],
                phrase,
            },
        },
        expires_at,
    })
}

#[orca_tool(
    id = "019b581c-9bf7-7925-88e7-503454859528",
    domain = "action",
    verb = "plan",
    role = "read",
    local_only = true,
    execute_gated = false,
    data_mutation = false,
    description = "Plans a fix a view offered to the caller: runs that fix's verb as a dry run and answers the plan plan.apply runs. Only the person it was offered to can plan it, and the verb's own role and ownership checks apply."
)]
async fn action_plan_verb(args: ActionPlanArgs, ctx: &ToolCtx) -> anyhow::Result<PlanView> {
    let Some(offer) = offered(&person(ctx), args.offer_id)? else {
        return Err(OrcaError::not_found(
            "this fix is no longer offered to you; reload the page to see what can be done now",
        )
        .with_code("action.unknown")
        .into());
    };
    planned(&offer.verb, &offer.args, ctx).await
}

async fn planned(verb: &str, dry_run: &str, ctx: &ToolCtx) -> anyhow::Result<PlanView> {
    let raw = dispatch::dispatch(verb, serde_json::from_str(dry_run)?, ctx).await?;
    let planned: ExecutionPlan = serde_json::from_value(raw)
        .map_err(|e| OrcaError::internal(format!("{verb} did not answer a plan: {e}")))?;
    view_plan(planned)
}

pub(crate) async fn dry_run_plan(
    verb: &str,
    args: &JsonAny,
    ctx: &ToolCtx,
) -> anyhow::Result<PlanView> {
    let dry_run = serde_json::to_string(&DryRunArgs {
        args,
        dry_run: true,
    })?;
    planned(verb, &dry_run, ctx).await
}

#[cfg(test)]
mod tests {
    use contract::plan::{ExecutionPlan, PlannedChange};

    fn key(user: &str, args: &str) -> super::OfferKey {
        super::OfferKey {
            user: user.to_owned(),
            verb: "test.gizmo.run".to_owned(),
            args: args.to_owned(),
        }
    }

    #[test]
    fn an_offer_belongs_to_the_person_it_was_made_to() {
        let a = super::remember(key("u-maria", "{\"kind\":\"a\"}"));
        let b = super::remember(key("u-maria", "{\"kind\":\"a\"}"));
        let sam = super::remember(key("u-sam", "{\"kind\":\"a\"}"));
        assert_eq!(a, b);
        assert_ne!(a, sam);
        assert_eq!(a.get_version_num(), 7);
        let mine = super::OFFERS
            .lock()
            .unwrap()
            .by_id
            .get(&a)
            .map(|o| o.key.user.clone());
        assert_eq!(mine.as_deref(), Some("u-maria"));
    }

    #[test]
    fn one_person_cannot_crowd_out_another() {
        let kept = super::remember(key("u-quiet", "{}"));
        for i in 0..(super::OFFERS_PER_PERSON + 10) {
            super::remember(key("u-noisy", &format!("{{\"n\":{i}}}")));
        }
        let (still_kept, noisy) = {
            let offers = super::OFFERS.lock().unwrap();
            (offers.by_id.contains_key(&kept), offers.held_by("u-noisy"))
        };
        assert!(still_kept);
        assert!(noisy <= super::OFFERS_PER_PERSON);
    }

    #[test]
    fn an_unrecorded_plan_is_refused_and_a_recorded_one_is_grouped() {
        let generic = ExecutionPlan::generic("test.gizmo.run", serde_json::json!({}).into());
        assert!(super::view_plan(generic.clone()).is_err());
        let mut recorded = generic.detailed(
            "would run",
            vec![
                PlannedChange::new("frigg/jellyfin", "restart"),
                PlannedChange::new("frigg/plex", "restart"),
            ],
        );
        recorded.plan_id = Some(utils::id::new().parse().unwrap());
        recorded.expires_at_ms = Some(1);
        let plan = super::view_plan(recorded).unwrap();
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].changes.len(), 2);
    }
}

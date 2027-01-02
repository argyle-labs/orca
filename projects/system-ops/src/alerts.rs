use anyhow::Result;
use contract::api::Mutation;
use contract::resource::{Resource, ResourceDecl};
use contract::{OrcaError, ToolCtx};
use notifications::dismissable::{
    AlertChanges, AlertFilter, AlertKey, AlertSortKey, Audience, Notification, RaiseInput,
    Severity, State, raise,
};
use utils::BoxFuture;
use utils::id::Id;
use utils::json::JsonRpcValue;

#[orca::object(plain, resource = "alerts", verbs(list, get, create, patch))]
#[derive(Debug, Clone, Copy)]
pub struct Alerts;

fn by_id(id: &Id) -> Result<Notification> {
    db::table::Table::<Notification>::matching(&[("id", db::table::value(id)?)])?
        .into_iter()
        .next()
        .ok_or_else(|| {
            OrcaError::not_found(format!("no alert has the id `{id}`"))
                .with_code(contract::ErrorCode::AlertsNotFound)
                .into()
        })
}
async fn fan_out(n: &Notification) {
    if n.audience != Audience::User || n.state != State::Active {
        return;
    }
    if notifications::registered_backend_names().is_empty() {
        return;
    }
    let severity = match n.severity {
        Severity::Info => notifications::Severity::Info,
        Severity::Warn => notifications::Severity::Warn,
        Severity::Error => notifications::Severity::Error,
        Severity::Critical => notifications::Severity::Critical,
    };
    let mut event = notifications::Event::new(
        notifications::EventClass::Alert,
        severity,
        n.title.clone(),
        n.source.clone(),
    );
    if let Some(body) = &n.body {
        event = event.with_body(body.clone());
    }
    if let Some(url) = n.fix.as_ref().and_then(|f| f.url.as_ref()) {
        event = event.with_click(url.to_string());
    }
    drop(notifications::emit(&event).await);
}
async fn dismissed_at_source(n: &Notification) {
    let Some(source_ref) = n.source_ref.as_ref() else {
        return;
    };
    let Some(src) = contract::notification_source::source(&n.source) else {
        return;
    };
    if !src.supports_dismiss_at_source() {
        return;
    }
    if let Err(e) = src.dismiss_at_source(source_ref).await {
        tracing::warn!(source = %n.source, error = %e, "dismissing an alert at its source failed");
    }
}
impl Resource for Alerts {
    type Item = Notification;
    type Filter = AlertFilter;
    type SortKey = AlertSortKey;
    type Store = Notification;
    type Key = AlertKey;
    type Draft = RaiseInput;
    type Changes = AlertChanges;

    const READ_ROLE: &'static str = "admin";

    fn get(key: AlertKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Notification>> {
        Box::pin(async move { by_id(&key.id) })
    }

    fn create(draft: RaiseInput, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Notification>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.create.name,
                    Self::NAME,
                    &draft.key,
                    format!("alert `{}` would be raised", draft.key),
                    "create",
                ));
            }
            let value = raise(&draft)?;
            fan_out(&value).await;
            Ok(Mutation::Applied { value })
        })
    }

    fn patch(
        key: AlertKey,
        changes: AlertChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Notification>>> {
        Box::pin(async move {
            let current = by_id(&key.id)?;
            if changes.remediate {
                return plan_remediation(&current, ctx).await;
            }
            let Some(state) = changes.state else {
                return Ok(Mutation::unchanged(Self::TOOLS.patch.name, current, ctx));
            };
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("alert `{}` would be {}", current.key, state_word(state)),
                    "set",
                ));
            }
            let value =
                notifications::dismissable::set_state(&current.key, state)?.unwrap_or(current);
            if state == State::Dismissed {
                dismissed_at_source(&value).await;
            }
            Ok(Mutation::Applied { value })
        })
    }
}
const fn state_word(state: State) -> &'static str {
    match state {
        State::Active => "reactivated",
        State::Dismissed => "dismissed",
        State::Suppressed => "suppressed",
        State::Resolved => "resolved",
    }
}

async fn plan_remediation(n: &Notification, ctx: &ToolCtx) -> Result<Mutation<Notification>> {
    let Some(contract::Remediation::Automatic { tool, args }) =
        n.fix.as_ref().and_then(|f| f.remediation.as_ref())
    else {
        return Err(OrcaError::conflict(format!(
            "alert `{}` has no automatic remediation to plan",
            n.key
        ))
        .into());
    };
    let mut args: JsonRpcValue = args.0.clone();
    if !args.is_object() {
        args = JsonRpcValue::Object(serde_json::Map::new());
    }
    if let Some(obj) = args.as_object_mut() {
        obj.insert(
            contract::plan::DRY_RUN_FIELD.to_owned(),
            JsonRpcValue::Bool(true),
        );
    }
    let planned = dispatch::dispatch(tool, args, ctx).await?;
    let plan: contract::plan::ExecutionPlan = serde_json::from_value(planned).map_err(|e| {
        OrcaError::internal(format!(
            "{tool}: planning the remediation returned no plan: {e}"
        ))
    })?;
    Ok(Mutation::Plan {
        plan: Box::new(plan),
    })
}

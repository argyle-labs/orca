use derive_tool::orca_tool;
use notifications::dismissable as store;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store::{Audience, Fix, RaiseInput, Severity, State};

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FixView {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub repair_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub action: Option<String>,
}

impl From<Fix> for FixView {
    fn from(f: Fix) -> Self {
        Self {
            url: f.url,
            provider: f.provider,
            repair_id: f.repair_id,
            unit: f.unit,
            action: f.action,
        }
    }
}

impl From<FixView> for Fix {
    fn from(f: FixView) -> Self {
        Self {
            url: f.url,
            provider: f.provider,
            repair_id: f.repair_id,
            unit: f.unit,
            action: f.action,
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct NotificationView {
    pub key: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    #[schemars(description = "`info` | `warn` | `error` | `critical`.")]
    pub severity: Severity,
    pub actionable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<FixView>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[schemars(description = "`user` | `system`.")]
    pub audience: String,
    #[schemars(description = "`active` | `dismissed` | `suppressed`.")]
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[schemars(description = "Unix milliseconds.")]
    pub created_at: i64,
    #[schemars(description = "Unix milliseconds.")]
    pub updated_at: i64,
}

impl From<store::Notification> for NotificationView {
    fn from(n: store::Notification) -> Self {
        Self {
            key: n.key,
            source: n.source,
            source_ref: n.source_ref,
            severity: n.severity,
            actionable: n.actionable,
            fix: n.fix.map(Into::into),
            title: n.title,
            body: n.body,
            audience: n.audience.as_str().to_owned(),
            state: n.state,
            user_id: n.user_id,
            created_at: n.created_at,
            updated_at: n.updated_at,
        }
    }
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct NotifyRaiseArgs {
    #[arg(long)]
    #[orca(
        description = "Stable dedup id, e.g. `unraid:<host>:<src_id>` or `diag:<provider>:<id>`. Re-raising the same key upserts + reactivates; a suppressed key is a no-op."
    )]
    pub key: String,
    #[arg(long)]
    #[orca(description = "Origin, e.g. `unraid@<host>` or `diagnostics:proxmox`.")]
    pub source: String,
    #[arg(long = "source-ref")]
    #[orca(description = "The source's own id for this notification (enables dismiss-at-source).")]
    pub source_ref: Option<String>,
    #[arg(long)]
    #[orca(description = "`info` | `warn` | `error` | `critical`. Defaults to `info`.")]
    pub severity: Option<String>,
    #[arg(long, default_value_t = false)]
    #[orca(
        description = "Whether the user can act on this. Drives audience + surfaces the fix link."
    )]
    pub actionable: bool,
    #[arg(skip)]
    #[orca(description = "Optional remediation link (external URL and/or in-orca deep link).")]
    pub fix: Option<FixView>,
    #[arg(long)]
    pub title: String,
    #[arg(long)]
    pub body: Option<String>,
    #[arg(long = "user-id")]
    #[orca(description = "Optional user targeting.")]
    pub user_id: Option<String>,
}

async fn notify_raise(args: NotifyRaiseArgs) -> anyhow::Result<NotificationView> {
    let severity = Severity::parse(args.severity.as_deref().unwrap_or("info"))?;
    let input = RaiseInput {
        key: args.key,
        source: args.source,
        source_ref: args.source_ref,
        severity,
        actionable: args.actionable,
        fix: args.fix.map(Into::into),
        title: args.title,
        body: args.body,
        user_id: args.user_id,
    };
    let raised = store::raise(&input)?;

    if raised.audience == Audience::User && raised.state == State::Active {
        fan_ephemeral(&raised).await;
    }

    Ok(raised.into())
}

async fn fan_ephemeral(n: &store::Notification) {
    use notifications::{Event, EventClass, Severity as ESeverity};
    if notifications::registered_backend_names().is_empty() {
        return;
    }
    let severity = match n.severity {
        Severity::Info => ESeverity::Info,
        Severity::Warn => ESeverity::Warn,
        Severity::Error => ESeverity::Error,
        Severity::Critical => ESeverity::Critical,
    };
    let mut event = Event::new(
        EventClass::Alert,
        severity,
        n.title.clone(),
        n.source.clone(),
    );
    if let Some(body) = &n.body {
        event = event.with_body(body.clone());
    }
    if let Some(url) = n.fix.as_ref().and_then(|f| f.url.clone()) {
        event = event.with_click(url);
    }
    drop(notifications::emit(&event).await);
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct NotifyListArgs {
    #[arg(long)]
    #[orca(
        description = "Filter by lifecycle state: `active` | `dismissed` | `suppressed`. Omit for all states."
    )]
    pub state: Option<String>,
    #[arg(long)]
    #[orca(description = "Filter by audience: `user` | `system`. Omit for both.")]
    pub audience: Option<String>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NotifyListOutput {
    pub notifications: Vec<NotificationView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total notifications across all pages.")]
    pub total: Option<u64>,
}

#[orca_tool(
    id = "708f4e1b-dadf-77c2-beb2-f14bcf7d5b1b",
    domain = "notify",
    verb = "list",
    description = "List dismissable notifications, newest first. Filters are ANDed."
)]
fn notify_list(args: NotifyListArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<NotifyListOutput> {
    let filter = store::ListFilter {
        state: args.state.as_deref().map(State::parse).transpose()?,
        audience: args.audience.as_deref().map(Audience::parse).transpose()?,
    };
    let rows = store::list(filter)?;
    let notifications: Vec<NotificationView> = rows.into_iter().map(Into::into).collect();
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(notifications, &params);
    Ok(NotifyListOutput {
        notifications: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct NotifyKeyArgs {
    #[arg(long)]
    #[orca(description = "Key of the notification to act on.")]
    pub key: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Outcome of pushing a dismiss back to the originating external source.")]
pub struct SourceDismissResult {
    #[schemars(description = "The source the dismiss was routed to.")]
    pub source: String,
    #[schemars(description = "Whether the source acknowledged the dismiss.")]
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Failure detail when `ok == false`. The local dismiss still stands.")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NotifyMutateOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The updated notification, or `null` if no notification had that key."
    )]
    pub notification: Option<NotificationView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Present when the dismissed notification was pushed back to its external source (the source is registered, supports dismiss-at-source, and the row carries a `source_ref`). Absent for local-only dismisses."
    )]
    pub source_dismiss: Option<SourceDismissResult>,
}

async fn notify_dismiss(args: NotifyKeyArgs) -> anyhow::Result<NotifyMutateOutput> {
    let updated = store::dismiss(&args.key)?;
    let source_dismiss = match &updated {
        Some(n) => dismiss_at_source(n).await,
        None => None,
    };
    Ok(NotifyMutateOutput {
        notification: updated.map(Into::into),
        source_dismiss,
    })
}

async fn dismiss_at_source(n: &store::Notification) -> Option<SourceDismissResult> {
    let source_ref = n.source_ref.as_ref()?;
    let src = contract::notification_source::source(&n.source)?;
    if !src.supports_dismiss_at_source() {
        return None;
    }
    let (ok, error) = match src.dismiss_at_source(source_ref).await {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e.to_string())),
    };
    Some(SourceDismissResult {
        source: n.source.clone(),
        ok,
        error,
    })
}

fn notify_suppress(args: &NotifyKeyArgs) -> anyhow::Result<NotifyMutateOutput> {
    let updated = store::suppress(&args.key)?;
    Ok(NotifyMutateOutput {
        notification: updated.map(Into::into),
        source_dismiss: None,
    })
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[orca(description = "The `notify.create` action.")]
pub enum NotifyCreateAction {
    #[orca(description = "Raise (create or reactivate) a stateful dismissable notification.")]
    Raise,
    #[orca(description = "Poll every registered external source and reconcile into the store.")]
    Ingest,
    #[orca(description = "Fire an ephemeral event through the installed dispatcher (no state).")]
    Send,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct NotifyCreateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which create action to run: `raise`, `ingest`, or `send`.")]
    pub action: Option<NotifyCreateAction>,
    #[arg(long)]
    #[orca(description = "`raise`: stable dedup id. `send`: ignored.")]
    pub key: Option<String>,
    #[arg(long)]
    #[orca(description = "`raise`/`send`: origin, e.g. `unraid@<host>` or `diagnostics:proxmox`.")]
    pub source: Option<String>,
    #[arg(long = "source-ref")]
    #[orca(description = "`raise`: the source's own id for this notification.")]
    pub source_ref: Option<String>,
    #[arg(long)]
    #[orca(
        description = "`raise`/`send`: severity `info`|`warn`|`error`|`critical`. Defaults to `info`."
    )]
    pub severity: Option<String>,
    #[arg(long, default_value_t = false)]
    #[orca(description = "`raise`: whether the user can act on this.")]
    pub actionable: bool,
    #[arg(skip)]
    #[orca(description = "`raise`: optional remediation link.")]
    pub fix: Option<FixView>,
    #[arg(long)]
    #[orca(description = "`raise`/`send`: notification title (required for both).")]
    pub title: Option<String>,
    #[arg(long)]
    #[orca(description = "`raise`/`send`: optional body.")]
    pub body: Option<String>,
    #[arg(long = "user-id")]
    #[orca(description = "`raise`: optional user targeting.")]
    pub user_id: Option<utils::id::Id>,
    #[arg(long)]
    #[orca(
        description = "`send`: event class — `heartbeat`|`drift`|`rotation`|`lifecycle`|`alert`| `approval`. Defaults to `alert`."
    )]
    pub class: Option<String>,
    #[arg(long)]
    #[orca(description = "`send`: host this event is about (not necessarily this host).")]
    pub host: Option<String>,
    #[arg(long)]
    #[orca(description = "`send`: optional tap-through URL surfaced as the click target.")]
    pub click: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(description = "`notify.create` payload — one variant per `action`.")]
pub enum NotifyCreateOutput {
    Raise(Box<NotificationView>),
    Ingest(crate::notify_ingest::IngestReport),
    Send(notifications::notify_send::NotifySendOutput),
}

#[orca_tool(
    id = "80d46826-812c-7972-80c6-fb7d7eaabd83",
    domain = "notify",
    verb = "create",
    description = "Create a notification. `action=raise` upserts a stateful dismissable notification (idempotent on `key`); `action=ingest` polls every registered external source and reconciles into the store; `action=send` fires an ephemeral event through the installed dispatcher (no persistent state)."
)]
async fn notify_create(
    args: NotifyCreateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<NotifyCreateOutput> {
    let action = args.action.ok_or_else(|| {
        anyhow::anyhow!("`action` is required for notify.create (raise|ingest|send)")
    })?;
    match action {
        NotifyCreateAction::Raise => {
            let raise = NotifyRaiseArgs {
                key: args
                    .key
                    .ok_or_else(|| anyhow::anyhow!("`key` is required for action=raise"))?,
                source: args
                    .source
                    .ok_or_else(|| anyhow::anyhow!("`source` is required for action=raise"))?,
                source_ref: args.source_ref,
                severity: args.severity,
                actionable: args.actionable,
                fix: args.fix,
                title: args
                    .title
                    .ok_or_else(|| anyhow::anyhow!("`title` is required for action=raise"))?,
                body: args.body,
                user_id: args.user_id.map(String::from),
            };
            Ok(NotifyCreateOutput::Raise(Box::new(
                notify_raise(raise).await?,
            )))
        }
        NotifyCreateAction::Ingest => Ok(NotifyCreateOutput::Ingest(
            crate::notify_ingest::ingest_all().await?,
        )),
        NotifyCreateAction::Send => {
            let send = notifications::notify_send::NotifySendArgs {
                class: args.class,
                severity: args.severity,
                title: args
                    .title
                    .ok_or_else(|| anyhow::anyhow!("`title` is required for action=send"))?,
                body: args.body,
                host: args.host,
                source: args.source,
                click: args.click,
            };
            Ok(NotifyCreateOutput::Send(
                notifications::notify_send::send(send).await?,
            ))
        }
    }
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[orca(description = "The `notify.update` action.")]
pub enum NotifyUpdateAction {
    #[orca(description = "Dismiss a notification (user acknowledged it).")]
    Dismiss,
    #[orca(description = "Suppress a notification permanently (\"ignore permanently\").")]
    Suppress,
    #[orca(description = "Run the diagnostics→notification reconcile pass.")]
    SyncDiagnostics,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct NotifyUpdateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which update action to run.")]
    pub action: Option<NotifyUpdateAction>,
    #[arg(long)]
    #[orca(description = "`dismiss`/`suppress`: key of the notification to act on.")]
    pub key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(description = "`notify.update` payload — one variant per `action`.")]
pub enum NotifyUpdateOutput {
    Mutate(Box<NotifyMutateOutput>),
    SyncDiagnostics(crate::notify_bridge::BridgeReport),
}

#[orca_tool(
    id = "64956298-2fde-7edf-bba9-6b1f3e1d15b2",
    domain = "notify",
    verb = "update",
    description = "Update notification state. `action=dismiss` acknowledges a notification (a later re-raise reactivates it, and an external source that supports it is pushed the dismiss); `action=suppress` ignores it permanently; and `action=sync_diagnostics` runs the diagnostics→notification reconcile pass."
)]
async fn notify_update(
    args: NotifyUpdateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<NotifyUpdateOutput> {
    let action = args.action.ok_or_else(|| {
        anyhow::anyhow!(
            "`action` is required for notify.update (dismiss|suppress|sync_diagnostics)"
        )
    })?;
    match action {
        NotifyUpdateAction::Dismiss => {
            let key = args
                .key
                .ok_or_else(|| anyhow::anyhow!("`key` is required for action=dismiss"))?;
            Ok(NotifyUpdateOutput::Mutate(Box::new(
                notify_dismiss(NotifyKeyArgs { key }).await?,
            )))
        }
        NotifyUpdateAction::Suppress => {
            let key = args
                .key
                .ok_or_else(|| anyhow::anyhow!("`key` is required for action=suppress"))?;
            Ok(NotifyUpdateOutput::Mutate(Box::new(notify_suppress(
                &NotifyKeyArgs { key },
            )?)))
        }
        NotifyUpdateAction::SyncDiagnostics => Ok(NotifyUpdateOutput::SyncDiagnostics(
            crate::notify_bridge::reconcile_diagnostics().await?,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fix_view_round_trips_to_store_fix() {
        let v = FixView {
            provider: Some("proxmox".into()),
            repair_id: Some("install-qemu-guest-agent".into()),
            url: None,
            unit: None,
            action: None,
        };
        let back: FixView = Fix::from(v.clone()).into();
        assert_eq!(back, v);
    }

    #[test]
    fn notification_view_serializes_camel_case() {
        let n = store::Notification {
            key: "diag:proxmox:x".into(),
            source: "diagnostics:proxmox".into(),
            source_ref: None,
            severity: Severity::Error,
            actionable: true,
            fix: None,
            title: "t".into(),
            body: None,
            audience: Audience::User,
            state: State::Active,
            user_id: None,
            created_at: 1,
            updated_at: 2,
        };
        let v = serde_json::to_value(NotificationView::from(n)).unwrap();
        assert_eq!(v["severity"], "error");
        assert_eq!(v["audience"], "user");
        assert_eq!(v["state"], "active");
        assert_eq!(v["actionable"], true);
        assert_eq!(v["createdAt"], 1);
        assert_eq!(v["updatedAt"], 2);
        assert!(v.get("sourceRef").is_none());
        assert!(v.get("fix").is_none());
    }

    #[test]
    fn list_args_default_no_filters() {
        let a = NotifyListArgs::default();
        assert!(a.state.is_none() && a.audience.is_none());
    }

    #[test]
    fn list_args_deserialize_camel_case() {
        let a: NotifyListArgs =
            serde_json::from_str(r#"{"state":"active","audience":"user"}"#).unwrap();
        assert_eq!(a.state.as_deref(), Some("active"));
        assert_eq!(a.audience.as_deref(), Some("user"));
    }

    fn empty_ctx() -> contract::ToolCtx {
        contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::isolated()))
    }

    #[test]
    fn fix_view_round_trips_with_all_fields_set() {
        let v = FixView {
            url: Some("https://x/fix".into()),
            provider: Some("unraid".into()),
            repair_id: Some("r-1".into()),
            unit: Some("nfsd".into()),
            action: Some("restart".into()),
        };
        let back: FixView = Fix::from(v.clone()).into();
        assert_eq!(back, v);
    }

    #[test]
    fn notification_view_serializes_all_optionals_and_mappings() {
        let n = store::Notification {
            key: "unraid:host:1".into(),
            source: "unraid@host".into(),
            source_ref: Some("src-42".into()),
            severity: Severity::Critical,
            actionable: false,
            fix: Some(Fix {
                url: Some("https://x".into()),
                provider: Some("unraid".into()),
                repair_id: None,
                unit: None,
                action: None,
            }),
            title: "disk full".into(),
            body: Some("act now".into()),
            audience: Audience::System,
            state: State::Dismissed,
            user_id: Some("u-9".into()),
            created_at: 10,
            updated_at: 20,
        };
        let s = serde_json::to_string(&NotificationView::from(n)).unwrap();
        assert!(s.contains("\"severity\":\"critical\""));
        assert!(s.contains("\"audience\":\"system\""));
        assert!(s.contains("\"state\":\"dismissed\""));
        assert!(s.contains("\"sourceRef\":\"src-42\""));
        assert!(s.contains("\"userId\":\"u-9\""));
        assert!(s.contains("\"body\":\"act now\""));
        assert!(s.contains("\"fix\":"));
        assert!(s.contains("\"createdAt\":10"));
        assert!(s.contains("\"updatedAt\":20"));
    }

    #[test]
    fn notification_view_maps_warn_and_suppressed() {
        let n = store::Notification {
            key: "k".into(),
            source: "s".into(),
            source_ref: None,
            severity: Severity::Warn,
            actionable: false,
            fix: None,
            title: "t".into(),
            body: None,
            audience: Audience::System,
            state: State::Suppressed,
            user_id: None,
            created_at: 0,
            updated_at: 0,
        };
        let view = NotificationView::from(n);
        assert_eq!(view.severity, Severity::Warn);
        assert_eq!(view.state, State::Suppressed);
        assert_eq!(view.audience, "system");
    }

    #[test]
    fn create_action_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&NotifyCreateAction::Raise).unwrap(),
            "\"raise\""
        );
        assert_eq!(
            serde_json::to_string(&NotifyCreateAction::Ingest).unwrap(),
            "\"ingest\""
        );
        assert_eq!(
            serde_json::to_string(&NotifyCreateAction::Send).unwrap(),
            "\"send\""
        );
    }

    #[test]
    fn update_action_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&NotifyUpdateAction::Dismiss).unwrap(),
            "\"dismiss\""
        );
        assert_eq!(
            serde_json::to_string(&NotifyUpdateAction::Suppress).unwrap(),
            "\"suppress\""
        );
        assert_eq!(
            serde_json::to_string(&NotifyUpdateAction::SyncDiagnostics).unwrap(),
            "\"sync_diagnostics\""
        );
    }

    #[test]
    fn create_action_deserializes_snake_case() {
        let a: NotifyCreateAction = serde_json::from_str("\"ingest\"").unwrap();
        assert_eq!(a, NotifyCreateAction::Ingest);
        let a: NotifyUpdateAction = serde_json::from_str("\"sync_diagnostics\"").unwrap();
        assert_eq!(a, NotifyUpdateAction::SyncDiagnostics);
    }

    #[test]
    fn raise_args_default_and_deserialize() {
        let d = NotifyRaiseArgs::default();
        assert!(d.key.is_empty() && d.source.is_empty() && !d.actionable);
        let a: NotifyRaiseArgs = serde_json::from_str(
            r#"{"key":"k","source":"s","sourceRef":"r","severity":"error","actionable":true,"title":"t","userId":"u"}"#,
        )
        .unwrap();
        assert_eq!(a.key, "k");
        assert_eq!(a.source_ref.as_deref(), Some("r"));
        assert!(a.actionable);
        assert_eq!(a.user_id.as_deref(), Some("u"));
    }

    #[test]
    fn create_args_default_and_deserialize() {
        let d = NotifyCreateArgs::default();
        assert!(d.action.is_none() && d.key.is_none() && !d.actionable);
        let a: NotifyCreateArgs =
            serde_json::from_str(r#"{"action":"raise","key":"k","source":"s","title":"t"}"#)
                .unwrap();
        assert_eq!(a.action, Some(NotifyCreateAction::Raise));
        assert_eq!(a.key.as_deref(), Some("k"));
    }

    #[test]
    fn update_args_default_and_deserialize() {
        let d = NotifyUpdateArgs::default();
        assert!(d.action.is_none() && d.key.is_none());
        let a: NotifyUpdateArgs =
            serde_json::from_str(r#"{"action":"dismiss","key":"k"}"#).unwrap();
        assert_eq!(a.action, Some(NotifyUpdateAction::Dismiss));
        assert_eq!(a.key.as_deref(), Some("k"));
    }

    #[test]
    fn list_output_skips_none_cursor_and_total() {
        let out = NotifyListOutput {
            notifications: vec![],
            next_cursor: None,
            total: None,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("nextCursor"));
        assert!(!s.contains("total"));
        assert!(s.contains("\"notifications\":[]"));
    }

    #[test]
    fn list_output_emits_cursor_and_total_when_set() {
        let out = NotifyListOutput {
            notifications: vec![],
            next_cursor: Some("c".into()),
            total: Some(3),
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains("\"nextCursor\":\"c\""));
        assert!(s.contains("\"total\":3"));
    }

    #[test]
    fn source_dismiss_result_skips_none_error() {
        let ok = SourceDismissResult {
            source: "unraid@host".into(),
            ok: true,
            error: None,
        };
        let s = serde_json::to_string(&ok).unwrap();
        assert!(s.contains("\"ok\":true"));
        assert!(!s.contains("error"));
    }

    #[test]
    fn mutate_output_skips_none_fields() {
        let out = NotifyMutateOutput {
            notification: None,
            source_dismiss: None,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(s, "{}");
    }

    #[tokio::test]
    async fn notify_create_requires_action() {
        let ctx = empty_ctx();
        let Err(err) = notify_create(NotifyCreateArgs::default(), &ctx).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("action"));
    }

    #[tokio::test]
    async fn notify_create_raise_requires_key() {
        let ctx = empty_ctx();
        let args = NotifyCreateArgs {
            action: Some(NotifyCreateAction::Raise),
            ..Default::default()
        };
        let Err(err) = notify_create(args, &ctx).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("key"));
    }

    #[tokio::test]
    async fn notify_create_raise_requires_source_after_key() {
        let ctx = empty_ctx();
        let args = NotifyCreateArgs {
            action: Some(NotifyCreateAction::Raise),
            key: Some("k".into()),
            ..Default::default()
        };
        let Err(err) = notify_create(args, &ctx).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("source"));
    }

    #[tokio::test]
    async fn notify_create_send_requires_title() {
        let ctx = empty_ctx();
        let args = NotifyCreateArgs {
            action: Some(NotifyCreateAction::Send),
            ..Default::default()
        };
        let Err(err) = notify_create(args, &ctx).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("title"));
    }

    #[tokio::test]
    async fn notify_update_requires_action() {
        let ctx = empty_ctx();
        let Err(err) = notify_update(NotifyUpdateArgs::default(), &ctx).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("action"));
    }

    #[tokio::test]
    async fn notify_update_dismiss_requires_key() {
        let ctx = empty_ctx();
        let args = NotifyUpdateArgs {
            action: Some(NotifyUpdateAction::Dismiss),
            key: None,
        };
        let Err(err) = notify_update(args, &ctx).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("key"));
    }

    #[tokio::test]
    async fn notify_update_suppress_requires_key() {
        let ctx = empty_ctx();
        let args = NotifyUpdateArgs {
            action: Some(NotifyUpdateAction::Suppress),
            key: None,
        };
        let Err(err) = notify_update(args, &ctx).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("key"));
    }

    #[tokio::test]
    async fn notify_raise_rejects_bad_severity() {
        let args = NotifyRaiseArgs {
            key: "k".into(),
            source: "s".into(),
            severity: Some("not-a-severity".into()),
            title: "t".into(),
            ..Default::default()
        };
        let err = notify_raise(args).await.unwrap_err();
        assert!(!err.to_string().is_empty());
    }

    struct TmpDb(tempfile::TempDir);

    impl TmpDb {
        fn new() -> Self {
            Self(tempfile::TempDir::with_prefix("orca-notify-db-").expect("create temp db dir"))
        }

        fn path(&self) -> std::path::PathBuf {
            self.0.path().join("notify.db")
        }
    }

    #[tokio::test]
    async fn notify_raise_persists_system_audience_no_fan() {
        let tmp = TmpDb::new();
        let path = tmp.path();
        db::with_db_path(path, async {
            let args = NotifyRaiseArgs {
                key: "unraid:host:1".into(),
                source: "unraid@host".into(),
                severity: Some("warn".into()),
                actionable: false,
                title: "disk warm".into(),
                body: Some("watch it".into()),
                ..Default::default()
            };
            let view = notify_raise(args).await.expect("raise ok");
            assert_eq!(view.key, "unraid:host:1");
            assert_eq!(view.audience, "system");
            assert_eq!(view.state, State::Active);
            assert_eq!(view.severity, Severity::Warn);
            assert_eq!(view.body.as_deref(), Some("watch it"));
            assert!(view.created_at > 0);
        })
        .await;
    }

    #[tokio::test]
    async fn notify_raise_user_audience_fans_through_backend() {
        let tmp = TmpDb::new();
        let path = tmp.path();
        notifications::register_from_def(
            "test-sink".into(),
            std::sync::Arc::new(|_op: &str, _args: String, _call| {
                Ok("{\"backend\":\"test-sink\",\"id\":\"m1\"}".to_owned())
            }),
        )
        .expect("register backend");
        db::with_db_path(path, async {
            let args = NotifyRaiseArgs {
                key: "diag:proxmox:agent".into(),
                source: "diagnostics:proxmox".into(),
                severity: Some("critical".into()),
                actionable: true,
                fix: Some(FixView {
                    url: Some("https://orca/fix/agent".into()),
                    provider: Some("proxmox".into()),
                    repair_id: Some("install-agent".into()),
                    unit: None,
                    action: None,
                }),
                title: "agent missing".into(),
                body: Some("install it".into()),
                ..Default::default()
            };
            let view = notify_raise(args).await.expect("raise ok");
            assert_eq!(view.audience, "user");
            assert_eq!(view.state, State::Active);
            assert_eq!(view.severity, Severity::Critical);
            assert!(view.actionable);
            assert_eq!(
                view.fix.as_ref().and_then(|f| f.url.as_deref()),
                Some("https://orca/fix/agent")
            );
        })
        .await;
        assert!(notifications::deregister_backend("test-sink"));
    }

    #[tokio::test]
    async fn notify_list_returns_raised_rows() {
        let tmp = TmpDb::new();
        let path = tmp.path();
        db::with_db_path(path, async {
            for (k, sev) in [("a", "info"), ("b", "error")] {
                notify_raise(NotifyRaiseArgs {
                    key: k.into(),
                    source: "s".into(),
                    severity: Some(sev.into()),
                    title: k.into(),
                    ..Default::default()
                })
                .await
                .expect("raise ok");
            }
            let ctx = empty_ctx();
            let out = notify_list(NotifyListArgs::default(), &ctx).expect("list ok");
            assert_eq!(out.total, Some(2));
            assert_eq!(out.notifications.len(), 2);

            let filtered = notify_list(
                NotifyListArgs {
                    audience: Some("user".into()),
                    ..Default::default()
                },
                &ctx,
            )
            .expect("list ok");
            assert_eq!(filtered.total, Some(1));
            assert_eq!(filtered.notifications[0].key, "b");
        })
        .await;
    }

    #[tokio::test]
    async fn notify_list_rejects_bad_state_filter() {
        let ctx = empty_ctx();
        let err = notify_list(
            NotifyListArgs {
                state: Some("nonsense".into()),
                ..Default::default()
            },
            &ctx,
        )
        .expect_err("bad state must error");
        assert!(!err.to_string().is_empty());
    }

    #[tokio::test]
    async fn notify_dismiss_existing_returns_updated_no_source_push() {
        let tmp = TmpDb::new();
        let path = tmp.path();
        db::with_db_path(path, async {
            notify_raise(NotifyRaiseArgs {
                key: "k1".into(),
                source: "diagnostics:proxmox".into(),
                source_ref: Some("ref-1".into()),
                severity: Some("error".into()),
                title: "t".into(),
                ..Default::default()
            })
            .await
            .expect("raise ok");
            let out = notify_dismiss(NotifyKeyArgs { key: "k1".into() })
                .await
                .expect("dismiss ok");
            let n = out.notification.expect("row present");
            assert_eq!(n.state, State::Dismissed);
            assert!(out.source_dismiss.is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn notify_dismiss_missing_key_yields_null() {
        let tmp = TmpDb::new();
        let path = tmp.path();
        db::with_db_path(path, async {
            let out = notify_dismiss(NotifyKeyArgs { key: "nope".into() })
                .await
                .expect("dismiss ok");
            assert!(out.notification.is_none());
            assert!(out.source_dismiss.is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn notify_suppress_existing_then_reraise_is_noop() {
        let tmp = TmpDb::new();
        let path = tmp.path();
        db::with_db_path(path, async {
            notify_raise(NotifyRaiseArgs {
                key: "k2".into(),
                source: "s".into(),
                severity: Some("warn".into()),
                title: "t".into(),
                ..Default::default()
            })
            .await
            .expect("raise ok");
            let out = notify_suppress(&NotifyKeyArgs { key: "k2".into() }).expect("suppress ok");
            assert_eq!(out.notification.expect("row").state, State::Suppressed);
            assert!(out.source_dismiss.is_none());

            let re = notify_raise(NotifyRaiseArgs {
                key: "k2".into(),
                source: "s".into(),
                severity: Some("critical".into()),
                actionable: true,
                title: "again".into(),
                ..Default::default()
            })
            .await
            .expect("raise ok");
            assert_eq!(re.state, State::Suppressed);
        })
        .await;
    }

    #[tokio::test]
    async fn notify_create_raise_dispatch_full_success() {
        let tmp = TmpDb::new();
        let path = tmp.path();
        db::with_db_path(path, async {
            let ctx = empty_ctx();
            let out = notify_create(
                NotifyCreateArgs {
                    action: Some(NotifyCreateAction::Raise),
                    key: Some("ck".into()),
                    source: Some("s".into()),
                    severity: Some("info".into()),
                    title: Some("hello".into()),
                    ..Default::default()
                },
                &ctx,
            )
            .await
            .expect("create ok");
            let NotifyCreateOutput::Raise(v) = out else {
                panic!("expected Raise variant");
            };
            assert_eq!(v.key, "ck");
            assert_eq!(v.state, State::Active);
            assert_eq!(v.audience, "system");
        })
        .await;
    }

    #[tokio::test]
    async fn notify_update_dismiss_and_suppress_dispatch_full_success() {
        let tmp = TmpDb::new();
        let path = tmp.path();
        db::with_db_path(path, async {
            let ctx = empty_ctx();
            notify_raise(NotifyRaiseArgs {
                key: "uk".into(),
                source: "s".into(),
                severity: Some("warn".into()),
                title: "t".into(),
                ..Default::default()
            })
            .await
            .expect("raise ok");

            let out = notify_update(
                NotifyUpdateArgs {
                    action: Some(NotifyUpdateAction::Dismiss),
                    key: Some("uk".into()),
                },
                &ctx,
            )
            .await
            .expect("update ok");
            let NotifyUpdateOutput::Mutate(m) = out else {
                panic!("expected Mutate variant");
            };
            assert_eq!(m.notification.expect("row").state, State::Dismissed);

            let out = notify_update(
                NotifyUpdateArgs {
                    action: Some(NotifyUpdateAction::Suppress),
                    key: Some("uk".into()),
                },
                &ctx,
            )
            .await
            .expect("update ok");
            let NotifyUpdateOutput::Mutate(m) = out else {
                panic!("expected Mutate variant");
            };
            assert_eq!(m.notification.expect("row").state, State::Suppressed);
        })
        .await;
    }
}

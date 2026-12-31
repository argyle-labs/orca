use derive_tool::orca_tool;

#[derive::orca_struct(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The `notify.create` action."
)]
pub enum NotifyCreateAction {
    #[orca(description = "Poll every registered external source and reconcile into alerts.")]
    Ingest,
    #[orca(description = "Fire an ephemeral event through the installed dispatcher (no state).")]
    Send,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct NotifyCreateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which create action to run: `ingest` or `send`.")]
    pub action: Option<NotifyCreateAction>,
    #[arg(long)]
    #[orca(description = "`send`: origin, e.g. `unraid@<host>` or `diagnostics:proxmox`.")]
    pub source: Option<String>,
    #[arg(long)]
    #[orca(description = "`send`: severity `info`|`warn`|`error`|`critical`. Defaults to `info`.")]
    pub severity: Option<String>,
    #[arg(long)]
    #[orca(description = "`send`: notification title.")]
    pub title: Option<String>,
    #[arg(long)]
    #[orca(description = "`send`: optional body.")]
    pub body: Option<String>,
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

#[derive::orca_struct(
    verbatim,
    no_clone,
    description = "`notify.create` payload — one variant per `action`."
)]
#[orca(untagged)]
pub enum NotifyCreateOutput {
    Ingest(crate::notify_ingest::IngestReport),
    Send(notifications::notify_send::NotifySendOutput),
}

#[orca_tool(
    id = "80d46826-812c-7972-80c6-fb7d7eaabd83",
    domain = "notify",
    verb = "create",
    description = "`action=ingest` polls every registered external source and reconciles what they report into alerts; `action=send` fires an ephemeral event through the installed dispatcher (no persistent state). Alerts themselves are the `alerts` resource."
)]
async fn notify_create(
    args: NotifyCreateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<NotifyCreateOutput> {
    let action = args
        .action
        .ok_or_else(|| anyhow::anyhow!("`action` is required for notify.create (ingest|send)"))?;
    match action {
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

#[orca_tool(
    id = "64956298-2fde-7edf-bba9-6b1f3e1d15b2",
    domain = "notify",
    verb = "update",
    description = "Run the diagnostics→alerts reconcile pass: every open diagnostics finding is raised as an alert and every alert whose finding cleared is dismissed."
)]
async fn notify_update(
    _args: tool_registry::NoArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<crate::notify_bridge::BridgeReport> {
    crate::notify_bridge::reconcile_diagnostics().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_ctx() -> contract::ToolCtx {
        contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::isolated()))
    }

    #[test]
    fn create_action_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&NotifyCreateAction::Ingest).unwrap(),
            "\"ingest\""
        );
        assert_eq!(
            serde_json::to_string(&NotifyCreateAction::Send).unwrap(),
            "\"send\""
        );
    }

    #[tokio::test]
    async fn notify_create_requires_action() {
        let Err(err) = notify_create(NotifyCreateArgs::default(), &empty_ctx()).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("action"));
    }

    #[tokio::test]
    async fn notify_create_send_requires_title() {
        let args = NotifyCreateArgs {
            action: Some(NotifyCreateAction::Send),
            ..Default::default()
        };
        let Err(err) = notify_create(args, &empty_ctx()).await else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("title"));
    }
}

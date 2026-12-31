#[orca::object(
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

#[orca::object(args, no_clone)]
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

#[orca::object(
    verbatim,
    no_clone,
    description = "`notify.create` payload — one variant per `action`."
)]
#[orca(untagged)]
pub enum NotifyCreateOutput {
    Ingest(crate::notify_ingest::IngestReport),
    Send(notifications::notify_send::NotifySendOutput),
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
}

//! Ephemeral notification send (`notify.create{action=send}`). The tool surface
//! lives in `system::notify_tools`; this crate owns the real implementation
//! (build an `Event`, fan it through the installed dispatcher) since it owns the
//! dispatcher plumbing. `notifications` stays a cycle-free leaf.

use crate::{Event, EventClass, Severity, emit, registered_backend_names};

use anyhow::{Result, bail};
use derive::orca_struct;

#[orca_struct(args, crate = ::macro_runtime)]
#[serde(rename_all = "camelCase", default)]
pub struct NotifySendArgs {
    #[arg(long)]
    #[orca(
        description = "Event class — one of `heartbeat`, `drift`, `rotation`, `lifecycle`, `alert`, `approval`. Defaults to `alert`."
    )]
    pub class: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Severity — one of `info`, `warn`, `error`, `critical`. Defaults to `info`."
    )]
    pub severity: Option<String>,
    #[arg(long)]
    #[orca(description = "Short title — rendered as the notification heading.")]
    pub title: String,
    #[arg(long)]
    #[orca(description = "Optional markdown-rendered body.")]
    pub body: Option<String>,
    #[arg(long)]
    #[orca(description = "Host this event is about (not necessarily this host).")]
    pub host: Option<String>,
    #[arg(long)]
    #[orca(description = "Emitter identifier, e.g. `reconciler:lxc`. Defaults to `notify.send`.")]
    pub source: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Optional tap-through URL surfaced as the click target on backends that support one (ntfy `X-Click`)."
    )]
    pub click: Option<String>,
}

#[orca_struct(crate = ::macro_runtime)]
#[serde(rename_all = "camelCase")]
pub struct NotifySendBackendResult {
    pub backend: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[orca_struct(crate = ::macro_runtime)]
#[serde(rename_all = "camelCase")]
pub struct NotifySendOutput {
    #[orca(
        description = "True when the global dispatcher was installed and ran. False when notifications are unconfigured on this host (no backends to send to)."
    )]
    pub configured: bool,
    pub results: Vec<NotifySendBackendResult>,
}

fn parse_class(s: &str) -> Result<EventClass> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "heartbeat" => EventClass::Heartbeat,
        "drift" => EventClass::Drift,
        "rotation" => EventClass::Rotation,
        "lifecycle" => EventClass::Lifecycle,
        "alert" => EventClass::Alert,
        "approval" => EventClass::Approval,
        other => bail!("unknown event class `{other}`"),
    })
}

fn parse_severity_word(s: &str) -> Result<Severity> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "info" => Severity::Info,
        "warn" => Severity::Warn,
        "error" => Severity::Error,
        "critical" => Severity::Critical,
        other => bail!("unknown severity `{other}`"),
    })
}

/// Emit a notification event through this host's installed dispatcher. The
/// event is built from the supplied fields and fanned out per the configured
/// routing rules. When no dispatcher is installed, returns `configured=false`
/// with an empty result list — callers can treat that as a soft no-op.
pub async fn send(args: NotifySendArgs) -> Result<NotifySendOutput> {
    let class = parse_class(args.class.as_deref().unwrap_or("alert"))?;
    let severity = parse_severity_word(args.severity.as_deref().unwrap_or("info"))?;
    let source = args.source.unwrap_or_else(|| "notify.send".to_string());
    let mut event = Event::new(class, severity, args.title, source);
    if let Some(b) = args.body {
        event = event.with_body(b);
    }
    if let Some(h) = args.host {
        event = event.with_host(h);
    }
    if let Some(c) = args.click {
        event = event.with_click(c);
    }

    let names = registered_backend_names();
    if names.is_empty() {
        return Ok(NotifySendOutput {
            configured: false,
            results: Vec::new(),
        });
    }
    let outcomes = emit(&event).await;
    Ok(NotifySendOutput {
        configured: true,
        results: outcomes
            .into_iter()
            .map(|o| NotifySendBackendResult {
                backend: o.backend,
                ok: o.result.is_ok(),
                error: o.result.err().map(|e| e.to_string()),
            })
            .collect(),
    })
}

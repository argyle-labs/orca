//! Email can't render interactive [`Action`](crate::Action) buttons, so actions
//! degrade to `- {label}` lines and `click` becomes a trailing `Open: {url}`
//! line, per the crate's rendering guidance.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use db::pool::Db;
use derive::orca_async;
use mail_send::SmtpClientBuilder;
use mail_send::mail_builder::MessageBuilder;
use mail_send::mail_builder::headers::address::Address;
use rustls_platform_verifier::BuilderVerifierExt;

use crate::{Backend, BackendError, Event, MessageRef, Severity};

/// Resolved SMTP backend config. Built once at startup from settings; recipients
/// come from a configured list because the identity directory has no email field.
pub struct SmtpBackend {
    host: String,
    port: u16,
    from: String,
    recipients: Vec<String>,
    username: Option<String>,
    password: Option<String>,
    starttls: bool,
    min_severity: Severity,
}

impl std::fmt::Debug for SmtpBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpBackend")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("from", &self.from)
            .field("recipients", &self.recipients)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("starttls", &self.starttls)
            .field("min_severity", &self.min_severity)
            .finish()
    }
}

#[orca_async]
impl Backend for SmtpBackend {
    fn name(&self) -> &'static str {
        "smtp"
    }

    async fn emit(&self, event: &Event) -> Result<MessageRef, BackendError> {
        // Spam guard: SMTP only mails Warn+ by default, without touching global
        // routing. Below the floor is a no-op success, not an error.
        if !passes_floor(event.severity, self.min_severity) {
            return Ok(MessageRef::new("smtp", "skipped"));
        }

        let from = parse_mailbox(&self.from)
            .map_err(|e| BackendError::Transport(format!("invalid from address: {e}")))?;
        let to = self
            .recipients
            .iter()
            .map(|rcpt| parse_mailbox(rcpt))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| BackendError::Transport(format!("invalid recipient address: {e}")))?;

        let message = MessageBuilder::new()
            .from(from)
            .to(to)
            .subject(render_subject(event))
            .text_body(render_body(event));

        let mut client = smtp_client(self)?
            .connect()
            .await
            .map_err(|e| BackendError::Transport(format!("smtp connect: {e}")))?;
        let response = client
            .send(message)
            .await
            .map_err(|e| BackendError::Transport(format!("smtp send: {e}")))?;
        drop(client.quit().await);

        // The final line of the SMTP response often carries the queued id; fall
        // back to a fixed marker so the MessageRef is always populated.
        let id = response
            .message
            .lines()
            .last()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "sent".to_owned());
        Ok(MessageRef::new("smtp", id))
    }
}

const SMTP_TIMEOUT: Duration = Duration::from_mins(1);

fn smtp_client(backend: &SmtpBackend) -> Result<SmtpClientBuilder<String>, BackendError> {
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| BackendError::Transport(format!("smtp tls setup: {e}")))?
    .with_platform_verifier()
    .map_err(|e| BackendError::Transport(format!("smtp tls roots: {e}")))?
    .with_no_client_auth();
    let mut builder = SmtpClientBuilder::new_with_tls_connector(
        backend.host.clone(),
        backend.port,
        tokio_rustls::TlsConnector::from(Arc::new(tls)),
    )
    .implicit_tls(!backend.starttls)
    .timeout(SMTP_TIMEOUT);
    if let (Some(user), Some(pass)) = (&backend.username, &backend.password) {
        builder = builder.credentials((user.clone(), pass.clone()));
    }
    Ok(builder)
}

fn parse_mailbox(raw: &str) -> Result<Address<'static>, String> {
    let raw = raw.trim();
    let (name, email) = match raw.strip_suffix('>').and_then(|r| r.rsplit_once('<')) {
        Some((name, email)) => (Some(name.trim().trim_matches('"').trim()), email.trim()),
        None => (None, raw),
    };
    let valid = email.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && !domain.is_empty() && !domain.contains('@')
    }) && !email
        .contains(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ',' | '"'));
    if !valid {
        return Err(format!("`{raw}` is not a mailbox"));
    }
    Ok(name.filter(|n| !n.is_empty()).map_or_else(
        || Address::from(email.to_owned()),
        |name| Address::from((name.to_owned(), email.to_owned())),
    ))
}

/// True when `sev` clears the `floor` (the min-severity gate).
fn passes_floor(sev: Severity, floor: Severity) -> bool {
    sev >= floor
}

/// Single-line subject: `[SEVERITY] title`, with newlines stripped.
#[must_use]
pub fn render_subject(event: &Event) -> String {
    let word = match event.severity {
        Severity::Info => "INFO",
        Severity::Warn => "WARN",
        Severity::Error => "ERROR",
        Severity::Critical => "CRITICAL",
    };
    let title = event.title.replace(['\r', '\n'], " ");
    format!("[{word}] {title}")
}

/// Plain-text body: title, blank line, body; then Host/Source lines when set;
/// then each field as `key: value`; actions degrade to `- label` lines; a set
/// `click` becomes a trailing `Open: url` line.
#[must_use]
pub fn render_body(event: &Event) -> String {
    let mut out = String::new();
    out.push_str(&event.title);
    out.push_str("\n\n");
    if !event.body.is_empty() {
        out.push_str(&event.body);
        out.push('\n');
    }
    if let Some(host) = &event.host {
        _ = writeln!(out, "Host: {host}");
    }
    _ = writeln!(out, "Source: {}", event.source);
    for f in &event.fields {
        _ = writeln!(out, "{}: {}", f.key, f.value);
    }
    for a in &event.actions {
        _ = writeln!(out, "- {}", a.label);
    }
    if let Some(click) = &event.click {
        _ = writeln!(out, "Open: {click}");
    }
    out
}

/// Split a recipients setting on commas/whitespace, trimming and dropping empties.
#[must_use]
pub fn parse_recipients(raw: &str) -> Vec<String> {
    raw.split([',', ' ', '\t', '\n', '\r'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Parse a severity name (case-insensitive), defaulting to `Warn` on unknown.
#[must_use]
pub fn parse_severity(raw: &str) -> Severity {
    match raw.trim().to_ascii_lowercase().as_str() {
        "info" => Severity::Info,
        "error" => Severity::Error,
        "critical" => Severity::Critical,
        _ => Severity::Warn,
    }
}

/// Read SMTP settings and register an [`SmtpBackend`] iff host+from+recipients
/// are all present. Best-effort: missing config logs and returns without
/// registering; it never panics or fails daemon startup.
pub fn register_from_settings() {
    let loaded = Db::process().read(|c| {
        let host = db::settings::get(c, "notify.smtp.host")?;
        let from = db::settings::get(c, "notify.smtp.from")?;
        let recipients = db::settings::get(c, "notify.smtp.recipients")?;
        let port = db::settings::get(c, "notify.smtp.port")?;
        let username = db::settings::get(c, "notify.smtp.username")?;
        let password = db::settings::secret_get(c, "notify.smtp.password")?;
        let starttls = db::settings::get(c, "notify.smtp.starttls")?;
        let min_severity = db::settings::get(c, "notify.smtp.min_severity")?;
        Ok((
            host,
            from,
            recipients,
            port,
            username,
            password,
            starttls,
            min_severity,
        ))
    });

    let (host, from, recipients, port, username, password, starttls, min_severity) = match loaded {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!("smtp backend: settings read failed, not registering: {e:#}");
            return;
        }
    };

    let (host, from, recipients_raw) = match (host, from, recipients) {
        (Some(h), Some(f), Some(r)) if !h.trim().is_empty() && !f.trim().is_empty() => (h, f, r),
        _ => {
            tracing::info!("smtp backend: host/from/recipients not fully configured, skipping");
            return;
        }
    };
    let recipients = parse_recipients(&recipients_raw);
    if recipients.is_empty() {
        tracing::info!("smtp backend: no valid recipients configured, skipping");
        return;
    }

    let port = port
        .and_then(|p| p.trim().parse::<u16>().ok())
        .unwrap_or(587);
    let starttls = starttls
        .is_none_or(|s| !matches!(s.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no"));
    let min_severity = min_severity
        .as_deref()
        .map_or(Severity::Warn, parse_severity);
    let username = username.filter(|s| !s.trim().is_empty());

    crate::register_backend(Arc::new(SmtpBackend {
        host,
        port,
        from,
        recipients,
        username,
        password,
        starttls,
        min_severity,
    }));
    tracing::info!("smtp notification backend registered");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, ActionStyle, EventClass, Field};

    fn base_event() -> Event {
        Event::new(
            EventClass::Drift,
            Severity::Warn,
            "disk filling up",
            "detector:disk",
        )
    }

    #[test]
    fn subject_has_severity_and_title_single_line() {
        let mut e = base_event();
        e.title = "line one\nline two".into();
        let s = render_subject(&e);
        assert!(s.contains("WARN"));
        assert!(s.contains("line one"));
        assert!(!s.contains('\n'));
    }

    #[test]
    fn body_renders_content_fields_actions_and_click() {
        let mut e = base_event()
            .with_body("root fs at 92%")
            .with_host("node-a")
            .with_click("https://example.test/change/42");
        e.fields.push(Field {
            key: "mount".into(),
            value: "/".into(),
            inline: true,
        });
        e.actions.push(Action {
            id: "approve".into(),
            label: "Approve cleanup".into(),
            style: ActionStyle::Primary,
            correlation: "42".into(),
        });
        let b = render_body(&e);
        assert!(b.contains("disk filling up"));
        assert!(b.contains("root fs at 92%"));
        assert!(b.contains("Host: node-a"));
        assert!(b.contains("Source: detector:disk"));
        assert!(b.contains("mount: /"));
        assert!(b.contains("- Approve cleanup"));
        assert!(b.contains("Open: https://example.test/change/42"));
    }

    #[test]
    fn body_omits_host_line_when_absent() {
        let b = render_body(&base_event());
        assert!(!b.contains("Host:"));
        assert!(b.contains("Source: detector:disk"));
    }

    #[test]
    fn parse_recipients_splits_on_commas_and_whitespace() {
        let r = parse_recipients("a@x.test, b@y.test  c@z.test");
        assert_eq!(r, vec!["a@x.test", "b@y.test", "c@z.test"]);
        assert!(parse_recipients("   \n  ").is_empty());
        assert!(parse_recipients("").is_empty());
    }

    #[test]
    fn parse_severity_maps_known_and_defaults_to_warn() {
        assert_eq!(parse_severity("Critical"), Severity::Critical);
        assert_eq!(parse_severity("warn"), Severity::Warn);
        assert_eq!(parse_severity("INFO"), Severity::Info);
        assert_eq!(parse_severity("nonsense"), Severity::Warn);
    }

    #[test]
    fn parse_mailbox_accepts_bare_and_named_forms() {
        assert!(parse_mailbox("ops@example.test").is_ok());
        assert!(parse_mailbox("Orca Alerts <ops@example.test>").is_ok());
        assert!(parse_mailbox("\"Orca, Alerts\" <ops@example.test>").is_ok());
        assert!(parse_mailbox("not-an-address").is_err());
        assert!(parse_mailbox("a@b@c").is_err());
        assert!(parse_mailbox("two words@example.test").is_err());
        assert!(parse_mailbox("<@example.test>").is_err());
    }

    #[test]
    fn severity_floor_gate() {
        assert!(!passes_floor(Severity::Info, Severity::Warn));
        assert!(passes_floor(Severity::Warn, Severity::Warn));
        assert!(passes_floor(Severity::Critical, Severity::Warn));
    }
}

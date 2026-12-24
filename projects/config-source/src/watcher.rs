use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use rusqlite::Connection;
use serde::Deserialize;

use crate::repo::{self, DEFAULT_POLL_SECS};
use crate::store::{self, PipelineStep};

static NUDGE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

pub fn nudge() {
    NUDGE.notify_one();
}

fn poll_interval() -> Duration {
    db::pool::Db::process()
        .read(repo::load)
        .ok()
        .flatten()
        .map_or(Duration::from_secs(DEFAULT_POLL_SECS), |r| {
            r.poll_interval()
        })
}

async fn tick() {
    let configured = db::pool::Db::process()
        .read(repo::load)
        .ok()
        .flatten()
        .is_some();
    if !configured {
        return;
    }
    match tokio::task::spawn_blocking(|| crate::sync::sync(crate::sync::WATCHER)).await {
        Ok(Ok(report)) => {
            if let Some(run) = report.run {
                tracing::info!(commit = %report.head, outcome = ?run.outcome, "[config.source] synced");
            }
        }
        Ok(Err(e)) => tracing::warn!("[config.source] sync failed: {e:#}"),
        Err(e) => tracing::warn!("[config.source] sync task failed: {e}"),
    }
}

#[must_use]
pub fn spawn() -> tokio::task::JoinHandle<()> {
    tokio::spawn(async {
        loop {
            tick().await;
            tokio::select! {
                () = NUDGE.notified() => {}
                () = tokio::time::sleep(poll_interval()) => {}
            }
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookVerdict {
    Accepted,
    Ignored(String),
    Refused(String),
}

#[derive(Debug, Clone, Copy)]
pub struct WebhookDelivery<'a> {
    pub signature: Option<&'a str>,
    pub event: Option<&'a str>,
    pub body: &'a [u8],
}

#[derive(Deserialize)]
struct PushEvent {
    #[serde(rename = "ref")]
    reference: String,
    #[serde(default)]
    after: String,
}

fn webhook_key(conn: &Connection, name: &str) -> Result<Option<String>> {
    let reply = secrets::exec_secret_op(
        conn,
        &secrets::Principal::Core,
        &plugin_abi::SecretOp::Get {
            name: name.to_owned(),
        },
    )?;
    Ok(reply.value.filter(|v| !v.is_empty()))
}

pub fn receive(conn: &Connection, delivery: WebhookDelivery<'_>) -> Result<WebhookVerdict> {
    let Some(repo) = repo::load(conn)? else {
        return Ok(WebhookVerdict::Refused(
            "no config repo is configured".to_owned(),
        ));
    };
    let Some(secret) = repo.webhook_secret.as_ref() else {
        return Ok(WebhookVerdict::Refused(
            "the config repo has no webhook secret".to_owned(),
        ));
    };
    let Some(key) = webhook_key(conn, secret.as_str())? else {
        return Ok(WebhookVerdict::Refused(format!(
            "webhook secret `{secret}` has no value"
        )));
    };
    let signature = delivery
        .signature
        .map(|s| s.trim().trim_start_matches("sha256="))
        .unwrap_or_default();
    if !utils::hash::hmac_sha256_hex_matches(key.as_bytes(), delivery.body, signature) {
        return Ok(WebhookVerdict::Refused(
            "the delivery signature does not match".to_owned(),
        ));
    }
    if delivery.event.is_some_and(|e| e != "push") {
        return Ok(WebhookVerdict::Ignored("not a push event".to_owned()));
    }
    let push: PushEvent = serde_json::from_slice(delivery.body)
        .map_err(|e| anyhow::anyhow!("the push payload is not readable: {e}"))?;
    if push.reference != format!("refs/heads/{}", repo.branch) {
        return Ok(WebhookVerdict::Ignored(format!(
            "push to {}, not the configured branch",
            push.reference
        )));
    }
    store::record(
        conn,
        &push.after,
        PipelineStep::Webhook,
        "webhook",
        &push.reference,
    )?;
    nudge();
    Ok(WebhookVerdict::Accepted)
}

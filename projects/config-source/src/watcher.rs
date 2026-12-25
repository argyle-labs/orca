use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Result;
use rusqlite::Connection;
use serde::Deserialize;
use utils::secret::{Secret, SecretRef};

use crate::repo::{self, ConfigRepo, DEFAULT_POLL_SECS};
use crate::store::{self, PipelineStep};

static NUDGE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
static KEY: LazyLock<Mutex<Option<WebhookKey>>> = LazyLock::new(|| Mutex::new(None));
static THROTTLE: LazyLock<Mutex<Throttle>> = LazyLock::new(|| Mutex::new(Throttle::default()));

const KEY_TTL: Duration = Duration::from_mins(1);
pub const DELIVERIES_PER_WINDOW: u32 = 30;
pub const GLOBAL_DELIVERIES_PER_WINDOW: u32 = 300;
pub const TRACKED_ADDRESSES: usize = 4096;
pub const THROTTLE_WINDOW: Duration = Duration::from_mins(1);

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
    let Ok(config) = db::startup::shared_config() else {
        return;
    };
    if !configured {
        return;
    }
    let run =
        tokio::task::spawn_blocking(move || crate::sync::sync(crate::sync::WATCHER, &config.env));
    match run.await {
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

#[derive(Debug, Default)]
pub struct Throttle {
    windows: HashMap<IpAddr, (Instant, u32)>,
    global: Option<(Instant, u32)>,
}

#[must_use]
pub fn bucket(peer: IpAddr) -> IpAddr {
    match peer {
        IpAddr::V4(_) => peer,
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            let mut prefix = [0u16; 8];
            for (slot, seg) in prefix.iter_mut().zip(segments.iter().take(4)) {
                *slot = *seg;
            }
            IpAddr::V6(std::net::Ipv6Addr::from(prefix))
        }
    }
}

fn counted(window: &mut (Instant, u32), now: Instant, limit: u32) -> bool {
    if now.saturating_duration_since(window.0) >= THROTTLE_WINDOW {
        *window = (now, 0);
    }
    window.1 = window.1.saturating_add(1);
    window.1 <= limit
}

impl Throttle {
    pub fn allow(&mut self, peer: IpAddr, now: Instant) -> bool {
        let global = self.global.get_or_insert((now, 0));
        if !counted(global, now, GLOBAL_DELIVERIES_PER_WINDOW) {
            return false;
        }
        let key = bucket(peer);
        if !self.windows.contains_key(&key) && self.windows.len() >= TRACKED_ADDRESSES {
            self.windows
                .retain(|_, (start, _)| now.saturating_duration_since(*start) < THROTTLE_WINDOW);
            if self.windows.len() >= TRACKED_ADDRESSES {
                return false;
            }
        }
        let window = self.windows.entry(key).or_insert((now, 0));
        counted(window, now, DELIVERIES_PER_WINDOW)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookVerdict {
    Accepted(AcceptedPush),
    Ignored(String),
    Refused(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedPush {
    pub delivery: String,
    pub reference: String,
    pub commit: String,
}

#[derive(Debug, Clone, Copy)]
pub struct WebhookDelivery<'a> {
    pub signature: Option<&'a str>,
    pub event: Option<&'a str>,
    pub delivery: Option<&'a str>,
    pub body: &'a [u8],
}

#[derive(Deserialize)]
struct PushRepository {
    #[serde(default)]
    clone_url: String,
    #[serde(default)]
    ssh_url: String,
}

#[derive(Deserialize)]
struct PushEvent {
    #[serde(rename = "ref")]
    reference: String,
    #[serde(default)]
    after: String,
    repository: Option<PushRepository>,
}

#[derive(Debug)]
struct WebhookKey {
    secret: SecretRef,
    key: Secret<String>,
    at: Instant,
}

fn normalized(url: &str) -> String {
    url.trim_end_matches('/')
        .trim_end_matches(".git")
        .to_ascii_lowercase()
}

fn same_repository(repo: &ConfigRepo, sent: Option<&PushRepository>) -> bool {
    let want = normalized(&repo.url);
    sent.is_some_and(|r| {
        [&r.clone_url, &r.ssh_url]
            .iter()
            .any(|u| !u.is_empty() && normalized(u) == want)
    })
}

#[must_use]
pub fn verify(repo: &ConfigRepo, key: &[u8], d: WebhookDelivery<'_>) -> WebhookVerdict {
    let signature = d
        .signature
        .map(|s| s.trim().trim_start_matches("sha256="))
        .unwrap_or_default();
    if !utils::hash::hmac_sha256_hex_matches(key, d.body, signature) {
        return WebhookVerdict::Refused("the delivery signature does not match".to_owned());
    }
    let Some(delivery) = d.delivery.filter(|id| !id.is_empty() && id.len() <= 128) else {
        return WebhookVerdict::Refused("the delivery carries no delivery id".to_owned());
    };
    if d.event.is_some_and(|e| e != "push") {
        return WebhookVerdict::Ignored("not a push event".to_owned());
    }
    let Ok(push) = serde_json::from_slice::<PushEvent>(d.body) else {
        return WebhookVerdict::Refused("the push payload is not readable".to_owned());
    };
    if !same_repository(repo, push.repository.as_ref()) {
        return WebhookVerdict::Refused(
            "the push is for a repository other than the configured config repo".to_owned(),
        );
    }
    if push.reference != format!("refs/heads/{}", repo.branch) {
        return WebhookVerdict::Ignored(
            "push to a branch other than the configured one".to_owned(),
        );
    }
    WebhookVerdict::Accepted(AcceptedPush {
        delivery: delivery.to_owned(),
        reference: push.reference,
        commit: push.after,
    })
}

pub fn record_delivery(conn: &Connection, push: &AcceptedPush) -> Result<bool> {
    if !store::first_delivery(conn, &push.delivery)? {
        return Ok(false);
    }
    store::record(
        conn,
        &push.commit,
        PipelineStep::Webhook,
        "webhook",
        &format!("delivery {} for {}", push.delivery, push.reference),
    )?;
    Ok(true)
}

fn cached_key(secret: &SecretRef) -> Option<Secret<String>> {
    KEY.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .filter(|c| &c.secret == secret && c.at.elapsed() < KEY_TTL)
        .map(|c| c.key.clone())
}

fn webhook_key(conn: &Connection, secret: &SecretRef) -> Result<Option<Secret<String>>> {
    if let Some(key) = cached_key(secret) {
        return Ok(Some(key));
    }
    let reply = secrets::exec_secret_op(
        conn,
        &secrets::Principal::Core,
        &plugin_abi::SecretOp::Get {
            name: secret.as_str().to_owned(),
        },
    )?;
    let key = reply.value.filter(|v| !v.is_empty()).map(Secret::new);
    *KEY.lock().unwrap_or_else(PoisonError::into_inner) = key.as_ref().map(|k| WebhookKey {
        secret: secret.clone(),
        key: k.clone(),
        at: Instant::now(),
    });
    Ok(key)
}

pub fn check(conn: &Connection, d: WebhookDelivery<'_>) -> Result<WebhookVerdict> {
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
    let Some(key) = webhook_key(conn, secret)? else {
        return Ok(WebhookVerdict::Refused(
            "the webhook secret has no value".to_owned(),
        ));
    };
    Ok(verify(&repo, key.expose_secret().as_bytes(), d))
}

pub fn receive(peer: Option<IpAddr>, d: WebhookDelivery<'_>) -> Result<WebhookVerdict> {
    if let Some(ip) = peer
        && !THROTTLE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow(ip, Instant::now())
    {
        return Ok(WebhookVerdict::Refused(
            "too many deliveries from this address".to_owned(),
        ));
    }
    let verdict = db::pool::Db::process().read(|conn| check(conn, d))?;
    if let WebhookVerdict::Accepted(push) = &verdict {
        let first = db::pool::Db::process().write(|conn| record_delivery(conn, push))?;
        if !first {
            return Ok(WebhookVerdict::Ignored("a repeated delivery".to_owned()));
        }
        nudge();
    }
    Ok(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_throttle_tracks_a_bounded_number_of_addresses() {
        let mut throttle = Throttle::default();
        let now = Instant::now();
        for i in 0..TRACKED_ADDRESSES {
            let octets = u32::try_from(i).unwrap().to_be_bytes();
            throttle.windows.insert(
                IpAddr::from([10, octets[1], octets[2], octets[3]]),
                (now, 1),
            );
        }
        let newcomer = IpAddr::from([192, 0, 2, 1]);
        assert!(
            !throttle.allow(newcomer, now),
            "a full map admits no one new"
        );
        assert_eq!(throttle.windows.len(), TRACKED_ADDRESSES);
        let later = now.checked_add(THROTTLE_WINDOW).unwrap();
        assert!(throttle.allow(newcomer, later), "expired windows make room");
        assert_eq!(throttle.windows.len(), 1);
    }
}

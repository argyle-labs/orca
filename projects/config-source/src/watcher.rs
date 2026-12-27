use std::collections::HashMap;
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
pub const FIRST_RETRY: Duration = Duration::from_secs(5);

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

async fn tick() -> bool {
    let configured = db::pool::Db::process()
        .read(repo::load)
        .ok()
        .flatten()
        .is_some();
    let Ok(config) = db::startup::shared_config() else {
        return false;
    };
    if !configured {
        return false;
    }
    let run =
        tokio::task::spawn_blocking(move || crate::sync::sync(crate::sync::WATCHER, &config.env));
    match run.await {
        Ok(Ok(report)) => {
            if let Some(run) = report.run {
                tracing::info!(commit = %report.head, outcome = ?run.outcome, "[config.source] synced");
            }
            false
        }
        Ok(Err(e)) => {
            tracing::warn!("[config.source] sync failed: {e:#}");
            true
        }
        Err(e) => {
            tracing::warn!("[config.source] sync task failed: {e}");
            true
        }
    }
}

#[must_use]
pub fn next_retry(previous: Option<Duration>, failed: bool, poll: Duration) -> Option<Duration> {
    failed.then(|| {
        previous
            .map_or(FIRST_RETRY, |wait| wait.saturating_mul(2))
            .min(poll)
    })
}

#[must_use]
pub fn spawn() -> tokio::task::JoinHandle<()> {
    tokio::spawn(async {
        let mut retry = None;
        loop {
            let failed = tick().await;
            let poll = poll_interval();
            retry = next_retry(retry, failed, poll);
            tokio::select! {
                () = NUDGE.notified() => {}
                () = tokio::time::sleep(retry.unwrap_or(poll)) => {}
            }
        }
    })
}

#[derive(Debug, Default)]
pub struct Throttle {
    windows: HashMap<String, (Instant, u32)>,
    overflow: Option<(Instant, u32)>,
    global: Option<(Instant, u32)>,
}

fn counted(window: &mut (Instant, u32), now: Instant, limit: u32) -> bool {
    if now.saturating_duration_since(window.0) >= THROTTLE_WINDOW {
        *window = (now, 0);
    }
    window.1 = window.1.saturating_add(1);
    window.1 <= limit
}

const TOO_MANY_FAILED: &str = "too many failed deliveries from this address";

impl Throttle {
    fn window(&mut self, client: &str, now: Instant) -> &mut (Instant, u32) {
        let untracked = !self.windows.contains_key(client);
        let overflow_expired = self
            .overflow
            .is_none_or(|(start, _)| now.saturating_duration_since(start) >= THROTTLE_WINDOW);
        if untracked && overflow_expired && self.windows.len() >= TRACKED_ADDRESSES {
            self.windows
                .retain(|_, (start, _)| now.saturating_duration_since(*start) < THROTTLE_WINDOW);
        }
        if untracked && self.windows.len() >= TRACKED_ADDRESSES {
            return self.overflow.get_or_insert((now, 0));
        }
        self.windows.entry(client.to_owned()).or_insert((now, 0))
    }

    pub fn admit(&mut self, client: &str, now: Instant) -> bool {
        counted(self.window(client, now), now, DELIVERIES_PER_WINDOW)
    }

    pub fn refund(&mut self, client: &str, now: Instant) {
        let window = self.window(client, now);
        window.1 = window.1.saturating_sub(1);
    }

    pub fn admit_authentic(&mut self, now: Instant) -> bool {
        let global = self.global.get_or_insert((now, 0));
        counted(global, now, GLOBAL_DELIVERIES_PER_WINDOW)
    }
}

fn locked(throttle: &Mutex<Throttle>) -> std::sync::MutexGuard<'_, Throttle> {
    throttle.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn screened(
    throttle: &Mutex<Throttle>,
    client: &str,
    now: Instant,
    check: impl FnOnce() -> Result<WebhookVerdict>,
    seen: impl FnOnce(&AcceptedPush) -> Result<bool>,
) -> Result<WebhookVerdict> {
    if !locked(throttle).admit(client, now) {
        return Ok(WebhookVerdict::Refused(TOO_MANY_FAILED.to_owned()));
    }
    let verdict = check()?;
    if matches!(verdict, WebhookVerdict::Refused(_)) {
        return Ok(verdict);
    }
    locked(throttle).refund(client, now);
    let WebhookVerdict::Accepted(push) = &verdict else {
        return Ok(verdict);
    };
    if seen(push)? {
        return Ok(WebhookVerdict::Ignored("a repeated delivery".to_owned()));
    }
    if !locked(throttle).admit_authentic(now) {
        return Ok(WebhookVerdict::Refused(
            "too many deliveries to the webhook".to_owned(),
        ));
    }
    Ok(verdict)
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

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct PushRepository {
    #[serde(default)]
    clone_url: String,
    #[serde(default)]
    ssh_url: String,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct PushEvent {
    #[serde(rename = "ref")]
    reference: String,
    #[serde(default)]
    after: String,
    repository: Option<PushRepository>,
}

#[derive(Debug, Clone)]
struct WebhookKey {
    secret: SecretRef,
    key: Option<Secret<String>>,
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

fn cached_key(secret: &SecretRef) -> Option<WebhookKey> {
    KEY.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .filter(|c| &c.secret == secret && c.at.elapsed() < KEY_TTL)
        .cloned()
}

pub type SecretFetch<'a> = &'a dyn Fn(&plugin_abi::SecretOp) -> Result<plugin_abi::SecretReply>;

pub fn webhook_key(secret: &SecretRef, fetch: SecretFetch<'_>) -> Result<Option<Secret<String>>> {
    if let Some(cached) = cached_key(secret) {
        return Ok(cached.key);
    }
    let reply = fetch(&plugin_abi::SecretOp::Get {
        name: secret.as_str().to_owned(),
    })?;
    let key = reply.value.filter(|v| !v.is_empty()).map(Secret::new);
    *KEY.lock().unwrap_or_else(PoisonError::into_inner) = Some(WebhookKey {
        secret: secret.clone(),
        key: key.clone(),
        at: Instant::now(),
    });
    Ok(key)
}

fn judged(
    repo: Option<&ConfigRepo>,
    fetch: SecretFetch<'_>,
    d: WebhookDelivery<'_>,
) -> Result<WebhookVerdict> {
    let Some(repo) = repo else {
        return Ok(WebhookVerdict::Refused(
            "no config repo is configured".to_owned(),
        ));
    };
    let Some(secret) = repo.webhook_secret.as_ref() else {
        return Ok(WebhookVerdict::Refused(
            "the config repo has no webhook secret".to_owned(),
        ));
    };
    let Some(key) = webhook_key(secret, fetch)? else {
        return Ok(WebhookVerdict::Refused(
            "the webhook secret has no value".to_owned(),
        ));
    };
    Ok(verify(repo, key.expose_secret().as_bytes(), d))
}

pub fn check(conn: &Connection, d: WebhookDelivery<'_>) -> Result<WebhookVerdict> {
    judged(
        repo::load(conn)?.as_ref(),
        &|op| secrets::exec_secret_op(conn, &secrets::Principal::Core, op),
        d,
    )
}

pub fn receive(client: &str, d: WebhookDelivery<'_>) -> Result<WebhookVerdict> {
    let db = db::pool::Db::process();
    let verdict = screened(
        &THROTTLE,
        client,
        Instant::now(),
        || {
            let repo = db.read(repo::load)?;
            judged(
                repo.as_ref(),
                &|op| secrets::exec_secret_op_pooled(&secrets::Principal::Core, op),
                d,
            )
        },
        |push| db.read(|conn| store::delivery_seen(conn, &push.delivery)),
    )?;
    let WebhookVerdict::Accepted(push) = &verdict else {
        return Ok(verdict);
    };
    if !db.write(|conn| record_delivery(conn, push))? {
        return Ok(WebhookVerdict::Ignored("a repeated delivery".to_owned()));
    }
    nudge();
    Ok(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_throttle_sends_every_unknown_address_to_one_shared_bucket() {
        let mut throttle = Throttle::default();
        let now = Instant::now();
        for i in 0..TRACKED_ADDRESSES {
            throttle
                .windows
                .insert(format!("10.0.{}.{}", i / 256, i % 256), (now, 1));
        }
        let later = now.checked_add(Duration::from_secs(1)).unwrap();
        let admitted = (0..DELIVERIES_PER_WINDOW * 2)
            .filter(|i| throttle.admit(&format!("192.0.{}.{}", i / 256, i % 256), later))
            .count();
        assert_eq!(
            admitted,
            usize::try_from(DELIVERIES_PER_WINDOW).unwrap(),
            "cycling addresses never earns a fresh budget"
        );
        assert_eq!(throttle.windows.len(), TRACKED_ADDRESSES);
        assert!(throttle.windows.contains_key("10.0.0.0"));
        let expired = later.checked_add(THROTTLE_WINDOW).unwrap();
        assert!(
            throttle.admit("192.0.2.2", expired),
            "expired windows make room"
        );
        assert_eq!(throttle.windows.len(), 1);
    }

    fn push(delivery: &str) -> WebhookVerdict {
        WebhookVerdict::Accepted(AcceptedPush {
            delivery: delivery.to_owned(),
            reference: "refs/heads/main".to_owned(),
            commit: "1".to_owned(),
        })
    }

    #[test]
    fn an_address_over_its_budget_is_refused_before_any_check_runs() {
        let throttle = Mutex::new(Throttle::default());
        let now = Instant::now();
        let checks = std::cell::Cell::new(0);
        let junk = || {
            checks.set(checks.get() + 1);
            Ok(WebhookVerdict::Refused(
                "the delivery signature does not match".to_owned(),
            ))
        };
        for _ in 0..DELIVERIES_PER_WINDOW * 2 {
            screened(&throttle, "192.0.2.80", now, junk, |_| Ok(false)).unwrap();
        }
        assert_eq!(checks.get(), DELIVERIES_PER_WINDOW);
    }

    #[test]
    fn authentic_deliveries_never_spend_their_address_budget() {
        let throttle = Mutex::new(Throttle::default());
        let now = Instant::now();
        for i in 0..DELIVERIES_PER_WINDOW * 2 {
            let id = format!("d-{i}");
            let verdict = screened(
                &throttle,
                "192.0.2.80",
                now,
                || Ok(push(&id)),
                |_| Ok(false),
            )
            .unwrap();
            assert_eq!(verdict, push(&id));
        }
    }

    #[test]
    fn replays_and_ignored_events_never_spend_the_global_budget() {
        let throttle = Mutex::new(Throttle::default());
        let now = Instant::now();
        for _ in 0..GLOBAL_DELIVERIES_PER_WINDOW {
            let replay = screened(
                &throttle,
                "192.0.2.81",
                now,
                || Ok(push("d-1")),
                |_| Ok(true),
            )
            .unwrap();
            assert!(matches!(replay, WebhookVerdict::Ignored(_)));
            let ignored = screened(
                &throttle,
                "192.0.2.81",
                now,
                || Ok(WebhookVerdict::Ignored("not a push event".to_owned())),
                |_| Ok(false),
            )
            .unwrap();
            assert!(matches!(ignored, WebhookVerdict::Ignored(_)));
        }
        let fresh = screened(
            &throttle,
            "192.0.2.81",
            now,
            || Ok(push("d-2")),
            |_| Ok(false),
        )
        .unwrap();
        assert_eq!(fresh, push("d-2"));
    }

    #[test]
    fn a_missing_webhook_key_is_cached_for_its_ttl() {
        let secret = SecretRef::parse("config-repo.webhook").unwrap();
        let fetches = std::cell::Cell::new(0);
        let fetch = |_: &plugin_abi::SecretOp| {
            fetches.set(fetches.get() + 1);
            Ok(plugin_abi::SecretReply::default())
        };
        for _ in 0..5 {
            assert!(webhook_key(&secret, &fetch).unwrap().is_none());
        }
        assert_eq!(fetches.get(), 1);
    }

    #[test]
    fn one_address_never_spends_the_whole_webhook_budget() {
        let mut throttle = Throttle::default();
        let now = Instant::now();
        let admitted = (0..GLOBAL_DELIVERIES_PER_WINDOW * 2)
            .filter(|_| throttle.admit("198.51.100.7", now))
            .count();
        assert_eq!(admitted, usize::try_from(DELIVERIES_PER_WINDOW).unwrap());
        assert!(throttle.admit("203.0.113.9", now));
        assert!(throttle.admit_authentic(now));
    }

    #[test]
    fn a_failed_sync_retries_sooner_backing_off_to_the_poll() {
        let poll = Duration::from_mins(1);
        let first = next_retry(None, true, poll);
        assert_eq!(first, Some(FIRST_RETRY));
        let second = next_retry(first, true, poll);
        assert_eq!(second, Some(FIRST_RETRY * 2));
        assert_eq!(next_retry(Some(poll), true, poll), Some(poll));
        assert_eq!(next_retry(second, false, poll), None);
    }
}

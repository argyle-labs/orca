use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinHandle;
use tracing::debug;
use utils::BoxFuture;
use utils::shutdown::{ShutdownWake, sleep_or_shutdown};

pub use utils::shutdown::{shutdown, token as shutdown_token};

pub type TickFn = Box<dyn Fn() -> BoxFuture<'static, anyhow::Result<()>> + Send + Sync>;

pub type StatefulTick<S> = for<'a> fn(&'a mut S) -> BoxFuture<'a, anyhow::Result<()>>;

#[derive(Clone, Copy, Debug)]
pub struct PeriodicSpec {
    pub name: &'static str,
    pub initial_delay: Duration,
    pub interval: Duration,
    pub record: Record,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    Every,
    FailuresAndChanges,
}

impl Record {
    const fn wants(self, ok: bool, previous: Option<bool>) -> bool {
        match self {
            Self::Every => true,
            Self::FailuresAndChanges => !ok || !matches!(previous, Some(true)),
        }
    }
}

static DAEMON_KEY: std::sync::OnceLock<contract::invocation_scope::DaemonKey> =
    std::sync::OnceLock::new();

pub fn init() -> Result<(), contract::invocation_scope::KeyStolen> {
    if DAEMON_KEY.get().is_some() {
        return Ok(());
    }
    let key = contract::invocation_scope::DaemonKey::claim()
        .ok_or(contract::invocation_scope::KeyStolen("daemon"))?;
    drop(DAEMON_KEY.set(key));
    Ok(())
}

#[must_use]
pub fn daemon_ready() -> bool {
    DAEMON_KEY.get().is_some()
}

pub(crate) fn daemon_key() -> Option<&'static contract::invocation_scope::DaemonKey> {
    let key = DAEMON_KEY.get();
    if key.is_none() {
        tracing::error!("daemon key not initialized; refusing to start daemon task");
    }
    key
}

#[must_use]
pub fn spawn(spec: PeriodicSpec, tick: TickFn) -> JoinHandle<()> {
    spawn_stateful(spec, tick, call_tick)
}

fn call_tick(tick: &mut TickFn) -> BoxFuture<'_, anyhow::Result<()>> {
    tick()
}

#[must_use]
pub fn spawn_blocking<F>(spec: PeriodicSpec, tick: F) -> JoinHandle<()>
where
    F: Fn() -> anyhow::Result<()> + Send + Sync + 'static,
{
    let tick = Arc::new(tick);
    spawn(
        spec,
        boxed(move || {
            let tick = Arc::clone(&tick);
            async move { utils::task::blocking(move || spec.name.to_owned(), move || tick()).await? }
        }),
    )
}

#[must_use]
pub fn spawn_stateful<S: Send + 'static>(
    spec: PeriodicSpec,
    mut state: S,
    tick: StatefulTick<S>,
) -> JoinHandle<()> {
    let Some(key) = daemon_key() else {
        return tokio::spawn(async {});
    };
    tokio::spawn(key.scope(async move {
        if !spec.initial_delay.is_zero()
            && sleep_or_shutdown(spec.initial_delay).await == ShutdownWake::Shutdown
        {
            return;
        }
        let mut previous = None;
        loop {
            previous = Some(run_one(spec, tick(&mut state), previous).await);
            if sleep_or_shutdown(spec.interval).await == ShutdownWake::Shutdown {
                return;
            }
        }
    }))
}

async fn run_one(
    spec: PeriodicSpec,
    tick: BoxFuture<'_, anyhow::Result<()>>,
    previous: Option<bool>,
) -> bool {
    let name = spec.name;
    let started_iso = utils::time::now_rfc3339();
    let t0 = std::time::Instant::now();

    let outcome = tick.await;

    let finished_iso = utils::time::now_rfc3339();
    let duration_ms = i64::try_from(t0.elapsed().as_millis()).unwrap_or(i64::MAX);
    let error = outcome.as_ref().err().map(|e| format!("{e:#}"));

    if let Err(e) = &outcome {
        debug!("[{name}] tick: {e:#}");
    }

    let ok = outcome.is_ok();
    if spec.record.wants(ok, previous)
        && let Err(e) = record_run(
            name,
            &started_iso,
            &finished_iso,
            error.as_deref(),
            duration_ms,
        )
    {
        debug!("[{name}] record_run: {e:#}");
    }
    ok
}

fn record_run(
    name: &str,
    started_at: &str,
    finished_at: &str,
    error: Option<&str>,
    duration_ms: i64,
) -> anyhow::Result<()> {
    let ok = error.is_none();
    db::pool::Db::process().write(|conn| {
        db::scheduler_runs::record(
            conn,
            db::scheduler_runs::RunRecord {
                job_name: name,
                started_at,
                finished_at,
                ok,
                error,
                duration_ms,
            },
        )
    })?;
    Ok(())
}

pub fn boxed<F, Fut>(f: F) -> TickFn
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    Box::new(move || Box::pin(f()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn ticks_run_as_daemon_tasks() {
        init().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = spawn(
            PeriodicSpec {
                name: "daemon-scope-test",
                initial_delay: Duration::ZERO,
                interval: Duration::from_hours(1),
                record: Record::Every,
            },
            boxed(move || {
                let tx = tx.clone();
                async move {
                    tx.send(contract::invocation_scope::in_daemon_task()).ok();
                    Ok(())
                }
            }),
        );
        assert_eq!(rx.recv().await, Some(true));
        assert!(!contract::invocation_scope::in_daemon_task());
        handle.abort();
    }
}

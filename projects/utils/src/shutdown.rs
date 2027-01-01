use std::sync::OnceLock;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub fn token() -> &'static CancellationToken {
    static TOKEN: OnceLock<CancellationToken> = OnceLock::new();
    TOKEN.get_or_init(CancellationToken::new)
}

pub fn tracker() -> &'static TaskTracker {
    static TRACKER: OnceLock<TaskTracker> = OnceLock::new();
    TRACKER.get_or_init(TaskTracker::new)
}

pub fn shutdown() {
    token().cancel();
    tracker().close();
}

#[must_use]
pub fn is_shutting_down() -> bool {
    token().is_cancelled()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ShutdownWake {
    Elapsed,
    Shutdown,
}

pub async fn sleep_or_shutdown(d: Duration) -> ShutdownWake {
    tokio::select! {
        () = tokio::time::sleep(d) => ShutdownWake::Elapsed,
        () = token().cancelled() => ShutdownWake::Shutdown,
    }
}

pub async fn drain(timeout: Duration) -> bool {
    shutdown();
    tokio::time::timeout(timeout, tracker().wait())
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tracked_task_holding_a_write_completes_before_drain_returns() {
        let token = CancellationToken::new();
        let tracker = TaskTracker::new();
        let data = std::sync::Arc::new(tokio::sync::Mutex::new(0u32));

        let child_token = token.clone();
        let child_data = std::sync::Arc::clone(&data);
        tracker.spawn(async move {
            let mut guard = child_data.lock().await;
            tokio::select! {
                () = child_token.cancelled() => {}
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
            *guard = 42;
        });

        token.cancel();
        tracker.close();
        let drained = tokio::time::timeout(Duration::from_secs(2), tracker.wait())
            .await
            .is_ok();
        assert!(drained, "tracker.wait() should complete within timeout");
        assert_eq!(*data.lock().await, 42, "write must have completed");
    }

    #[tokio::test]
    async fn drain_times_out_when_task_never_finishes() {
        let tracker = TaskTracker::new();
        tracker.spawn(async {
            std::future::pending::<()>().await;
        });
        tracker.close();
        let drained = tokio::time::timeout(Duration::from_millis(100), tracker.wait())
            .await
            .is_ok();
        assert!(!drained, "wait() must not complete for a never-ending task");
    }

    #[tokio::test]
    async fn token_cancellation_is_sticky_for_late_subscribers() {
        let token = CancellationToken::new();
        token.cancel();
        tokio::time::timeout(Duration::from_millis(100), token.cancelled())
            .await
            .expect("late subscriber sees sticky cancellation");
    }
}

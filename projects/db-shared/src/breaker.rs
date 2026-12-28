use std::future::Future;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{PoolPolicy, StoreError};

#[derive(Debug)]
pub(crate) struct Breaker {
    policy: PoolPolicy,
    epoch: Instant,
    consecutive_failures: AtomicU32,
    open_until_ms: AtomicU64,
}

impl Breaker {
    pub(crate) fn new(policy: PoolPolicy) -> Self {
        Self {
            policy,
            epoch: Instant::now(),
            consecutive_failures: AtomicU32::new(0),
            open_until_ms: AtomicU64::new(0),
        }
    }

    pub(crate) async fn guard<T>(
        &self,
        work: impl Future<Output = Result<T, StoreError>> + Send,
    ) -> Result<T, StoreError> {
        if self.elapsed_ms() < self.open_until_ms.load(Ordering::Acquire) {
            return Err(StoreError::CircuitOpen);
        }
        let outcome = tokio::time::timeout(self.policy.statement_timeout, work)
            .await
            .unwrap_or(Err(StoreError::StatementTimeout(
                self.policy.statement_timeout,
            )));
        match &outcome {
            Ok(_) => self.consecutive_failures.store(0, Ordering::Release),
            Err(error) if error.trips_breaker() => self.record_failure(),
            Err(_) => {}
        }
        outcome
    }

    fn record_failure(&self) {
        let failures = self
            .consecutive_failures
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        if failures >= self.policy.breaker_threshold {
            let reopen_at = self
                .elapsed_ms()
                .saturating_add(millis(self.policy.breaker_cooldown));
            self.open_until_ms.store(reopen_at, Ordering::Release);
            self.consecutive_failures.store(0, Ordering::Release);
            tracing::warn!(cooldown = ?self.policy.breaker_cooldown, "store circuit opened");
        }
    }

    fn elapsed_ms(&self) -> u64 {
        millis(self.epoch.elapsed())
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tight_policy() -> PoolPolicy {
        PoolPolicy {
            breaker_threshold: 2,
            breaker_cooldown: Duration::from_secs(60),
            ..PoolPolicy::default()
        }
    }

    #[tokio::test]
    async fn opens_after_threshold_and_fails_fast() {
        let breaker = Breaker::new(tight_policy());
        let timeout = || async { Err::<(), _>(StoreError::AcquireTimeout(Duration::ZERO)) };
        assert!(breaker.guard(timeout()).await.is_err());
        assert!(breaker.guard(timeout()).await.is_err());
        assert!(matches!(
            breaker.guard(async { Ok(()) }).await,
            Err(StoreError::CircuitOpen)
        ));
    }

    #[tokio::test]
    async fn caller_errors_do_not_trip() {
        let breaker = Breaker::new(tight_policy());
        for _ in 0..3 {
            let refused = breaker
                .guard(async { Err::<(), _>(StoreError::PlaceholderOrder(2)) })
                .await;
            assert!(matches!(refused, Err(StoreError::PlaceholderOrder(2))));
        }
        assert!(breaker.guard(async { Ok(()) }).await.is_ok());
    }
}

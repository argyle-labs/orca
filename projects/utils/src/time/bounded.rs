use std::fmt::{self, Display};
use std::future::Future;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedOut {
    pub what: String,
    pub after: Duration,
}

impl Display for TimedOut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} timed out after {:?}", self.what, self.after)
    }
}

impl std::error::Error for TimedOut {}

pub async fn bounded<T>(
    after: Duration,
    what: impl Display,
    fut: impl Future<Output = T>,
) -> Result<T, TimedOut> {
    tokio::time::timeout(after, fut)
        .await
        .map_err(|_| TimedOut {
            what: what.to_string(),
            after,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn completes_within_bound() {
        assert_eq!(
            bounded(Duration::from_secs(1), "fast", async { 7 }).await,
            Ok(7)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn elapsed_names_what_and_bound() {
        let err = bounded(
            Duration::from_secs(2),
            "handshake",
            std::future::pending::<()>(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "handshake timed out after 2s");
        assert_eq!(err.after, Duration::from_secs(2));
    }
}

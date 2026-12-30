pub async fn blocking<T: Send + 'static>(
    label: impl FnOnce() -> String + Send,
    f: impl FnOnce() -> T + Send + 'static,
) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| anyhow::anyhow!("{} task panicked: {e}", label()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blocking_returns_the_closure_value() {
        assert_eq!(blocking(|| "sum".to_owned(), || 1 + 1).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn blocking_labels_a_panic() {
        let err = blocking(|| "explode".to_owned(), || panic!("boom"))
            .await
            .unwrap_err();
        assert!(
            err.to_string().starts_with("explode task panicked"),
            "{err}"
        );
    }
}

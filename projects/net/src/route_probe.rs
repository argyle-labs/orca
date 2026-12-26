const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

pub async fn probe_http(url: &str, insecure: bool) -> bool {
    probe_with(crate::http::shared(), url, insecure).await
}

async fn probe_with(client: &crate::http::Client, url: &str, insecure: bool) -> bool {
    if client.ready(insecure).await.is_err() {
        return false;
    }
    match client
        .get(url)
        .insecure(insecure)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await
    {
        Ok(_) | Err(crate::http::HttpError::Status { .. }) => true,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn probe_budget_excludes_a_slow_client_build() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let (client, gate, done) = crate::http::gated_client(Some(PROBE_TIMEOUT * 10));
        let url = server.uri();
        let mut probe = std::pin::pin!(probe_with(&client, &url, false));
        let poll = |cx: &mut std::task::Context<'_>| {
            std::task::Poll::Ready(probe.as_mut().poll(cx).is_pending())
        };
        let mut poll = poll;
        assert!(std::future::poll_fn(&mut poll).await, "build is gated");
        tokio::time::advance(PROBE_TIMEOUT * 2).await;
        assert!(
            std::future::poll_fn(&mut poll).await,
            "a build outlasting the probe budget is still awaited"
        );
        gate.send(()).unwrap();
        done.notified().await;
        tokio::time::resume();
        assert!(probe.await);
    }
}

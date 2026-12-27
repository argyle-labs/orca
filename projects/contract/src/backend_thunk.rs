use std::sync::Arc;
use utils::json::JsonRpcValue;

pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            JsonRpcValue,
            Option<crate::invocation_scope::BackendCall>,
        ) -> Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync
        + 'static,
>;

pub(crate) fn call_backend<R: serde::de::DeserializeOwned + Send + 'static>(
    invoke: &InvokeThunk,
    domain: &'static str,
    name: &str,
    op: &'static str,
    args: serde_json::Result<JsonRpcValue>,
) -> crate::BoxFuture<'static, anyhow::Result<R>> {
    let invoke = Arc::clone(invoke);
    let name = name.to_owned();
    Box::pin(async move {
        let args = args?;
        let call = crate::invocation_scope::capture(domain, &name);
        let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
            .await
            .map_err(|e| anyhow::anyhow!("{domain} '{name}' {op} task panicked: {e}"))?
            .map_err(|e| {
                anyhow::anyhow!(
                    "{domain} '{name}' {op} failed: {}",
                    crate::render_invoke_error(&e)
                )
            })?;
        serde_json::from_value(out)
            .map_err(|e| anyhow::anyhow!("{domain} '{name}' {op} returned invalid JSON: {e}"))
    })
}

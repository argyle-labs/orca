use std::sync::Arc;
use utils::json::JsonRpcValue;

use crate::invocation_scope::BackendCall;

pub type InvokeThunk = Arc<
    dyn Fn(&str, JsonRpcValue, Option<BackendCall>) -> Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync
        + 'static,
>;

pub(crate) type IgnoredReply = serde::de::IgnoredAny;

pub(crate) fn encode_arg<T: serde::Serialize + ?Sized>(
    value: &T,
) -> serde_json::Result<JsonRpcValue> {
    serde_json::to_value(value)
}

pub(crate) fn named_args<const N: usize>(
    fields: [(&str, serde_json::Result<JsonRpcValue>); N],
) -> serde_json::Result<JsonRpcValue> {
    fields
        .into_iter()
        .map(|(key, value)| value.map(|value| (key.to_owned(), value)))
        .collect::<serde_json::Result<serde_json::Map<_, _>>>()
        .map(JsonRpcValue::Object)
}

pub(crate) fn default_on_error<T: Default>(error: impl std::fmt::Display) -> T {
    tracing::debug!("{error:#}");
    T::default()
}

fn encoded(
    domain: &str,
    name: &str,
    op: &str,
    args: serde_json::Result<JsonRpcValue>,
) -> anyhow::Result<JsonRpcValue> {
    args.map_err(|e| anyhow::anyhow!("{domain} '{name}' {op} encode args: {e}"))
}

fn exchange<R: serde::de::DeserializeOwned>(
    invoke: &InvokeThunk,
    domain: &str,
    name: &str,
    op: &'static str,
    args: JsonRpcValue,
    call: Option<BackendCall>,
) -> anyhow::Result<R> {
    let out = invoke(op, args, call).map_err(|e| {
        anyhow::anyhow!(
            "{domain} '{name}' {op} failed: {}",
            crate::render_invoke_error(&e)
        )
    })?;
    serde_json::from_value(out)
        .map_err(|e| anyhow::anyhow!("{domain} '{name}' {op} returned invalid JSON: {e}"))
}

pub(crate) fn call_backend<R: serde::de::DeserializeOwned + Send + 'static>(
    invoke: &InvokeThunk,
    domain: &'static str,
    name: &str,
    op: &'static str,
    args: serde_json::Result<JsonRpcValue>,
) -> crate::BoxFuture<'static, anyhow::Result<R>> {
    let invoke = Arc::clone(invoke);
    let name = name.to_owned();
    let args = encoded(domain, &name, op, args);
    Box::pin(async move {
        let args = args?;
        let call = crate::invocation_scope::capture(domain, &name);
        let target = name.clone();
        tokio::task::spawn_blocking(move || exchange(&invoke, domain, &target, op, args, call))
            .await
            .map_err(|e| anyhow::anyhow!("{domain} '{name}' {op} task panicked: {e}"))?
    })
}

pub(crate) fn call_backend_blocking<R: serde::de::DeserializeOwned>(
    invoke: &InvokeThunk,
    domain: &'static str,
    name: &str,
    op: &'static str,
    args: serde_json::Result<JsonRpcValue>,
) -> anyhow::Result<R> {
    let args = encoded(domain, name, op, args)?;
    exchange(
        invoke,
        domain,
        name,
        op,
        args,
        crate::invocation_scope::capture(domain, name),
    )
}

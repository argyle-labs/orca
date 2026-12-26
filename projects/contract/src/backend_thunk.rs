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

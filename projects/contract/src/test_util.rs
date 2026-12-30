use crate::{PeerRef, RemoteCallOrigin, RemoteExec};
use utils::json::JsonRpcValue;

pub struct Silent;

#[async_trait::async_trait]
impl RemoteExec for Silent {
    async fn peers(&self) -> anyhow::Result<Vec<PeerRef>> {
        Ok(vec![PeerRef {
            id: "peer-a".into(),
            name: "alpha".into(),
            is_local: false,
        }])
    }

    async fn exec(
        &self,
        _peer: &str,
        _tool: &str,
        _args: JsonRpcValue,
        _origin: RemoteCallOrigin,
    ) -> anyhow::Result<JsonRpcValue> {
        std::future::pending().await
    }
}

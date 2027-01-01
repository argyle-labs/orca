use crate::handler::{Caller, RaftHandler};
use crate::protocol::{RaftRequest, RaftResponse};
use crate::tls_transport::{read_request, read_response_unless_closed, write_request};
use crate::transport::CALL_TIMEOUT;
use anyhow::Context;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};
use wire::framing::write_frame;

const MAX_CONNECTIONS: usize = 16;
const IDLE_TIMEOUT: Duration = Duration::from_mins(1);

pub(crate) fn serve(path: &Path, handler: Arc<RaftHandler>) -> anyhow::Result<JoinHandle<()>> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        Ok(()) | Err(_) => {}
    }
    let listener = UnixListener::bind(path)
        .with_context(|| format!("bind operator socket {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    let owner = std::fs::metadata(path)?.uid();
    Ok(tokio::spawn(accept_loop(listener, owner, handler)))
}

async fn accept_loop(listener: UnixListener, owner: u32, handler: Arc<RaftHandler>) {
    let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let Ok(permit) = Arc::clone(&limit).try_acquire_owned() else { continue };
                let handler = Arc::clone(&handler);
                connections.spawn(async move {
                    if let Err(error) = exchange_requests(stream, owner, &handler).await {
                        tracing::debug!(error = %format!("{error:#}"), "[raft] operator connection closed");
                    }
                    drop(permit);
                });
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

async fn exchange_requests(
    mut stream: UnixStream,
    owner: u32,
    handler: &RaftHandler,
) -> anyhow::Result<()> {
    let uid = stream.peer_cred()?.uid();
    anyhow::ensure!(uid == owner, "operator socket refused uid {uid}");
    loop {
        let request = tokio::time::timeout(IDLE_TIMEOUT, read_request(&mut stream))
            .await
            .context("operator connection idle")??;
        let response = handler.handle(&Caller::Operator, request).await;
        tokio::time::timeout(
            CALL_TIMEOUT,
            write_frame(&mut stream, &serde_json::to_vec(&response)?),
        )
        .await
        .context("operator response write timed out")??;
    }
}

pub(crate) async fn call(path: &Path, request: RaftRequest) -> anyhow::Result<RaftResponse> {
    let exchange = async {
        let mut stream = UnixStream::connect(path)
            .await
            .with_context(|| format!("connect {}", path.display()))?;
        write_request(&mut stream, &request).await?;
        read_response_unless_closed(&mut stream)
            .await?
            .context("the daemon closed the operator connection")
    };
    utils::time::bounded(CALL_TIMEOUT, "call", exchange).await?
}

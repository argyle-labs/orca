use crate::handler::{Caller, RaftHandler};
use crate::protocol::{RaftRequest, RaftResponse};
use crate::tls_transport::{RaftTls, TlsConn};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub enum RaftTransport {
    InProcess(InProcessRouter),
    Tls(RaftTls),
}

#[derive(Clone, Default)]
pub struct InProcessRouter {
    routes: Arc<Mutex<HashMap<String, Arc<RaftHandler>>>>,
}

impl fmt::Debug for InProcessRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InProcessRouter").finish_non_exhaustive()
    }
}

impl InProcessRouter {
    fn route(&self, addr: &str) -> Option<Arc<RaftHandler>> {
        self.routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(addr)
            .cloned()
    }

    fn set_route(&self, addr: &str, handler: Option<Arc<RaftHandler>>) {
        let mut routes = self.routes.lock().unwrap_or_else(PoisonError::into_inner);
        match handler {
            Some(handler) => routes.insert(addr.to_owned(), handler),
            None => routes.remove(addr),
        };
    }
}

#[derive(Debug)]
pub(crate) enum Conn {
    InProcess {
        router: InProcessRouter,
        addr: String,
    },
    Tls(Box<TlsConn>),
}

pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(10);

type PendingResponse<'a> = Pin<Box<dyn Future<Output = anyhow::Result<RaftResponse>> + Send + 'a>>;

impl Conn {
    pub(crate) fn call(&mut self, request: RaftRequest) -> PendingResponse<'_> {
        Box::pin(async move {
            let exchange = async {
                match self {
                    Self::InProcess { router, addr } => {
                        let handler = router
                            .route(addr)
                            .ok_or_else(|| anyhow::anyhow!("{addr} unreachable"))?;
                        Ok(handler.handle(&Caller::Operator, request).await)
                    }
                    Self::Tls(conn) => conn.call(request).await,
                }
            };
            tokio::time::timeout(CALL_TIMEOUT, exchange)
                .await
                .map_err(|_| anyhow::anyhow!("call timed out after {CALL_TIMEOUT:?}"))?
        })
    }
}

#[derive(Debug)]
pub(crate) enum Serving {
    InProcess {
        router: InProcessRouter,
        addr: String,
    },
    Tls(JoinHandle<()>),
}

impl Serving {
    pub(crate) async fn stop(&mut self) {
        match self {
            Self::InProcess { router, addr } => router.set_route(addr, None),
            Self::Tls(task) => {
                task.abort();
                drop(task.await);
            }
        }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        match self {
            Self::InProcess { router, addr } => router.set_route(addr, None),
            Self::Tls(task) => task.abort(),
        }
    }
}

impl RaftTransport {
    pub(crate) fn connect(&self, addr: &str) -> Conn {
        match self {
            Self::InProcess(router) => Conn::InProcess {
                router: router.clone(),
                addr: addr.to_owned(),
            },
            Self::Tls(tls) => Conn::Tls(Box::new(tls.connect(addr))),
        }
    }

    pub(crate) async fn serve(
        &self,
        addr: &str,
        handler: Arc<RaftHandler>,
    ) -> anyhow::Result<(Serving, String)> {
        match self {
            Self::InProcess(router) => {
                router.set_route(addr, Some(handler));
                let serving = Serving::InProcess {
                    router: router.clone(),
                    addr: addr.to_owned(),
                };
                Ok((serving, addr.to_owned()))
            }
            Self::Tls(tls) => {
                let (task, bound) = tls.serve(addr, handler).await?;
                Ok((Serving::Tls(task), bound))
            }
        }
    }
}

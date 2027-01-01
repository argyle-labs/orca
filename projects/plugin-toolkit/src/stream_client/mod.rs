mod socket_io;

pub use socket_io::{SocketIo, SocketIoReply};

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};
use tokio_util::sync::CancellationToken;

pub type Steps<P> = Vec<Step<<P as StreamProtocol>::In, <P as StreamProtocol>::Reply>>;

pub trait StreamProtocol: Send + 'static {
    type In: Send + 'static;
    type Out: Send + 'static;
    type Reply: Send + 'static;

    fn endpoint(&self, url: &str) -> Result<String>;

    fn reset(&mut self) -> Vec<Message>;

    fn decode(&mut self, frame: Message) -> Result<Steps<Self>>;

    fn encode(&mut self, out: Self::Out, request: Option<u64>) -> Result<Message>;

    fn silence_limit(&self) -> Option<Duration>;
}

#[derive(Debug)]
pub enum Step<I, R> {
    Ready,
    Event(I),
    Reply { request: u64, reply: R },
    Send(Message),
    Restart(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TlsTrust {
    #[default]
    Verify,
    AcceptInvalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectBackoff {
    pub initial: Duration,
    pub max: Duration,
}

impl ReconnectBackoff {
    fn delay(self, attempt: u32) -> Duration {
        self.initial
            .saturating_mul(2_u32.saturating_pow(attempt.min(16)))
            .min(self.max)
    }
}

#[derive(Debug, Clone)]
pub struct StreamConfig {
    pub url: String,
    pub tls: TlsTrust,
    pub connect_timeout: Duration,
    pub backoff: ReconnectBackoff,
    pub inbound_capacity: usize,
    pub outbound_capacity: usize,
}

impl StreamConfig {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            tls: TlsTrust::Verify,
            connect_timeout: Duration::from_secs(20),
            backoff: ReconnectBackoff {
                initial: Duration::from_millis(500),
                max: Duration::from_secs(30),
            },
            inbound_capacity: 256,
            outbound_capacity: 64,
        }
    }

    #[must_use]
    pub const fn tls(mut self, tls: TlsTrust) -> Self {
        self.tls = tls;
        self
    }

    #[must_use]
    pub const fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    #[must_use]
    pub const fn backoff(mut self, backoff: ReconnectBackoff) -> Self {
        self.backoff = backoff;
        self
    }
}

enum Command<P: StreamProtocol> {
    Send(P::Out),
    Request(P::Out, oneshot::Sender<P::Reply>),
}

pub struct StreamClient<P: StreamProtocol> {
    commands: mpsc::Sender<Command<P>>,
    events: mpsc::Receiver<P::In>,
    cancel: CancellationToken,
}

impl<P: StreamProtocol> std::fmt::Debug for StreamClient<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamClient").finish_non_exhaustive()
    }
}

impl<P: StreamProtocol> Drop for StreamClient<P> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl<P: StreamProtocol> StreamClient<P> {
    pub async fn connect(
        cfg: StreamConfig,
        protocol: P,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let cancel = cancel.child_token();
        let (commands, command_rx) = mpsc::channel(cfg.outbound_capacity.max(1));
        let (event_tx, events) = mpsc::channel(cfg.inbound_capacity.max(1));
        let (ready_tx, ready_rx) = oneshot::channel();
        let timeout = cfg.connect_timeout;
        let url = cfg.url.clone();
        let session = StreamSession {
            cfg,
            protocol,
            commands: command_rx,
            events: event_tx,
            pending: HashMap::new(),
            next_request: 0,
            cancel: cancel.clone(),
        };
        tokio::spawn(session.run(ready_tx));
        let client = Self {
            commands,
            events,
            cancel,
        };
        match tokio::time::timeout(timeout, ready_rx).await {
            Ok(Ok(Ok(()))) => Ok(client),
            Ok(Ok(Err(e))) => Err(e.context(format!("connect to {url}"))),
            Ok(Err(_)) => bail!("connect to {url}: the stream closed before it was ready"),
            Err(_) => bail!("connect to {url}: not ready within {timeout:?}"),
        }
    }

    pub async fn send(&self, out: P::Out) -> Result<()> {
        self.commands
            .send(Command::Send(out))
            .await
            .map_err(|_| anyhow!("the stream is closed"))
    }

    pub async fn request(&self, out: P::Out, timeout: Duration) -> Result<P::Reply> {
        let (tx, rx) = oneshot::channel();
        let exchange = async {
            self.commands
                .send(Command::Request(out, tx))
                .await
                .map_err(|_| anyhow!("the stream is closed"))?;
            rx.await
                .map_err(|_| anyhow!("the connection dropped before the reply"))
        };
        tokio::time::timeout(timeout, exchange)
            .await
            .map_err(|_| anyhow!("no reply within {timeout:?}"))?
    }

    pub async fn next_event(&mut self) -> Option<P::In> {
        tokio::select! {
            () = self.cancel.cancelled() => None,
            event = self.events.recv() => event,
        }
    }
}

struct StreamSession<P: StreamProtocol> {
    cfg: StreamConfig,
    protocol: P,
    commands: mpsc::Receiver<Command<P>>,
    events: mpsc::Sender<P::In>,
    pending: HashMap<u64, oneshot::Sender<P::Reply>>,
    next_request: u64,
    cancel: CancellationToken,
}

impl<P: StreamProtocol> StreamSession<P> {
    async fn run(mut self, ready: oneshot::Sender<Result<()>>) {
        let mut ready = Some(ready);
        let mut attempt = 0_u32;
        loop {
            let mut went_live = false;
            let outcome = self.connection(&mut ready, &mut went_live).await;
            self.pending.clear();
            if self.cancel.is_cancelled() {
                return;
            }
            let error = outcome.err().unwrap_or_else(|| anyhow!("the stream ended"));
            if let Some(tx) = ready.take() {
                tx.send(Err(error)).ok();
                return;
            }
            attempt = if went_live {
                0
            } else {
                attempt.saturating_add(1)
            };
            let delay = self.cfg.backoff.delay(attempt);
            tracing::warn!(url = %self.cfg.url, error = %format!("{error:#}"), ?delay, "stream lost; reconnecting");
            tokio::select! {
                () = self.cancel.cancelled() => return,
                () = tokio::time::sleep(delay) => {}
            }
        }
    }

    fn connector(&self) -> Result<Option<Connector>> {
        match self.cfg.tls {
            TlsTrust::Verify => Ok(None),
            TlsTrust::AcceptInvalid => Ok(Some(Connector::NativeTls(
                native_tls::TlsConnector::builder()
                    .danger_accept_invalid_certs(true)
                    .danger_accept_invalid_hostnames(true)
                    .build()
                    .context("build the TLS connector")?,
            ))),
        }
    }

    async fn connection(
        &mut self,
        ready: &mut Option<oneshot::Sender<Result<()>>>,
        went_live: &mut bool,
    ) -> Result<()> {
        let endpoint = self.protocol.endpoint(&self.cfg.url)?;
        let connector = self.connector()?;
        let (socket, _) = tokio::select! {
            () = self.cancel.cancelled() => return Ok(()),
            socket = connect_async_tls_with_config(endpoint, None, false, connector) => socket?,
        };
        let (mut sink, mut stream) = socket.split();
        for frame in self.protocol.reset() {
            sink.send(frame).await?;
        }
        let mut heard = Instant::now();
        loop {
            let silence = self.protocol.silence_limit().map(|limit| heard + limit);
            tokio::select! {
                () = self.cancel.cancelled() => {
                    sink.close().await.ok();
                    return Ok(());
                }
                () = sleep_until(silence) => bail!("the peer went silent"),
                frame = stream.next() => {
                    let frame = frame.ok_or_else(|| anyhow!("the peer closed the stream"))??;
                    heard = Instant::now();
                    for step in self.protocol.decode(frame)? {
                        match step {
                            Step::Ready => {
                                *went_live = true;
                                if let Some(tx) = ready.take() {
                                    tx.send(Ok(())).ok();
                                }
                            }
                            Step::Event(event) => self.deliver(event),
                            Step::Reply { request, reply } => {
                                if let Some(tx) = self.pending.remove(&request) {
                                    tx.send(reply).ok();
                                }
                            }
                            Step::Send(frame) => sink.send(frame).await?,
                            Step::Restart(reason) => bail!(reason),
                        }
                    }
                }
                command = self.commands.recv(), if *went_live => {
                    let Some(command) = command else {
                        sink.close().await.ok();
                        self.cancel.cancel();
                        return Ok(());
                    };
                    let frame = self.encode(command)?;
                    sink.send(frame).await?;
                }
            }
        }
    }

    fn deliver(&self, event: P::In) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.events.try_send(event) {
            tracing::warn!(url = %self.cfg.url, "stream event buffer full; event dropped");
        }
    }

    fn encode(&mut self, command: Command<P>) -> Result<Message> {
        match command {
            Command::Send(out) => self.protocol.encode(out, None),
            Command::Request(out, tx) => {
                let request = self.next_request;
                self.next_request = self.next_request.wrapping_add(1);
                self.pending.retain(|_, waiting| !waiting.is_closed());
                self.pending.insert(request, tx);
                self.protocol.encode(out, Some(request))
            }
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let backoff = ReconnectBackoff {
            initial: Duration::from_millis(100),
            max: Duration::from_secs(1),
        };
        assert_eq!(backoff.delay(0), Duration::from_millis(100));
        assert_eq!(backoff.delay(2), Duration::from_millis(400));
        assert_eq!(backoff.delay(10), Duration::from_secs(1));
        assert_eq!(backoff.delay(u32::MAX), Duration::from_secs(1));
    }

    #[test]
    fn config_defaults_verify_tls() {
        let cfg = StreamConfig::new("wss://dockge.lan:5001");
        assert_eq!(cfg.tls, TlsTrust::Verify);
        assert_eq!(cfg.connect_timeout, Duration::from_secs(20));
        assert_eq!(
            cfg.tls(TlsTrust::AcceptInvalid).tls,
            TlsTrust::AcceptInvalid
        );
    }
}

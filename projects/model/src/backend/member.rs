use super::{BoxFuture, LMStudioBackend, ModelBackend, OllamaBackend, OutputSink};
use crate::types::BackendResponse;
use anyhow::{Context, Result};
use std::sync::{Arc, OnceLock};
use tokio_util::sync::CancellationToken;

pub const SCHEME: &str = "member://";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberEndpoint {
    pub system_id: String,
    pub port: u16,
    pub path: String,
}

impl MemberEndpoint {
    /// `None` for an ordinary URL.
    #[must_use]
    pub fn parse(endpoint: &str) -> Option<Result<Self>> {
        let rest = endpoint.strip_prefix(SCHEME)?;
        Some(Self::parse_rest(rest).with_context(|| {
            format!("endpoint `{endpoint}` must be {SCHEME}<system-id>:<port>[/<path>]")
        }))
    }

    fn parse_rest(rest: &str) -> Result<Self> {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (id, port) = authority.rsplit_once(':').context("the port is missing")?;
        let system_id = id
            .parse::<utils::id::Id>()
            .context("the system id is not a UUIDv7")?
            .into_string();
        anyhow::ensure!(
            path.chars()
                .all(|c| c.is_ascii_alphanumeric() || "/_.-".contains(c))
                && !path.contains(".."),
            "the path may hold only letters, digits, `/`, `_`, `.` and `-`, and no `..`"
        );
        Ok(Self {
            system_id,
            port: port.parse().context("the port is not a number")?,
            path: path.to_owned(),
        })
    }
}

pub struct MemberLease {
    pub base_url: String,
    pub hold: Box<dyn Send + Sync>,
}

impl std::fmt::Debug for MemberLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemberLease")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

pub trait MemberOpener: Send + Sync {
    fn open<'a>(&'a self, endpoint: &'a MemberEndpoint) -> BoxFuture<'a, Result<MemberLease>>;
}

static OPENER: OnceLock<Arc<dyn MemberOpener>> = OnceLock::new();

pub fn set_member_opener(opener: Arc<dyn MemberOpener>) {
    drop(OPENER.set(opener));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    Ollama,
    LMStudio,
}

pub struct MemberBackend {
    endpoint: MemberEndpoint,
    model: String,
    wire: Wire,
    opener: Option<Arc<dyn MemberOpener>>,
}

impl std::fmt::Debug for MemberBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemberBackend")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("wire", &self.wire)
            .finish_non_exhaustive()
    }
}

impl MemberBackend {
    pub fn new(endpoint: MemberEndpoint, model: impl Into<String>, wire: Wire) -> Self {
        Self::with_opener(endpoint, model, wire, OPENER.get().cloned())
    }

    pub fn with_opener(
        endpoint: MemberEndpoint,
        model: impl Into<String>,
        wire: Wire,
        opener: Option<Arc<dyn MemberOpener>>,
    ) -> Self {
        Self {
            endpoint,
            model: model.into(),
            wire,
            opener,
        }
    }
}

impl ModelBackend for MemberBackend {
    fn chat<'a>(
        &'a self,
        prompt: crate::backend::Prompt<'a>,
        cancel: CancellationToken,
        output: &'a OutputSink,
    ) -> BoxFuture<'a, Result<BackendResponse>> {
        let crate::backend::Prompt {
            messages,
            tools,
            system,
        } = prompt;
        Box::pin(async move {
            let opener = self.opener.as_ref().with_context(|| {
                format!(
                    "model on system {} is reachable only through the orca daemon",
                    self.endpoint.system_id
                )
            })?;
            let lease = opener.open(&self.endpoint).await?;
            let inner: Box<dyn ModelBackend> = match self.wire {
                Wire::Ollama => Box::new(OllamaBackend::new(&lease.base_url, &self.model)),
                Wire::LMStudio => Box::new(LMStudioBackend::new(&lease.base_url, &self.model)),
            };
            let response = inner
                .chat(
                    crate::backend::Prompt {
                        messages,
                        tools,
                        system,
                    },
                    cancel,
                    output,
                )
                .await;
            drop(lease);
            response
        })
    }

    fn name(&self) -> &str {
        match self.wire {
            Wire::Ollama => "ollama",
            Wire::LMStudio => "lmstudio",
        }
    }

    fn model_id(&self) -> &str {
        &self.model
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Message;
    use std::sync::Mutex;

    const ID: &str = "0190a000-0000-7000-8000-000000000001";

    #[test]
    fn a_member_endpoint_names_a_system_port_and_path() {
        let ep = MemberEndpoint::parse(&format!("member://{ID}:11434/v1"))
            .unwrap()
            .unwrap();
        assert_eq!(
            ep,
            MemberEndpoint {
                system_id: ID.into(),
                port: 11434,
                path: "v1".into()
            }
        );
        assert!(MemberEndpoint::parse("http://nas-11.lan:11434").is_none());
        assert!(
            MemberEndpoint::parse("member://node-15:11434")
                .unwrap()
                .is_err()
        );
        assert!(
            MemberEndpoint::parse(&format!("member://{ID}"))
                .unwrap()
                .is_err()
        );
        assert!(
            MemberEndpoint::parse("member://f47ac10b-58cc-4372-a567-0e02b2c3d479:11434")
                .unwrap()
                .is_err()
        );
    }

    struct Recording {
        opened: Mutex<u32>,
        held: Arc<Mutex<bool>>,
    }

    struct Hold(Arc<Mutex<bool>>);

    impl Drop for Hold {
        fn drop(&mut self) {
            *self.0.lock().unwrap() = false;
        }
    }

    impl MemberOpener for Recording {
        fn open<'a>(&'a self, _ep: &'a MemberEndpoint) -> BoxFuture<'a, Result<MemberLease>> {
            *self.opened.lock().unwrap() += 1;
            *self.held.lock().unwrap() = true;
            let hold = Hold(Arc::clone(&self.held));
            Box::pin(async move {
                Ok(MemberLease {
                    base_url: "http://127.0.0.1:9".into(),
                    hold: Box::new(hold),
                })
            })
        }
    }

    #[tokio::test]
    async fn each_request_opens_the_member_and_releases_it_after() {
        let held = Arc::new(Mutex::new(false));
        let opener = Arc::new(Recording {
            opened: Mutex::new(0),
            held: Arc::clone(&held),
        });
        let ep = MemberEndpoint::parse(&format!("member://{ID}:9"))
            .unwrap()
            .unwrap();
        let backend = MemberBackend::with_opener(
            ep,
            "m",
            Wire::Ollama,
            Some(Arc::<Recording>::clone(&opener)),
        );
        let (sink, _) = crate::buffer_sink();
        let refused = backend
            .chat(
                crate::backend::Prompt {
                    messages: &[Message::user("hi")],
                    tools: &[],
                    system: "",
                },
                CancellationToken::new(),
                &sink,
            )
            .await;
        assert!(refused.is_err());
        assert_eq!(*opener.opened.lock().unwrap(), 1);
        assert!(!*held.lock().unwrap());
    }

    #[tokio::test]
    async fn without_the_daemon_a_member_model_says_so() {
        let ep = MemberEndpoint::parse(&format!("member://{ID}:9"))
            .unwrap()
            .unwrap();
        let backend = MemberBackend::with_opener(ep, "m", Wire::Ollama, None);
        let (sink, _) = crate::buffer_sink();
        let err = backend
            .chat(
                crate::backend::Prompt {
                    messages: &[Message::user("hi")],
                    tools: &[],
                    system: "",
                },
                CancellationToken::new(),
                &sink,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("orca daemon"), "{err}");
    }
}

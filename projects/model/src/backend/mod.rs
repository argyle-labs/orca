use crate::types::{BackendResponse, Message};
use anyhow::Result;
use contract::ToolDef;
use contract::config::{Config, Model};
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub mod lmstudio;
pub mod member;
pub mod ollama;
mod openai_compat;
pub mod remote;
pub mod serialize;

pub use lmstudio::LMStudioBackend;
pub use ollama::OllamaBackend;
pub use remote::RemoteBackend;

pub type OutputSink = Arc<Mutex<Box<dyn Write + Send>>>;

#[must_use]
pub fn stdout_sink() -> OutputSink {
    Arc::new(Mutex::new(Box::new(std::io::stdout())))
}

#[must_use]
pub fn buffer_sink() -> (OutputSink, Arc<Mutex<Vec<u8>>>) {
    let buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let writer = BufferWriter(Arc::clone(&buf));
    (Arc::new(Mutex::new(Box::new(writer))), buf)
}

struct BufferWriter(Arc<Mutex<Vec<u8>>>);

impl Write for BufferWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut buf) = self.0.lock() {
            buf.extend_from_slice(data);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn sink_write(sink: &OutputSink, data: &str) {
    if let Ok(mut w) = sink.lock() {
        drop(w.write_all(data.as_bytes()));
        drop(w.flush());
    }
}

pub fn sink_writeln(sink: &OutputSink, data: &str) {
    if let Ok(mut w) = sink.lock() {
        drop(w.write_all(data.as_bytes()));
        drop(w.write_all(b"\n"));
        drop(w.flush());
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Prompt<'a> {
    pub messages: &'a [Message],
    pub tools: &'a [ToolDef],
    pub system: &'a str,
}

pub trait ModelBackend: Send + Sync {
    fn chat<'a>(
        &'a self,
        prompt: Prompt<'a>,
        cancel: CancellationToken,
        output: &'a OutputSink,
    ) -> BoxFuture<'a, Result<BackendResponse>>;

    fn name(&self) -> &str;

    fn model_id(&self) -> &str;

    fn supports_tools(&self) -> bool {
        true
    }

    fn is_local(&self) -> bool {
        true
    }
}

pub fn build_backend(config: &Config, model: &Model) -> Result<Box<dyn ModelBackend>> {
    match model {
        Model::Backend { backend, id } => Ok(Box::new(RemoteBackend::new(
            backend,
            id,
            crate::models::backend_api_key(backend, id),
        ))),
        Model::LMStudio { id, url } => {
            let base = if url.is_empty() {
                &config.lmstudio_url
            } else {
                url
            };
            if let Some(ep) = member::MemberEndpoint::parse(base) {
                return Ok(Box::new(member::MemberBackend::new(
                    ep?,
                    id,
                    member::Wire::LMStudio,
                )));
            }
            Ok(Box::new(LMStudioBackend::new(base, id)))
        }
        Model::Ollama { id, url } => {
            let base = if url.is_empty() {
                &config.ollama_url
            } else {
                url
            };
            if let Some(ep) = member::MemberEndpoint::parse(base) {
                return Ok(Box::new(member::MemberBackend::new(
                    ep?,
                    id,
                    member::Wire::Ollama,
                )));
            }
            Ok(Box::new(OllamaBackend::new(base, id)))
        }
    }
}

//! Model domain: the `ModelBackend` trait and its backend registry.
//!
//! Abstracts the LLM providers orca can talk to (Anthropic / claude-code /
//! Ollama / LM Studio) behind one trait, plus discovery of locally-available
//! engines. Higher layers select and invoke a backend without depending on any
//! provider SDK directly.

pub mod backend;
pub mod discovery;
pub mod engine;
pub mod llm;
pub mod local;
pub mod models;
pub mod resolve;
pub mod search;
pub mod tools;
pub mod types;

/// Install ring as the rustls process-default crypto provider.
///
pub fn ensure_crypto_provider() {
    pki::tls::ensure_crypto_provider();
}

pub use backend::{
    ClaudeBackend, LMStudioBackend, ModelBackend, OllamaBackend, OutputSink, Prompt, buffer_sink,
    build_backend, sink_write, sink_writeln, stdout_sink,
};
pub use discovery::{
    DiscoveredModel, ModelCapabilities, TaskKind, classify_model, discover_all, select_for_task,
    to_config_model,
};
pub use resolve::{estimate_context_window, resolve_model};
pub use types::{BackendResponse, Message, StopReason};

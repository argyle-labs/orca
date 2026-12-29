use std::io::{self, Write};
use tracing::Subscriber;
pub use tracing::subscriber::DefaultGuard;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::util::SubscriberInitExt as _;
use utils::shared_buffer::SharedBuffer;

pub use tracing_subscriber::EnvFilter;
pub use tracing_subscriber::filter::LevelFilter;

#[derive(Debug)]
pub struct RedactingWriter<W: Write> {
    inner: W,
    pending: Vec<u8>,
}

impl<W: Write> RedactingWriter<W> {
    pub const fn new(inner: W) -> Self {
        Self {
            inner,
            pending: Vec::new(),
        }
    }

    fn emit(inner: &mut W, bytes: &[u8]) -> io::Result<()> {
        let text = String::from_utf8_lossy(bytes);
        inner.write_all(crate::redacted(&text).as_bytes())
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.pending.is_empty() && bytes.ends_with(b"\n") {
            Self::emit(&mut self.inner, bytes)?;
            return Ok(bytes.len());
        }
        self.pending.extend_from_slice(bytes);
        if let Some(last) = self.pending.iter().rposition(|&b| b == b'\n') {
            let complete: Vec<u8> = self.pending.drain(..=last).collect();
            Self::emit(&mut self.inner, &complete)?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            Self::emit(&mut self.inner, &rest)?;
        }
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        self.flush().ok();
    }
}

#[derive(Debug)]
pub struct Redacting<M>(M);

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for Redacting<M> {
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::new(self.0.make_writer())
    }
}

pub fn json<M>(filter: EnvFilter, writer: M) -> impl Subscriber + Send + Sync + 'static
where
    M: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .json()
        .flatten_event(true)
        .with_current_span(true)
        .with_span_list(false)
        .with_target(true)
        .with_writer(Redacting(writer))
        .finish()
}

pub fn text<M>(level: LevelFilter, writer: M) -> impl Subscriber + Send + Sync + 'static
where
    M: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(false)
        .with_writer(Redacting(writer))
        .finish()
}

#[must_use]
pub fn capture(buffer: &SharedBuffer) -> impl Subscriber + Send + Sync + 'static {
    text(LevelFilter::INFO, writes_into(buffer))
}

fn writes_into(buffer: &SharedBuffer) -> impl for<'a> MakeWriter<'a> + Send + Sync + 'static {
    let writer = buffer.clone();
    move || writer.clone()
}

pub fn scoped(subscriber: impl Subscriber + Send + Sync + 'static) -> DefaultGuard {
    tracing::subscriber::set_default(subscriber)
}

pub fn within<T>(subscriber: impl Subscriber + Send + Sync + 'static, f: impl FnOnce() -> T) -> T {
    tracing::subscriber::with_default(subscriber, f)
}

pub fn install(subscriber: impl Subscriber + Send + Sync + 'static) -> bool {
    subscriber.try_init().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123";

    fn emit_secrets() {
        tracing::info!("cloning with {TOKEN}");
        tracing::info!(token = TOKEN, "authenticated");
        tracing::info!(
            url = "https://api.example.com/v1?token=s3cr3tvalue",
            "fetched"
        );
    }

    fn assert_masked(log: &str) {
        assert!(!log.contains(TOKEN), "{log}");
        assert!(!log.contains("s3cr3tvalue"), "{log}");
        assert!(log.matches(crate::REDACTED).count() >= 3, "{log}");
        assert!(
            log.contains("authenticated") && log.contains("fetched"),
            "{log}"
        );
    }

    #[test]
    fn text_output_masks_message_field_and_url_token() {
        let sink = SharedBuffer::default();
        within(capture(&sink), emit_secrets);
        assert_masked(&sink.contents());
    }

    #[test]
    fn json_output_masks_message_field_and_url_token() {
        let sink = SharedBuffer::default();
        within(
            json(EnvFilter::new("info"), writes_into(&sink)),
            emit_secrets,
        );
        assert_masked(&sink.contents());
    }
}

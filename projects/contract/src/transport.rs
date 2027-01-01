use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsTransport;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerSession(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerTransport {
    pub peer: SocketAddr,
    pub tls: bool,
    pub forwarded_for: Vec<String>,
    pub session_id: Option<String>,
    pub host: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ReplyHeaders(Arc<Mutex<HeaderPairs>>);

type HeaderPairs = Vec<(&'static str, String)>;

impl ReplyHeaders {
    pub fn set(&self, name: &'static str, value: String) {
        if let Ok(mut headers) = self.0.lock() {
            headers.retain(|(known, _)| *known != name);
            headers.push((name, value));
        }
    }

    #[must_use]
    pub fn take(&self) -> Vec<(&'static str, String)> {
        self.0
            .lock()
            .map(|mut headers| std::mem::take(&mut *headers))
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FreshFactors {
    pub step_up: bool,
    pub second_factor: bool,
    pub factor: Option<crate::step_up::Factor>,
}

#[cfg(feature = "in-process")]
#[derive(Debug, Clone, Copy)]
pub struct FreshFactorSource {
    pub of: fn(&str) -> FreshFactors,
}

#[cfg(feature = "in-process")]
inventory::collect!(FreshFactorSource);

#[cfg(feature = "in-process")]
#[must_use]
pub fn fresh_factors(session_id: &str) -> FreshFactors {
    inventory::iter::<FreshFactorSource>
        .into_iter()
        .next()
        .map(|source| (source.of)(session_id))
        .unwrap_or_default()
}

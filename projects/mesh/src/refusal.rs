use std::fmt;

use contract::OrcaError;
use tracing::warn;
use wire::jsonrpc::ErrorObject;

#[derive(Debug)]
pub struct PeerRefusal(pub OrcaError);

impl PeerRefusal {
    pub(crate) fn denied_in(context: &str, subject: &str, detail: &str) -> Self {
        let mut denied = contract::refusal::denied(subject, detail);
        denied.message = format!("{context}: {}", denied.message);
        Self(denied)
    }

    #[must_use]
    pub(crate) fn at(mut self, now: i64) -> Self {
        self.0.message = pki::with_receiver_time(&self.0.message, now);
        self
    }
}

impl From<String> for PeerRefusal {
    fn from(message: String) -> Self {
        Self(OrcaError::forbidden(message))
    }
}

impl From<&str> for PeerRefusal {
    fn from(message: &str) -> Self {
        Self(OrcaError::forbidden(message))
    }
}

impl fmt::Display for PeerRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl std::error::Error for PeerRefusal {}

macro_rules! refuse {
    ($($arg:tt)*) => {
        return Err(anyhow::Error::new($crate::refusal::PeerRefusal::from(format!($($arg)*))))
    };
}

macro_rules! refuse_unless {
    ($cond:expr, $($arg:tt)*) => {
        if !$cond {
            $crate::refusal::refuse!($($arg)*);
        }
    };
}

pub(crate) fn denial(subject: &str, detail: &str) -> PeerRefusal {
    PeerRefusal(contract::refusal::denied(subject, detail))
}

macro_rules! deny_unless {
    ($cond:expr, $subject:expr, $($arg:tt)*) => {
        if !$cond {
            return Err(anyhow::Error::new($crate::refusal::denial(
                $subject,
                &format!($($arg)*),
            )));
        }
    };
}

pub(crate) use deny_unless;
pub(crate) use refuse;
pub(crate) use refuse_unless;

pub(crate) fn peer_facing_message(method: &str, e: &anyhow::Error) -> String {
    if let Some(refusal) = e.downcast_ref::<PeerRefusal>() {
        return refusal.0.message.clone();
    }
    warn!("[mesh] {method} failed: {e:#}");
    format!("{method} failed")
}

pub(crate) fn peer_facing_error(method: &str, e: &anyhow::Error) -> ErrorObject {
    let mut error = ErrorObject::internal(&peer_facing_message(method, e));
    if let Some(refusal) = e.downcast_ref::<PeerRefusal>() {
        error.data = Some(serde_json::json!({ "kind": refusal.0.kind, "code": refusal.0.code }));
    }
    error
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Authorized and about to run; a later record carries the result.
    Started,
    Ok,
    Failed,
    /// The call left this host and no answer came back: it may or may not
    /// have run.
    Unknown,
    Refused,
}

impl Outcome {
    pub fn of<T, E>(r: &Result<T, E>) -> Self {
        if r.is_ok() { Self::Ok } else { Self::Failed }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Refused => "refused",
        }
    }
}

pub struct LifecycleRecord<'a> {
    pub verb: &'a str,
    pub caller: &'a str,
    pub caller_id: &'a str,
    pub role: &'a str,
    pub runtime: &'a str,
    pub container: &'a str,
    pub outcome: Outcome,
}

/// Write `r` to the `audit` target. Fields are Debug-formatted so a value
/// carrying a newline cannot forge a second record.
pub fn record(r: &LifecycleRecord<'_>) {
    tracing::info!(
        target: "audit",
        caller = ?r.caller,
        caller_id = ?r.caller_id,
        role = ?r.role,
        verb = ?r.verb,
        runtime = ?r.runtime,
        container = ?r.container,
        outcome = r.outcome.as_str(),
        ok = r.outcome == Outcome::Ok,
        refused = r.outcome == Outcome::Refused,
        "container lifecycle"
    );
}

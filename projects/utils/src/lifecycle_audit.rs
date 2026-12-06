pub struct LifecycleRecord<'a> {
    pub verb: &'a str,
    pub caller: &'a str,
    pub caller_id: &'a str,
    pub role: &'a str,
    pub runtime: &'a str,
    pub container: &'a str,
    pub ok: bool,
    pub refused: bool,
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
        ok = r.ok,
        refused = r.refused,
        "container lifecycle"
    );
}

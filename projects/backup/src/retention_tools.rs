use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RetentionView {
    #[schemars(
        description = "`None` for the global default row, `Some(peer)` for a per-peer override."
    )]
    pub peer_id: Option<String>,
    #[schemars(
        description = "Resolved age cap in days. Always present (falls back to built-in default)."
    )]
    pub days: f64,
    #[schemars(description = "Resolved size cap in megabytes. `None` = unlimited.")]
    pub max_mb: Option<f64>,
    #[schemars(
        description = "Resolved row count cap. Always present (falls back to safety guard)."
    )]
    pub max_rows: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Instance-global: rows kept per job in `scheduler_runs`. Populated only on the global (peerId=null) view; `None` for per-peer rows."
    )]
    pub scheduler_runs_per_job: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Instance-global: `session_events` retention window in days. Populated only on the global (peerId=null) view; `None` for per-peer rows."
    )]
    pub session_events_days: Option<i64>,
}

pub(crate) fn build_view(conn: &rusqlite::Connection, peer_id: Option<String>) -> RetentionView {
    let policy = hosts::host_status::retention_for(conn);
    let (scheduler_runs_per_job, session_events_days) = if peer_id.is_none() {
        (
            Some(db::scheduler_runs::retain_per_job(conn)),
            Some(i64::from(db::maintenance::session_events_retention_days(
                conn,
            ))),
        )
    } else {
        (None, None)
    };
    RetentionView {
        peer_id,
        days: in_units(policy.age_secs, SECS_PER_DAY),
        max_mb: policy.max_bytes.map(|b| in_units(b, BYTES_PER_MB)),
        max_rows: policy.max_rows,
        scheduler_runs_per_job,
        session_events_days,
    }
}

const SECS_PER_DAY: i32 = 86_400;
const BYTES_PER_MB: i32 = 1_048_576;

fn in_units(value: i64, unit: i32) -> f64 {
    let unit_wide = i64::from(unit);
    let whole = i32::try_from(value / unit_wide).unwrap_or(i32::MAX);
    let part = i32::try_from(value % unit_wide).unwrap_or(0);
    f64::from(whole) + f64::from(part) / f64::from(unit)
}

// ── set (folded into `system.update{action=set_retention}`) ──────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct RetentionSetArgs {
    #[arg(long = "retention-peer")]
    // An absent key, not `null`: REST strips and validates every body `peer`
    // as a mesh selector, and refuses a non-string one.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Peer id to scope this knob to. Omit to write the global default. The CLI long is `--retention-peer` to avoid colliding with the global `--peer` mesh-dispatch flag (#455); the serde/MCP field stays `peer`."
    )]
    pub peer: Option<String>,
    #[arg(long)]
    #[orca(description = "Age cap in days. Pass to set, omit to leave unchanged.")]
    pub days: Option<f64>,
    #[arg(long = "max-mb")]
    #[orca(description = "Size cap in megabytes. Pass to set, omit to leave unchanged.")]
    pub max_mb: Option<f64>,
    #[arg(long = "max-rows")]
    #[orca(description = "Row count cap. Pass to set, omit to leave unchanged.")]
    pub max_rows: Option<i64>,
    #[arg(long = "scheduler-runs-per-job")]
    #[orca(
        description = "Instance-global: rows kept per job in `scheduler_runs`. Only valid on the global view (omit `peer`); must be positive. Omit to leave unchanged."
    )]
    pub scheduler_runs_per_job: Option<i64>,
    #[arg(long = "session-events-days")]
    #[orca(
        description = "Instance-global: `session_events` retention window in days. Only valid on the global view (omit `peer`). Omit to leave unchanged."
    )]
    pub session_events_days: Option<i64>,
    #[arg(long, default_value_t = false)]
    #[orca(
        description = "When true, REMOVE any override and fall back to the global / built-in default. Mutually exclusive with the value args."
    )]
    pub unset: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RetentionSetOutput {
    pub effective: RetentionView,
}

/// Set one or more retention knobs for a peer (or the global default) and
/// return the resolved policy after the write. Backs
/// `system.update{action=set_retention}`.
pub fn apply_retention_set(args: &RetentionSetArgs) -> anyhow::Result<RetentionSetOutput> {
    let local_host = system::host_identity::machine_id().to_owned();

    // Instance-global knobs are only meaningful for the whole instance, not a
    // single peer — reject them when scoped to a peer rather than silently
    // writing an instance-wide value under a per-peer intent.
    if args.peer.is_some()
        && (args.scheduler_runs_per_job.is_some() || args.session_events_days.is_some())
    {
        anyhow::bail!(
            "scheduler-runs-per-job / session-events-days are instance-global; omit --peer to set them"
        );
    }
    if matches!(args.scheduler_runs_per_job, Some(n) if n <= 0) {
        anyhow::bail!("scheduler-runs-per-job must be positive");
    }
    if matches!(args.session_events_days, Some(d) if d < 0) {
        anyhow::bail!("session-events-days must be zero or positive");
    }
    if matches!(args.days, Some(d) if !d.is_finite() || d < 0.0) {
        anyhow::bail!("days must be a finite number, zero or positive");
    }
    if matches!(args.max_mb, Some(m) if !m.is_finite() || m < 0.0) {
        anyhow::bail!("max-mb must be a finite number, zero or positive");
    }

    db::pool::with_pooled_or_open(|conn| {
        if args.unset {
            // host_status knobs are single-host global; the `peer` arg (if any)
            // is ignored — there is no per-peer override to clear anymore.
            hosts::host_status::set_retention_days(conn, &local_host, None)?;
            hosts::host_status::set_retention_max_mb(conn, &local_host, None)?;
            hosts::host_status::set_retention_max_rows(conn, &local_host, None)?;
            // Instance-global knobs only reset on the global view.
            if args.peer.is_none() {
                db::settings::delete(conn, db::scheduler_runs::RETAIN_SETTING)?;
                db::settings::delete(conn, db::maintenance::SESSION_EVENTS_RETENTION_SETTING)?;
            }
        } else {
            if let Some(d) = args.days {
                hosts::host_status::set_retention_days(conn, &local_host, Some(d))?;
            }
            if let Some(m) = args.max_mb {
                hosts::host_status::set_retention_max_mb(conn, &local_host, Some(m))?;
            }
            if let Some(r) = args.max_rows {
                hosts::host_status::set_retention_max_rows(conn, &local_host, Some(r))?;
            }
            if let Some(n) = args.scheduler_runs_per_job {
                db::settings::set(conn, db::scheduler_runs::RETAIN_SETTING, &n.to_string())?;
            }
            if let Some(d) = args.session_events_days {
                db::settings::set(
                    conn,
                    db::maintenance::SESSION_EVENTS_RETENTION_SETTING,
                    &d.to_string(),
                )?;
            }
        }
        Ok(())
    })?;

    let effective = db::pool::with_pooled_or_open(|conn| Ok(build_view(conn, args.peer.clone())))?;

    Ok(RetentionSetOutput { effective })
}

// ── list (folded into `system.detail{view=retention}`) ──────────────

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RetentionListOutput {
    #[schemars(
        description = "A single row with `peerId=None` representing the (single-host) global retention policy. The list shape is kept for wire compatibility; there are no per-peer rows anymore — host_status is local-only."
    )]
    pub rows: Vec<RetentionView>,
}

/// Resolved retention policy for this host, as surfaced by
/// `system.detail{view=retention}`. UI uses this to render the retention
/// controls.
pub fn retention_list_view() -> anyhow::Result<RetentionListOutput> {
    let rows = db::pool::with_pooled_or_open(|conn| {
        // Single global row (carries the instance-global knobs).
        Ok(vec![build_view(conn, None)])
    })?;
    Ok(RetentionListOutput { rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global_view() -> RetentionView {
        RetentionView {
            peer_id: None,
            days: 7.0,
            max_mb: Some(50.0),
            max_rows: 10_000,
            scheduler_runs_per_job: Some(20),
            session_events_days: Some(30),
        }
    }

    fn peer_view() -> RetentionView {
        RetentionView {
            peer_id: Some("peer-a".into()),
            days: 3.5,
            max_mb: None,
            max_rows: 500,
            scheduler_runs_per_job: None,
            session_events_days: None,
        }
    }

    #[test]
    fn global_view_serializes_camel_case_with_instance_knobs() {
        let v = serde_json::to_value(global_view()).unwrap();
        assert_eq!(v["peerId"], serde_json::Value::Null);
        assert_eq!(v["days"], 7.0);
        assert_eq!(v["maxMb"], 50.0);
        assert_eq!(v["maxRows"], 10_000);
        assert_eq!(v["schedulerRunsPerJob"], 20);
        assert_eq!(v["sessionEventsDays"], 30);
    }

    #[test]
    fn per_peer_view_omits_instance_knobs_and_null_max_mb() {
        // `skip_serializing_if = Option::is_none` drops the instance-global knobs
        // for a per-peer row, but `max_mb` (no skip) stays present as null.
        let v = serde_json::to_value(peer_view()).unwrap();
        assert_eq!(v["peerId"], "peer-a");
        assert!(v.get("schedulerRunsPerJob").is_none());
        assert!(v.get("sessionEventsDays").is_none());
        assert_eq!(v["maxMb"], serde_json::Value::Null);
    }

    #[test]
    fn view_round_trips_through_serde() {
        let original = global_view();
        let json = serde_json::to_string(&original).unwrap();
        let back: RetentionView = serde_json::from_str(&json).unwrap();
        assert_eq!(back.peer_id, original.peer_id);
        assert_eq!(back.days.to_bits(), original.days.to_bits());
        assert_eq!(back.max_mb, original.max_mb);
        assert_eq!(back.max_rows, original.max_rows);
        assert_eq!(back.scheduler_runs_per_job, original.scheduler_runs_per_job);
        assert_eq!(back.session_events_days, original.session_events_days);
    }

    #[test]
    fn set_output_wraps_effective_view() {
        let out = RetentionSetOutput {
            effective: peer_view(),
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["effective"]["peerId"], "peer-a");
        assert_eq!(v["effective"]["maxRows"], 500);
    }

    #[test]
    fn list_output_serializes_rows() {
        let out = RetentionListOutput {
            rows: vec![global_view(), peer_view()],
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 2);
        assert_eq!(v["rows"][0]["peerId"], serde_json::Value::Null);
        assert_eq!(v["rows"][1]["peerId"], "peer-a");
    }

    #[test]
    fn set_args_default_all_none_unset_false() {
        let args = RetentionSetArgs::default();
        assert!(args.peer.is_none());
        assert!(args.days.is_none());
        assert!(args.max_mb.is_none());
        assert!(args.max_rows.is_none());
        assert!(args.scheduler_runs_per_job.is_none());
        assert!(args.session_events_days.is_none());
        assert!(!args.unset);
    }

    #[test]
    fn set_args_deserialize_camel_case_knobs() {
        let args: RetentionSetArgs = serde_json::from_str(
            r#"{"peer":"p","days":2.0,"maxMb":10.0,"maxRows":99,
                "schedulerRunsPerJob":5,"sessionEventsDays":14,"unset":false}"#,
        )
        .unwrap();
        assert_eq!(args.peer.as_deref(), Some("p"));
        assert_eq!(args.days, Some(2.0));
        assert_eq!(args.max_mb, Some(10.0));
        assert_eq!(args.max_rows, Some(99));
        assert_eq!(args.scheduler_runs_per_job, Some(5));
        assert_eq!(args.session_events_days, Some(14));
        assert!(!args.unset);
    }

    #[test]
    fn set_args_unset_flag_deserializes() {
        let args: RetentionSetArgs = serde_json::from_str(r#"{"unset":true}"#).unwrap();
        assert!(args.unset);
    }

    #[test]
    fn unset_peer_is_omitted_from_serialized_args() {
        let v = serde_json::to_value(RetentionSetArgs::default()).unwrap();
        assert!(v.get("peer").is_none(), "{v}");
    }
}

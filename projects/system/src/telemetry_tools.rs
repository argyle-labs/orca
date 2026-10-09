//! `system.telemetry.list` — per-host snapshot timeseries.
//!
//! The recorded `host_status` snapshots for a host, newest-first (the UI's
//! sparkline/timeseries source). This is the reframed home of the former
//! `system.topology view=history` — a distinct dataset from `system.history` (which
//! is the `db::metrics` series). Named for what it is: periodic host telemetry
//! snapshots, not "history".
//!
//! Storage holds only this host's own rows (telemetry is local-only, fetched on
//! demand). A request for a remote peer is dispatched to that peer via the
//! generic `--peer` path, so the rows read here are always this host's own — the
//! wire DTO's `peer_id` / `source` fields are stamped at read time to keep the
//! API stable. Read-only — writers live in the server's background tasks.
//!
//! Lives in the `system` crate (not `mesh`): it reads only `hosts::host_status`,
//! `db::metrics`, and this crate's `SystemInfoReport`, so it carries no mesh
//! dependency — part of dissolving `system.topology`.

use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::system_info_types::SystemInfoReport;

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySnapshotRow {
    pub peer_id: String,
    pub snapshot_at_unix: i64,
    pub received_at_unix: i64,
    /// Always `"local"` — telemetry is local-only. Kept on the wire for
    /// backward compatibility with existing consumers.
    pub source: String,
    /// Decoded snapshot. Absent if the stored payload couldn't be parsed
    /// (typically: a schema mismatch after an upgrade).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<SystemInfoReport>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct TelemetrySnapshots(pub Vec<TelemetrySnapshotRow>);

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SystemTelemetryListArgs {
    /// The system whose telemetry to read, by id. Omit for this system. Each
    /// system stores only its own snapshots, so orca routes the read there.
    /// `peerId` is accepted from callers that predate the rename.
    #[serde(alias = "peerId")]
    #[arg(long)]
    pub id: Option<crate::system_id::SystemId>,
    /// Return only rows with `snapshot_at_unix > since_unix`. Omit for the
    /// full retained history (capped in storage).
    #[arg(long)]
    pub since_unix: Option<i64>,
    /// Maximum rows to return. Defaults to 256 — a day at 1/min with room to
    /// spare; pass lower for sparkline-style queries.
    #[arg(long)]
    pub limit: Option<u32>,
}

/// Storage no longer carries `peer_id` / `source` (rows are always this host's
/// own local telemetry), so they're stamped at read time: this system's id and
/// the constant `"local"` source.
fn rows_to_dtos(
    rows: Vec<hosts::host_status::HostStatusRow>,
    peer_id: &str,
) -> Vec<TelemetrySnapshotRow> {
    rows.into_iter()
        .map(|r| {
            let system = serde_json::from_str::<SystemInfoReport>(&r.payload_json).ok();
            TelemetrySnapshotRow {
                peer_id: peer_id.to_string(),
                snapshot_at_unix: r.snapshot_at_unix,
                received_at_unix: r.received_at_unix,
                source: "local".to_string(),
                system,
            }
        })
        .collect()
}

/// Per-host snapshot timeseries, newest-first. Latest snapshot is already on
/// `system.list` (each member row enriches its `system` field from the same
/// `host_status` table), so this verb is the timeseries tail behind it.
#[orca_tool(domain = "system.telemetry", verb = "list")]
async fn system_telemetry_list(
    args: SystemTelemetryListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<TelemetrySnapshots> {
    let me = crate::host_identity::try_machine_id().ok_or_else(|| {
        contract::OrcaError::unavailable("this system has no id yet; its daemon has not started")
    })?;
    if let Some(id) = args.id.clone()
        && id.as_str() != me
    {
        return dispatch::cli::exec_remote::<SystemTelemetryList>(&id, args, ctx).await;
    }
    let limit = args.limit.unwrap_or(256) as usize;
    let rows = db::metrics::with_conn(|conn| {
        hosts::host_status::rows_since(conn, args.since_unix, limit)
    })?;
    Ok(TelemetrySnapshots(rows_to_dtos(rows, me)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SpyMesh(std::sync::Mutex<Vec<(String, String)>>);

    #[async_trait::async_trait]
    impl contract::RemoteExec for SpyMesh {
        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            _args: serde_json::Value,
            _caller: Option<contract::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            self.0
                .lock()
                .unwrap()
                .push((peer.to_string(), tool.to_string()));
            Ok(serde_json::json!([]))
        }

        async fn peers(&self) -> anyhow::Result<Vec<contract::PeerRef>> {
            Ok(Vec::new())
        }

        async fn refresh_peer_runtime(&self, _peer: &str) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn another_systems_id_is_routed_to_that_system() {
        let home = tempfile::tempdir().unwrap();
        // SAFETY: set before this test reads the env; nextest runs it in its
        // own process.
        unsafe {
            std::env::set_var("ORCA_HOME", home.path());
            std::env::set_var("HOME", home.path());
        }
        crate::host_identity::init(home.path()).unwrap();
        let spy = std::sync::Arc::new(SpyMesh(Default::default()));
        let mut ctx = contract::ToolCtx::new(std::sync::Arc::new(
            contract::config::Config::load().unwrap(),
        ));
        ctx.register_service(spy.clone() as std::sync::Arc<dyn contract::RemoteExec>);
        let other = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
        let args: SystemTelemetryListArgs =
            serde_json::from_value(serde_json::json!({ "id": other })).unwrap();
        system_telemetry_list(args, &ctx).await.unwrap();
        assert_eq!(
            *spy.0.lock().unwrap(),
            [(other.to_string(), "system.telemetry.list".to_string())]
        );
    }

    #[test]
    fn a_host_status_row_persisted_in_snake_case_still_decodes() {
        // `rows_to_dtos` decodes with `.ok()`, so a row written before the
        // camelCase rename that failed to decode would silently show no system.
        let rows = vec![hosts::host_status::HostStatusRow {
            snapshot_at_unix: 1,
            received_at_unix: 2,
            payload_json: r#"{"os_name":"Debian","os_version":"12","kernel_version":"6.1",
                "dmi_vendor":"Dell","mem_total_mb":4096,"cpu_model":"Xeon"}"#
                .to_string(),
        }];
        let dto = rows_to_dtos(rows, "p").pop().unwrap();
        let sys = dto.system.expect("snake row decodes");
        assert_eq!(sys.os_name.as_deref(), Some("Debian"));
        assert_eq!(sys.kernel_version.as_deref(), Some("6.1"));
        assert_eq!(sys.dmi_vendor.as_deref(), Some("Dell"));
        assert_eq!(sys.cpu_model.as_deref(), Some("Xeon"));
    }

    fn now() -> i64 {
        utils::time::now().unix_seconds()
    }

    fn metrics_conn() -> db::Conn {
        let conn = db::Conn::open_in_memory().expect("open_in_memory");
        db::metrics::init_schema(&conn).expect("init metrics schema");
        conn
    }

    /// This host's own rows, one payload malformed to exercise the `system =
    /// None` branch. Recent timestamps so age-based pruning doesn't evict them.
    fn seed(conn: &db::Conn, t: i64) {
        hosts::host_status::insert_status(conn, t - 200, "not json at all", t, 86_400).unwrap();
        hosts::host_status::insert_status(conn, t - 100, "not json at all", t, 86_400).unwrap();
    }

    fn detail(conn: &db::Conn, since_unix: Option<i64>, limit: usize) -> Vec<TelemetrySnapshotRow> {
        let rows = hosts::host_status::rows_since(conn, since_unix, limit).unwrap();
        rows_to_dtos(rows, "local")
    }

    #[test]
    fn telemetry_returns_snapshots_newest_first() {
        let conn = metrics_conn();
        let t = now();
        seed(&conn, t);
        let out = detail(&conn, None, 256);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].snapshot_at_unix, t - 100);
        assert_eq!(out[1].snapshot_at_unix, t - 200);
        assert!(out[0].system.is_none(), "unparseable payload → None");
        // peer_id / source are stamped from the request, not storage.
        assert_eq!(out[0].peer_id, "local");
        assert_eq!(out[0].source, "local");
    }

    #[test]
    fn telemetry_honors_since_unix_watermark() {
        let conn = metrics_conn();
        let t = now();
        seed(&conn, t);
        let out = detail(&conn, Some(t - 150), 256);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].snapshot_at_unix, t - 100);
    }

    #[test]
    fn telemetry_honors_limit() {
        let conn = metrics_conn();
        let t = now();
        seed(&conn, t);
        let out = detail(&conn, None, 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].snapshot_at_unix, t - 100);
    }

    #[test]
    fn telemetry_empty_when_no_rows() {
        let conn = metrics_conn();
        let out = detail(&conn, None, 256);
        assert_eq!(out.len(), 0);
    }
}

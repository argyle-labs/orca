use system::system_id::SystemId;
use system::system_info_types::SystemInfoReport;

#[orca::object(aliases = snake)]
pub struct TelemetrySnapshotRow {
    #[orca(description = "The id of the system that recorded this snapshot.")]
    pub system_id: String,
    pub snapshot_at_unix: i64,
    pub received_at_unix: i64,
    #[orca(
        description = "Always `\"local\"`: every row is read from the recording system's storage."
    )]
    pub source: String,
    #[orca(
        optional,
        description = "Decoded snapshot. Absent if the stored payload couldn't be parsed (typically: a schema mismatch after an upgrade)."
    )]
    pub system: Option<SystemInfoReport>,
}

#[orca::object(verbatim, no_clone)]
#[orca(transparent)]
pub struct TelemetrySnapshots(pub Vec<TelemetrySnapshotRow>);

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct SystemTelemetryListArgs {
    #[orca(default, alias = "peer_id")]
    #[orca(deserialize_with = "refuse_peer_id", skip_serializing)]
    #[schemars(skip)]
    #[arg(skip)]
    #[orca(
        description = "Refused with a 400 unless null: `peerId` is declared so it is never mistaken for a routing target that would answer with this system's rows; another system's telemetry is read with `id`. Null is accepted because clients that serialize an unset optional `peerId` send it."
    )]
    pub peer_id: Option<()>,
    #[arg(long)]
    #[orca(
        description = "Read ONE system's telemetry, by its id (the stable `machineId` UUID). Omit for this system."
    )]
    pub id: Option<SystemId>,
    #[arg(long)]
    #[orca(
        description = "Return only rows with `snapshot_at_unix > since_unix`. Omit for the full retained history (capped in storage)."
    )]
    pub since_unix: Option<i64>,
    #[arg(long)]
    #[orca(
        description = "Maximum rows to return. Defaults to 256 — a day at 1/min with room to spare; pass lower for sparkline-style queries."
    )]
    pub limit: Option<u32>,
}

fn refuse_peer_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    match <Option<serde::de::IgnoredAny> as serde::Deserialize>::deserialize(d)? {
        None => Ok(None),
        Some(_) => Err(serde::de::Error::custom(
            "`peerId` is not an argument of system.telemetry.list: it reads the telemetry of \
             the system named by `id`; pass that system's id as `id`",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use utils::json::JsonRpcValue;

    fn now() -> i64 {
        utils::time::now().unix_seconds()
    }

    fn metrics_conn() -> db::Conn {
        let conn = db::Conn::open_in_memory().expect("open_in_memory");
        db::metrics::init_schema(&conn).expect("init metrics schema");
        conn
    }

    fn seed(conn: &db::Conn, t: i64) {
        hosts::host_status::insert_status(conn, t - 200, "not json at all", t, 86_400).unwrap();
        hosts::host_status::insert_status(conn, t - 100, "not json at all", t, 86_400).unwrap();
    }

    #[test]
    fn a_peer_id_is_refused_naming_it() {
        for key in ["peerId", "peer_id"] {
            let args = serde_json::json!({ key: "019f9f7b-3333-7e40-9e30-4987d8d12dcb" });
            let err = serde_json::from_value::<SystemTelemetryListArgs>(args)
                .err()
                .unwrap_or_else(|| panic!("{key} must be refused"));
            assert!(
                err.to_string().contains("`peerId` is not an argument"),
                "{err}"
            );
        }
        let args: SystemTelemetryListArgs =
            serde_json::from_value(serde_json::json!({ "limit": 5 })).unwrap();
        assert!(args.peer_id.is_none());
    }

    #[test]
    fn a_null_peer_id_is_accepted() {
        for key in ["peerId", "peer_id"] {
            let args: SystemTelemetryListArgs =
                serde_json::from_value(serde_json::json!({ key: null, "limit": 5 }))
                    .unwrap_or_else(|e| panic!("{key}: null must be accepted: {e}"));
            assert!(args.peer_id.is_none());
            assert_eq!(args.limit, Some(5));
        }
    }

    #[test]
    fn the_schema_offers_no_address() {
        let schema = schemars::schema_for!(SystemTelemetryListArgs);
        let props = schema.get("properties").expect("properties");
        assert!(props.get("peerId").is_none(), "{props}");
    }

    const NODE_14: &str = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";

    type Calls =
        std::sync::Arc<std::sync::Mutex<Vec<(String, String, Option<String>, Option<u64>)>>>;

    struct SpyMesh {
        stamp: Option<&'static str>,
        calls: Calls,
    }

    #[async_trait::async_trait]
    impl contract::RemoteExec for SpyMesh {
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            args: JsonRpcValue,
            _origin: contract::RemoteCallOrigin,
        ) -> anyhow::Result<JsonRpcValue> {
            self.calls.lock().unwrap().push((
                peer.to_owned(),
                tool.to_owned(),
                args.get("id").and_then(|v| v.as_str()).map(str::to_owned),
                args.get("limit").and_then(JsonRpcValue::as_u64),
            ));
            let Some(stamp) = self.stamp else {
                anyhow::bail!("unreachable");
            };
            Ok(serde_json::json!([{
                "systemId": stamp,
                "snapshotAtUnix": 7,
                "receivedAtUnix": 8,
                "source": "local",
            }]))
        }
    }

    fn spy_ctx(stamp: Option<&'static str>) -> (contract::ToolCtx, Calls) {
        use contract::config::{Config, Model};
        let dir = std::env::temp_dir().join("orca-telemetry-route-test");
        let mut ctx = contract::ToolCtx::new(std::sync::Arc::new(Config {
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: dir.clone(),
            memory_root: dir.clone(),
            db_path: dir.join("telemetry-test.db"),
            ports: contract::config::Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: contract::config::DevMode::Off,
        }));
        let calls = std::sync::Arc::default();
        let mesh: std::sync::Arc<dyn contract::RemoteExec> = std::sync::Arc::new(SpyMesh {
            stamp,
            calls: std::sync::Arc::clone(&calls),
        });
        ctx.register_service(mesh);
        (ctx, calls)
    }

    fn addressed_to(id: &str) -> SystemTelemetryListArgs {
        serde_json::from_value(serde_json::json!({ "id": id, "limit": 5 })).unwrap()
    }
}

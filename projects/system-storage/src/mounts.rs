use plugin_toolkit::storage::{MountHealth, RemountPolicy};

pub const TABLE: &str = "mounts";

const REPLICATED_COLS: &[&str] = &[
    "id",
    "name",
    "share_id",
    "host",
    "target",
    "guest",
    "remount_policy",
    "enabled",
    "created_at",
    "updated_at",
];

const LOCAL_ONLY_COLS: &[&str] = &[
    "health",
    "active_route",
    "active_options",
    "drift",
    "multi_mounted",
];

const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS mounts (\n    \
    id TEXT PRIMARY KEY,\n    \
    name TEXT NOT NULL,\n    \
    share_id TEXT NOT NULL,\n    \
    host TEXT NOT NULL,\n    \
    target TEXT NOT NULL,\n    \
    guest TEXT,\n    \
    remount_policy TEXT,\n    \
    health TEXT NOT NULL DEFAULT 'missing',\n    \
    active_route TEXT,\n    \
    active_options TEXT,\n    \
    drift INTEGER NOT NULL DEFAULT 0,\n    \
    multi_mounted INTEGER NOT NULL DEFAULT 0,\n    \
    enabled INTEGER NOT NULL DEFAULT 1,\n    \
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),\n    \
    updated_at INTEGER NOT NULL DEFAULT 0,\n    \
    UNIQUE(host, name)\n);";

plugin_toolkit::inventory::submit! {
    plugin_toolkit::SchemaFragment { name: TABLE, sql: CREATE_TABLE_SQL }
}

plugin_toolkit::inventory::submit! {
    plugin_toolkit::ReplicatedRegistration {
        name: TABLE,
        export: |conn| plugin_toolkit::replicate_table::export_table(conn, TABLE, REPLICATED_COLS, "id"),
        merge: |conn, rows| plugin_toolkit::replicate_table::merge_table_natural(
            conn,
            plugin_toolkit::replicate_table::TableShape {
                table: TABLE,
                columns: REPLICATED_COLS,
                pk: "id",
                lww: "updated_at",
                peer_writable: &[],
            },
            plugin_toolkit::replicate_table::NaturalKey {
                columns: &["host", "name"],
                preserve: LOCAL_ONLY_COLS,
            },
            rows,
        ),
        keys: &["id"],
        peer_delete: None,
        unhashed: &[],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptionsDrift {
    #[default]
    InSync,
    Drifted,
}

impl OptionsDrift {
    #[must_use]
    pub const fn of(drifted: bool) -> Self {
        if drifted { Self::Drifted } else { Self::InSync }
    }

    #[must_use]
    pub const fn is_drifted(self) -> bool {
        matches!(self, Self::Drifted)
    }
}

#[derive(Debug, Clone)]
pub struct EndpointRow {
    pub id: String,
    pub name: String,
    pub share_id: String,
    pub host: String,
    pub target: String,
    pub remount_policy: Option<RemountPolicy>,
    pub health: MountHealth,
    pub active_route: Option<String>,
    pub active_options: Option<String>,
    pub drift: OptionsDrift,
    pub multi_mounted: bool,
    pub enabled: bool,
    pub guest: Option<String>,
}

pub mod endpoint_db {
    use super::{EndpointRow, TABLE};
    use plugin_toolkit::abi::{DbOp, DbRow, DbValue};
    use plugin_toolkit::anyhow::Result;
    use plugin_toolkit::runtime::{ToDbValue, db_op, field_from_row};

    fn to_dbrow(ep: &EndpointRow) -> DbRow {
        let mut m = DbRow::new();
        m.insert("id".to_owned(), DbValue::Text(ep.id.clone()));
        m.insert("name".to_owned(), DbValue::Text(ep.name.clone()));
        m.insert("share_id".to_owned(), DbValue::Text(ep.share_id.clone()));
        m.insert("host".to_owned(), DbValue::Text(ep.host.clone()));
        m.insert("target".to_owned(), DbValue::Text(ep.target.clone()));
        m.insert("guest".to_owned(), ToDbValue::to_dbvalue(&ep.guest));
        m.insert(
            "remount_policy".to_owned(),
            ep.remount_policy.as_ref().map_or(DbValue::Null, |p| {
                DbValue::Text(serde_json::to_string(p).unwrap_or_else(|_| "{}".to_owned()))
            }),
        );
        m.insert(
            "health".to_owned(),
            DbValue::Text(
                serde_json::to_value(ep.health)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "missing".to_owned()),
            ),
        );
        m.insert(
            "active_route".to_owned(),
            ToDbValue::to_dbvalue(&ep.active_route),
        );
        m.insert(
            "active_options".to_owned(),
            ToDbValue::to_dbvalue(&ep.active_options),
        );
        m.insert("drift".to_owned(), DbValue::Bool(ep.drift.is_drifted()));
        m.insert("multi_mounted".to_owned(), DbValue::Bool(ep.multi_mounted));
        m.insert("enabled".to_owned(), DbValue::Bool(ep.enabled));
        m.insert(
            "updated_at".to_owned(),
            DbValue::Int(plugin_toolkit::now_millis_since_epoch()),
        );
        m
    }

    fn from_dbrow(m: &DbRow) -> Result<EndpointRow> {
        Ok(EndpointRow {
            id: field_from_row(m, "id")?,
            name: field_from_row(m, "name")?,
            share_id: field_from_row(m, "share_id")?,
            host: field_from_row(m, "host")?,
            target: field_from_row(m, "target")?,
            guest: field_from_row(m, "guest")?,
            remount_policy: {
                let raw: Option<String> = field_from_row(m, "remount_policy")?;
                raw.as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(serde_json::from_str::<plugin_toolkit::storage::RemountPolicy>)
                    .transpose()
                    .unwrap_or(None)
            },
            health: {
                let raw: String = field_from_row(m, "health")?;
                serde_json::from_value(serde_json::Value::String(raw))
                    .unwrap_or(plugin_toolkit::storage::MountHealth::Missing)
            },
            active_route: field_from_row(m, "active_route")?,
            active_options: field_from_row(m, "active_options")?,
            drift: crate::mounts::OptionsDrift::of(field_from_row::<bool>(m, "drift")?),
            multi_mounted: field_from_row::<bool>(m, "multi_mounted")?,
            enabled: field_from_row::<bool>(m, "enabled")?,
        })
    }

    pub fn list() -> Result<Vec<EndpointRow>> {
        let reply = db_op(&DbOp::List {
            namespace: String::new(),
            table: TABLE.to_owned(),
        })?;
        reply.rows.iter().map(from_dbrow).collect()
    }

    pub fn get_by_id(id: &str) -> Result<Option<EndpointRow>> {
        let reply = db_op(&DbOp::Get {
            namespace: String::new(),
            table: TABLE.to_owned(),
            key_col: "id".to_owned(),
            key: id.to_owned(),
        })?;
        match reply.rows.first() {
            Some(r) => Ok(Some(from_dbrow(r)?)),
            None => Ok(None),
        }
    }

    pub fn get_by_host_name(host: &str, name: &str) -> Result<Option<EndpointRow>> {
        Ok(list()?
            .into_iter()
            .find(|m| m.host == host && m.name == name))
    }

    pub fn insert(ep: &EndpointRow) -> Result<()> {
        db_op(&DbOp::Insert {
            namespace: String::new(),
            table: TABLE.to_owned(),
            row: to_dbrow(ep),
        })?;
        Ok(())
    }

    pub fn update(ep: &EndpointRow) -> Result<bool> {
        let reply = db_op(&DbOp::Update {
            namespace: String::new(),
            table: TABLE.to_owned(),
            key_col: "id".to_owned(),
            row: to_dbrow(ep),
        })?;
        Ok(reply.affected > 0)
    }

    pub fn remove(id: &str) -> Result<bool> {
        let reply = db_op(&DbOp::Delete {
            namespace: String::new(),
            table: TABLE.to_owned(),
            key_col: "id".to_owned(),
            key: id.to_owned(),
        })?;
        Ok(reply.affected > 0)
    }
}

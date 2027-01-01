use db::table::value;
use plugin_toolkit::storage::{MountHealth, RemountPolicy};

pub const TABLE: &str = "mounts";

pub const LOCAL_TABLE: &str = "mount_state";

const LOCAL_COLS: &[&str] = &[
    "health",
    "active_route",
    "active_options",
    "drift",
    "multi_mounted",
];

const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS mounts (\n    \
    id TEXT NOT NULL UNIQUE,\n    \
    name TEXT NOT NULL,\n    \
    share_id TEXT NOT NULL,\n    \
    host TEXT NOT NULL,\n    \
    target TEXT NOT NULL,\n    \
    guest TEXT,\n    \
    remount_policy TEXT,\n    \
    enabled INTEGER NOT NULL DEFAULT 1,\n    \
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),\n    \
    PRIMARY KEY(host, name)\n);";

const CREATE_LOCAL_SQL: &str = "CREATE TABLE IF NOT EXISTS mount_state (\n    \
    host TEXT NOT NULL,\n    \
    name TEXT NOT NULL,\n    \
    health TEXT NOT NULL DEFAULT 'missing',\n    \
    active_route TEXT,\n    \
    active_options TEXT,\n    \
    drift INTEGER NOT NULL DEFAULT 0,\n    \
    multi_mounted INTEGER NOT NULL DEFAULT 0,\n    \
    PRIMARY KEY(host, name)\n);";

plugin_toolkit::inventory::submit! {
    plugin_toolkit::SchemaFragment { name: TABLE, sql: CREATE_TABLE_SQL }
}

plugin_toolkit::inventory::submit! {
    plugin_toolkit::SchemaFragment { name: LOCAL_TABLE, sql: CREATE_LOCAL_SQL }
}

inventory::submit! {
    db::consistent::ConsistentTable {
        table: TABLE,
        key: &["host", "name"],
        columns: &["id", "name", "share_id", "host", "target", "remount_policy", "enabled", "guest"],
        mutable: &["share_id", "target", "remount_policy", "enabled", "guest"],
        unique: &[&["id"]],
        local: Some(db::consistent::LocalColumns { table: LOCAL_TABLE, columns: LOCAL_COLS }),
        on_apply: None,
        verify: None,
        admit: None,
        delete: db::consistent::DeletePolicy::Verified,
        expires: None,
        node_only_read: false,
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

impl db::table::TableRow for EndpointRow {
    const TABLE: &'static str = TABLE;
    const KEY: &'static [&'static str] = &["host", "name"];
    const COLUMNS: &'static [&'static str] = Self::WRITTEN;
    const WRITTEN: &'static [&'static str] = &[
        "id",
        "name",
        "share_id",
        "host",
        "target",
        "remount_policy",
        "health",
        "active_route",
        "active_options",
        "drift",
        "multi_mounted",
        "enabled",
        "guest",
    ];

    fn key(&self) -> db::table::sqlite::Result<Vec<db::table::SqlValue>> {
        Ok(vec![value(&self.host)?, value(&self.name)?])
    }

    fn written(&self) -> db::table::sqlite::Result<Vec<db::table::SqlValue>> {
        let policy = self
            .remount_policy
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| db::table::sqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        let health = serde_json::to_value(self.health)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "missing".to_owned());
        Ok(vec![
            value(&self.id)?,
            value(&self.name)?,
            value(&self.share_id)?,
            value(&self.host)?,
            value(&self.target)?,
            value(&policy)?,
            value(&health)?,
            value(&self.active_route)?,
            value(&self.active_options)?,
            value(&self.drift.is_drifted())?,
            value(&self.multi_mounted)?,
            value(&self.enabled)?,
            value(&self.guest)?,
        ])
    }

    fn read(row: &db::table::SqlRow<'_>) -> db::table::sqlite::Result<Self> {
        let policy: Option<String> = row.get("remount_policy")?;
        let health: Option<String> = row.get("health")?;
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            share_id: row.get("share_id")?,
            host: row.get("host")?,
            target: row.get("target")?,
            remount_policy: policy
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .and_then(|s| serde_json::from_str::<RemountPolicy>(s).ok()),
            health: health
                .and_then(|h| serde_json::from_value(serde_json::Value::String(h)).ok())
                .unwrap_or(MountHealth::Missing),
            active_route: row.get("active_route")?,
            active_options: row.get("active_options")?,
            drift: OptionsDrift::of(row.get::<_, Option<bool>>("drift")?.unwrap_or_default()),
            multi_mounted: row
                .get::<_, Option<bool>>("multi_mounted")?
                .unwrap_or_default(),
            enabled: row.get("enabled")?,
            guest: row.get("guest")?,
        })
    }
}

pub mod endpoint_db {
    use super::EndpointRow;
    use anyhow::Result;
    use db::consistent::{Consistent, WriteOutcome};

    pub fn list() -> Result<Vec<EndpointRow>> {
        Consistent::<EndpointRow>::all()
    }

    pub fn get_by_id(id: &str) -> Result<Option<EndpointRow>> {
        Ok(Consistent::<EndpointRow>::matching(&[(
            "id",
            db::table::SqlValue::Text(id.to_owned()),
        )])?
        .into_iter()
        .next())
    }

    pub fn get_by_host_name(host: &str, name: &str) -> Result<Option<EndpointRow>> {
        Consistent::<EndpointRow>::get(&(host, name))
    }

    pub fn insert(ep: &EndpointRow) -> Result<()> {
        Consistent::<EndpointRow>::insert(ep)?
            .require(format_args!("mount `{}` on `{}`", ep.name, ep.host))
    }

    pub fn update(ep: &EndpointRow) -> Result<bool> {
        Ok(Consistent::<EndpointRow>::update(ep)? == WriteOutcome::Applied)
    }

    pub fn remove(id: &str) -> Result<bool> {
        let Some(ep) = get_by_id(id)? else {
            return Ok(false);
        };
        Ok(
            Consistent::<EndpointRow>::delete(&(ep.host.as_str(), ep.name.as_str()))?
                == WriteOutcome::Applied,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_db(f: impl FnOnce()) {
        let dir = tempfile::tempdir().unwrap();
        db::consistent::testing::solo();
        db::with_fragment_db(&dir.path().join("mounts.db"), f).unwrap();
    }

    fn mount(id: &str, host: &str, name: &str) -> EndpointRow {
        EndpointRow {
            id: id.to_owned(),
            name: name.to_owned(),
            share_id: "share-1".to_owned(),
            host: host.to_owned(),
            target: format!("/mnt/{name}"),
            remount_policy: None,
            health: MountHealth::Ok,
            active_route: Some("lan_v4".to_owned()),
            active_options: None,
            drift: OptionsDrift::Drifted,
            multi_mounted: false,
            enabled: true,
            guest: None,
        }
    }

    #[test]
    fn mounts_write_through_the_consistent_store_and_keep_local_state() {
        with_db(|| {
            endpoint_db::insert(&mount("m-1", "willow", "media")).unwrap();
            let stored = endpoint_db::get_by_host_name("willow", "media")
                .unwrap()
                .unwrap();
            assert_eq!(stored.id, "m-1");
            assert_eq!(stored.health, MountHealth::Ok);
            assert_eq!(stored.drift, OptionsDrift::Drifted);
            assert_eq!(stored.active_route.as_deref(), Some("lan_v4"));

            let mut moved = stored;
            moved.target = "/mnt/elsewhere".to_owned();
            moved.health = MountHealth::Missing;
            assert!(endpoint_db::update(&moved).unwrap());
            let stored = endpoint_db::get_by_id("m-1").unwrap().unwrap();
            assert_eq!(stored.target, "/mnt/elsewhere");
            assert_eq!(stored.health, MountHealth::Missing);

            assert!(endpoint_db::remove("m-1").unwrap());
            assert!(endpoint_db::list().unwrap().is_empty());
            assert!(!endpoint_db::remove("m-1").unwrap());
        });
    }

    #[test]
    fn host_and_name_identify_a_mount_and_ids_stay_unique() {
        with_db(|| {
            endpoint_db::insert(&mount("m-1", "willow", "media")).unwrap();
            assert!(endpoint_db::insert(&mount("m-2", "willow", "media")).is_err());
            assert!(endpoint_db::insert(&mount("m-1", "maple", "media")).is_err());
            endpoint_db::insert(&mount("m-2", "maple", "media")).unwrap();
            assert_eq!(endpoint_db::list().unwrap().len(), 2);
        });
    }
}

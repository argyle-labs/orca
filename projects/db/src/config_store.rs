use anyhow::{Context, Result, bail};
use contract::config_format::{AUTHORITY_KEY, RequiredAuthority, SECRET_REF_KEY};
use rusqlite::{Connection, OptionalExtension, params};
use utils::json::ConfigJson;

#[orca::object(no_schema, eq, verbatim)]
pub struct ConfigRow {
    pub id: String,
    pub host_owner: String,
    pub noun: String,
    pub name: String,
    pub json: String,
    pub is_replica: bool,
    pub updated_at: String,
    pub updated_by: String,
}

#[orca::object(no_schema, eq, verbatim)]
pub struct ConfigSchema {
    pub noun: String,
    pub schema_json: String,
    pub sensitive_fields: String,
    pub registered_at: String,
}

#[orca::object(no_schema, eq, verbatim)]
pub struct ConfigHistoryEntry {
    pub id: i64,
    pub row_id: String,
    pub prior_json: String,
    pub changed_at: String,
    pub changed_by: String,
}

pub fn register_schema(
    conn: &Connection,
    noun: &str,
    schema_json: &str,
    sensitive_fields: &[&str],
    authority: RequiredAuthority,
) -> Result<()> {
    let mut schema: ConfigJson = serde_json::from_str(schema_json)
        .with_context(|| format!("schema_json for noun {noun} is not valid JSON"))?;
    let Some(object) = schema.as_object_mut() else {
        bail!("schema_json for noun {noun} must be a JSON object");
    };
    object.insert(AUTHORITY_KEY.to_owned(), authority.as_str().into());
    let sensitive = serde_json::to_string(sensitive_fields)?;
    conn.execute(
        "INSERT INTO config_schemas (noun, schema_json, sensitive_fields)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(noun) DO UPDATE SET
             schema_json      = excluded.schema_json,
             sensitive_fields = excluded.sensitive_fields,
             registered_at    = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
        params![noun, schema.to_string(), sensitive],
    )?;
    Ok(())
}

impl ConfigSchema {
    pub fn schema(&self) -> Result<ConfigJson> {
        serde_json::from_str(&self.schema_json)
            .with_context(|| format!("registered schema for `{}` is not JSON", self.noun))
    }

    #[must_use]
    pub fn required_authority(&self) -> RequiredAuthority {
        let schema = self.schema().ok();
        RequiredAuthority::declared(
            schema
                .as_ref()
                .and_then(|s| s.get(AUTHORITY_KEY))
                .and_then(ConfigJson::as_str),
        )
    }

    #[must_use]
    pub fn secret_ref_fields(&self) -> Vec<String> {
        let mut fields: Vec<String> =
            serde_json::from_str(&self.sensitive_fields).unwrap_or_default();
        if let Ok(schema) = self.schema()
            && let Some(properties) = schema.get("properties").and_then(ConfigJson::as_object)
        {
            fields.extend(
                properties
                    .iter()
                    .filter(|(_, p)| {
                        p.get(SECRET_REF_KEY).and_then(ConfigJson::as_bool) == Some(true)
                    })
                    .map(|(name, _)| name.clone()),
            );
        }
        fields.sort();
        fields.dedup();
        fields
    }
}

pub fn get_schema(conn: &Connection, noun: &str) -> Result<Option<ConfigSchema>> {
    let r = conn
        .query_row(
            "SELECT noun, schema_json, sensitive_fields, registered_at
             FROM config_schemas WHERE noun = ?1",
            params![noun],
            |r| {
                Ok(ConfigSchema {
                    noun: r.get(0)?,
                    schema_json: r.get(1)?,
                    sensitive_fields: r.get(2)?,
                    registered_at: r.get(3)?,
                })
            },
        )
        .optional()?;
    Ok(r)
}

pub fn list_schemas(conn: &Connection) -> Result<Vec<ConfigSchema>> {
    let mut stmt = conn.prepare(
        "SELECT noun, schema_json, sensitive_fields, registered_at
         FROM config_schemas ORDER BY noun",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ConfigSchema {
            noun: r.get(0)?,
            schema_json: r.get(1)?,
            sensitive_fields: r.get(2)?,
            registered_at: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(crate = ::orca, tier = "consistent", table = "config_rows", unique = "noun,name,host_owner", mutable = "json,updated_at,updated_by", verify = holds_json, admit = owned_by_a_member)
)]
#[derive(orca::SqlRow)]
#[sql(table = "config_rows", key = "id")]
pub struct OwnedRow {
    pub id: String,
    pub host_owner: String,
    pub noun: String,
    pub name: String,
    pub json: String,
    pub updated_at: String,
    pub updated_by: String,
}

fn holds_json(_: &Connection, _: Option<&OwnedRow>, row: Option<&OwnedRow>) -> bool {
    row.is_none_or(|row| serde_json::from_str::<serde::de::IgnoredAny>(&row.json).is_ok())
}

fn owned_by_a_member(conn: &Connection, row: &OwnedRow) -> Result<(), String> {
    if row.noun.is_empty() {
        return Err("the row names no noun".to_owned());
    }
    if row.name.is_empty() {
        return Err("the row names no name".to_owned());
    }
    if row.host_owner.is_empty() {
        return Err("no system id on this node".to_owned());
    }
    if is_member(conn, &row.host_owner) {
        Ok(())
    } else {
        Err(format!("owner {} is not a member", row.host_owner))
    }
}

fn is_member(conn: &Connection, system_id: &str) -> bool {
    system_id == local_system_id(conn)
        || conn
            .query_row(
                "SELECT 1 FROM mesh_peers WHERE peer_id = ?1",
                params![system_id],
                |_| Ok(()),
            )
            .optional()
            .is_ok_and(|found| found.is_some())
}

const SELECT_ROW: &str = "SELECT id, host_owner, noun, name, json,
        host_owner <> COALESCE((SELECT value FROM settings WHERE key = 'host.system_id'), ''),
        updated_at, updated_by
   FROM config_rows";

pub fn list(
    conn: &Connection,
    noun: Option<&str>,
    host_owner: Option<&str>,
) -> Result<Vec<ConfigRow>> {
    let mut sql = format!("{SELECT_ROW} WHERE 1=1");
    let mut args: Vec<String> = Vec::new();
    if let Some(n) = noun {
        sql.push_str(" AND noun = ?");
        args.push(n.to_owned());
    }
    if let Some(h) = host_owner {
        sql.push_str(" AND host_owner = ?");
        args.push(h.to_owned());
    }
    sql.push_str(" ORDER BY noun, name, host_owner");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), row_from)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn count(conn: &Connection) -> Result<usize> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM config_rows", [], |r| r.get(0))?;
    Ok(usize::try_from(n).unwrap_or(0))
}

pub const LOCAL_SYSTEM_ID_SETTING: &str = "host.system_id";

pub(crate) fn setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        rusqlite::params![key],
        |row| row.get(0),
    )
    .ok()
}

pub fn local_system_id(conn: &Connection) -> String {
    setting(conn, LOCAL_SYSTEM_ID_SETTING).unwrap_or_default()
}

fn one(conn: &Connection, filter: &str, args: &[&str]) -> Result<Option<ConfigRow>> {
    Ok(conn
        .query_row(
            &format!("{SELECT_ROW} {filter}"),
            rusqlite::params_from_iter(args),
            row_from,
        )
        .optional()?)
}

pub fn get_owned(
    conn: &Connection,
    host_owner: &str,
    noun: &str,
    name: &str,
) -> Result<Option<ConfigRow>> {
    one(
        conn,
        "WHERE noun = ?1 AND name = ?2 AND host_owner = ?3",
        &[noun, name, host_owner],
    )
}

pub fn get(conn: &Connection, noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    let local = local_system_id(conn);
    one(
        conn,
        "WHERE noun = ?1 AND name = ?2
         ORDER BY host_owner <> ?3, updated_at DESC, id ASC
         LIMIT 1",
        &[noun, name, &local],
    )
}

pub fn get_local(conn: &Connection, noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    let local = local_system_id(conn);
    get_owned(conn, &local, noun, name)
}

pub fn get_by_id(conn: &Connection, row_id: &str) -> Result<Option<ConfigRow>> {
    one(conn, "WHERE id = ?1", &[row_id])
}

#[derive(Debug, Clone, Copy)]
pub struct RowKey<'a> {
    pub host_owner: &'a str,
    pub noun: &'a str,
    pub name: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub enum ConfigChange<'a> {
    Set {
        key: RowKey<'a>,
        payload_json: &'a str,
    },
    Delete {
        key: RowKey<'a>,
    },
}

impl<'a> ConfigChange<'a> {
    const fn key(&self) -> RowKey<'a> {
        match *self {
            Self::Set { key, .. } | Self::Delete { key } => key,
        }
    }
}

fn owned_by_this_host(local_host: &str, key: RowKey<'_>) -> Result<()> {
    if key.host_owner != local_host {
        bail!(
            "refusing to write config row owned by '{}' from host '{local_host}'",
            key.host_owner
        );
    }
    Ok(())
}

pub fn set(
    conn: &Connection,
    local_host: &str,
    key: RowKey<'_>,
    payload_json: &str,
    updated_by: &str,
) -> Result<bool> {
    let created = get_owned(conn, key.host_owner, key.noun, key.name)?.is_none();
    apply(
        conn,
        local_host,
        &[ConfigChange::Set { key, payload_json }],
        updated_by,
    )?;
    Ok(created)
}

pub fn delete(
    conn: &Connection,
    local_host: &str,
    key: RowKey<'_>,
    deleted_by: &str,
) -> Result<bool> {
    Ok(apply(
        conn,
        local_host,
        &[ConfigChange::Delete { key }],
        deleted_by,
    )? > 0)
}

pub fn apply(
    conn: &Connection,
    local_host: &str,
    changes: &[ConfigChange<'_>],
    updated_by: &str,
) -> Result<usize> {
    let mut history = Vec::new();
    let mut batch = Vec::new();
    for change in changes {
        let key = change.key();
        owned_by_this_host(local_host, key)?;
        let prior = get_owned(conn, key.host_owner, key.noun, key.name)?;
        match *change {
            ConfigChange::Set { payload_json, .. } => {
                serde_json::from_str::<serde::de::IgnoredAny>(payload_json).with_context(|| {
                    format!("payload for {}/{} is not valid JSON", key.noun, key.name)
                })?;
                batch.push((
                    false,
                    OwnedRow {
                        id: prior.as_ref().map_or_else(utils::id::new, |p| p.id.clone()),
                        host_owner: key.host_owner.to_owned(),
                        noun: key.noun.to_owned(),
                        name: key.name.to_owned(),
                        json: payload_json.to_owned(),
                        updated_at: utils::time::now().to_rfc3339(),
                        updated_by: updated_by.to_owned(),
                    },
                ));
            }
            ConfigChange::Delete { .. } => {
                if let Some(p) = &prior {
                    batch.push((true, owned(p)));
                }
            }
        }
        history.extend(prior);
    }
    let outcomes = crate::consistent::transaction(|tx| {
        for (removed, row) in &batch {
            if *removed {
                tx.delete::<OwnedRow, _>(row.id.as_str())?;
            } else {
                tx.upsert(row)?;
            }
        }
        Ok(())
    })?;
    for outcome in outcomes {
        outcome.require("config row write")?;
    }
    for prior in &history {
        record_history(conn, &prior.id, &prior.json, updated_by)?;
    }
    Ok(batch.len())
}

fn owned(row: &ConfigRow) -> OwnedRow {
    OwnedRow {
        id: row.id.clone(),
        host_owner: row.host_owner.clone(),
        noun: row.noun.clone(),
        name: row.name.clone(),
        json: row.json.clone(),
        updated_at: row.updated_at.clone(),
        updated_by: row.updated_by.clone(),
    }
}

pub fn history(conn: &Connection, row_id: &str) -> Result<Vec<ConfigHistoryEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, row_id, prior_json, changed_at, changed_by
         FROM config_history WHERE row_id = ?1 ORDER BY id DESC",
    )?;
    let rows = stmt.query_map(params![row_id], |r| {
        Ok(ConfigHistoryEntry {
            id: r.get(0)?,
            row_id: r.get(1)?,
            prior_json: r.get(2)?,
            changed_at: r.get(3)?,
            changed_by: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn record_history(
    conn: &Connection,
    row_id: &str,
    prior_json: &str,
    changed_by: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO config_history (row_id, prior_json, changed_by)
         VALUES (?1, ?2, ?3)",
        params![row_id, prior_json, changed_by],
    )?;
    Ok(())
}

pub fn newest_per_name<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    noun: &str,
) -> Result<Vec<(String, T)>> {
    let mut stmt = conn.prepare(
        "SELECT name, json FROM config_rows
          WHERE noun = ?1 ORDER BY name, updated_at DESC, host_owner DESC",
    )?;
    let rows = stmt.query_map(params![noun], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut newest: Vec<(String, T)> = Vec::new();
    for row in rows {
        let (name, json) = row?;
        if newest.last().is_some_and(|(held, _)| *held == name) {
            continue;
        }
        let value = serde_json::from_str(&json)
            .with_context(|| format!("{noun}/{name} row is malformed"))?;
        newest.push((name, value));
    }
    Ok(newest)
}

pub fn set_local<T: serde::Serialize>(
    conn: &Connection,
    noun: &str,
    name: &str,
    value: &T,
) -> Result<()> {
    let owner = local_system_id(conn);
    set(
        conn,
        &owner,
        RowKey {
            host_owner: &owner,
            noun,
            name,
        },
        &serde_json::to_string(value)?,
        &owner,
    )?;
    Ok(())
}

fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<ConfigRow> {
    Ok(ConfigRow {
        id: r.get(0)?,
        host_owner: r.get(1)?,
        noun: r.get(2)?,
        name: r.get(3)?,
        json: r.get(4)?,
        is_replica: r.get(5)?,
        updated_at: r.get(6)?,
        updated_by: r.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consistent::{ConsistentTables, TableOp};

    const LOCAL: &str = "host-g";
    const PEER: &str = "host-b";

    fn key<'a>(owner: &'a str, noun: &'a str, name: &'a str) -> RowKey<'a> {
        RowKey {
            host_owner: owner,
            noun,
            name,
        }
    }

    fn in_solo_db(test: impl FnOnce(&Connection)) {
        crate::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        let conn = crate::open_unencrypted(&path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            rusqlite::params![LOCAL_SYSTEM_ID_SETTING, LOCAL],
        )
        .unwrap();
        crate::with_thread_db_path(&path, || test(&conn));
    }

    fn put(conn: &Connection, noun: &str, name: &str, json: &str) -> bool {
        set(conn, LOCAL, key(LOCAL, noun, name), json, "test").unwrap()
    }

    fn peer_row(conn: &Connection, noun: &str, name: &str, json: &str, at: &str) {
        crate::testing::replicated_config_row(conn, key(PEER, noun, name), json, at).unwrap();
    }

    #[test]
    fn set_get_round_trip() {
        in_solo_db(|conn| {
            assert!(put(conn, "service", "plex", r#"{"runtime":"lxc:110"}"#));
            let r = get(conn, "service", "plex").unwrap().unwrap();
            assert_eq!((r.noun.as_str(), r.name.as_str()), ("service", "plex"));
            assert_eq!(r.host_owner, LOCAL);
            assert!(!r.is_replica);
            assert_eq!(r.json, r#"{"runtime":"lxc:110"}"#);
            assert!(utils::id::is_uuidv7(&r.id));
            assert_eq!(get_by_id(conn, &r.id).unwrap(), Some(r));
        });
    }

    #[test]
    fn an_update_keeps_the_id_and_records_history() {
        in_solo_db(|conn| {
            put(conn, "service", "plex", r#"{"v":1}"#);
            let first = get(conn, "service", "plex").unwrap().unwrap().id;
            assert!(!put(conn, "service", "plex", r#"{"v":2}"#));
            let row = get(conn, "service", "plex").unwrap().unwrap();
            assert_eq!(row.id, first);
            assert_eq!(row.json, r#"{"v":2}"#);
            let h = history(conn, &row.id).unwrap();
            assert_eq!(h.len(), 1);
            assert_eq!(h[0].prior_json, r#"{"v":1}"#);
        });
    }

    #[test]
    fn a_host_writes_only_the_rows_it_owns() {
        in_solo_db(|conn| {
            let err = set(conn, LOCAL, key(PEER, "service", "jellyfin"), "{}", "test").unwrap_err();
            assert!(err.to_string().contains("refusing to write"), "got: {err}");
            let err = delete(conn, LOCAL, key(PEER, "service", "jellyfin"), "test").unwrap_err();
            assert!(err.to_string().contains("refusing to write"), "got: {err}");
            assert_eq!(count(conn).unwrap(), 0);
        });
    }

    #[test]
    fn invalid_json_is_refused_before_it_is_proposed() {
        in_solo_db(|conn| {
            let err = set(conn, LOCAL, key(LOCAL, "service", "x"), "not-json", "test").unwrap_err();
            assert!(err.to_string().contains("not valid JSON"), "got: {err}");
            assert_eq!(count(conn).unwrap(), 0);
        });
    }

    #[test]
    fn delete_records_history_and_removes() {
        in_solo_db(|conn| {
            put(conn, "schedule", "host.backup", r#"{"cron":"0 * * * *"}"#);
            let row_id = get(conn, "schedule", "host.backup").unwrap().unwrap().id;
            assert!(delete(conn, LOCAL, key(LOCAL, "schedule", "host.backup"), "test").unwrap());
            assert!(get(conn, "schedule", "host.backup").unwrap().is_none());
            assert_eq!(history(conn, &row_id).unwrap().len(), 1);
            assert!(!delete(conn, LOCAL, key(LOCAL, "schedule", "host.backup"), "test").unwrap());
        });
    }

    #[test]
    fn a_recreated_row_is_a_new_id() {
        in_solo_db(|conn| {
            put(conn, "service", "plex", r#"{"v":1}"#);
            let gone = get(conn, "service", "plex").unwrap().unwrap().id;
            delete(conn, LOCAL, key(LOCAL, "service", "plex"), "test").unwrap();
            put(conn, "service", "plex", r#"{"v":2}"#);
            let live = get(conn, "service", "plex").unwrap().unwrap();
            assert_ne!(live.id, gone);
            assert_eq!(live.json, r#"{"v":2}"#);
        });
    }

    #[test]
    fn a_batch_of_changes_lands_together() {
        in_solo_db(|conn| {
            put(conn, "service", "old", "{}");
            let applied = apply(
                conn,
                LOCAL,
                &[
                    ConfigChange::Set {
                        key: key(LOCAL, "service", "a"),
                        payload_json: "1",
                    },
                    ConfigChange::Set {
                        key: key(LOCAL, "service", "b"),
                        payload_json: "2",
                    },
                    ConfigChange::Delete {
                        key: key(LOCAL, "service", "old"),
                    },
                ],
                "test",
            )
            .unwrap();
            assert_eq!(applied, 3);
            let names: Vec<String> = list(conn, Some("service"), None)
                .unwrap()
                .into_iter()
                .map(|r| r.name)
                .collect();
            assert_eq!(names, ["a", "b"]);
        });
    }

    #[test]
    fn a_batch_with_a_foreign_row_writes_nothing() {
        in_solo_db(|conn| {
            let err = apply(
                conn,
                LOCAL,
                &[
                    ConfigChange::Set {
                        key: key(LOCAL, "service", "a"),
                        payload_json: "1",
                    },
                    ConfigChange::Set {
                        key: key(PEER, "service", "b"),
                        payload_json: "2",
                    },
                ],
                "test",
            );
            assert!(err.is_err());
            assert_eq!(count(conn).unwrap(), 0);
        });
    }

    #[test]
    fn get_prefers_the_row_this_system_owns_over_a_replica() {
        in_solo_db(|conn| {
            peer_row(
                conn,
                "backup",
                "targets",
                r#"{"peer":true}"#,
                "2099-01-01T00:00:00Z",
            );
            assert!(get_local(conn, "backup", "targets").unwrap().is_none());
            let replica = get(conn, "backup", "targets").unwrap().unwrap();
            assert!(replica.is_replica);
            put(conn, "backup", "targets", r#"{"own":true}"#);
            let own = get(conn, "backup", "targets").unwrap().unwrap();
            assert_eq!(own.host_owner, LOCAL);
            assert!(!own.is_replica);
            assert_eq!(get_local(conn, "backup", "targets").unwrap(), Some(own));
        });
    }

    #[test]
    fn list_filters_by_noun_and_owner() {
        in_solo_db(|conn| {
            put(conn, "service", "plex", "{}");
            put(conn, "service", "jellyfin", "{}");
            put(conn, "schedule", "host.backup", "{}");
            peer_row(conn, "service", "plex", "{}", "2026-01-01T00:00:00Z");
            assert_eq!(list(conn, Some("service"), None).unwrap().len(), 3);
            assert_eq!(list(conn, None, Some(LOCAL)).unwrap().len(), 3);
            assert_eq!(list(conn, Some("service"), Some(PEER)).unwrap().len(), 1);
            assert!(list(conn, None, Some("host-z")).unwrap().is_empty());
        });
    }

    #[test]
    fn newest_per_name_picks_the_latest_writer() {
        in_solo_db(|conn| {
            peer_row(conn, "pins", "fleet", r#""peer""#, "2099-01-01T00:00:00Z");
            put(conn, "pins", "fleet", r#""own""#);
            put(conn, "pins", "solo", r#""only""#);
            let newest: Vec<(String, String)> = newest_per_name(conn, "pins").unwrap();
            assert_eq!(
                newest,
                [
                    ("fleet".to_owned(), "peer".to_owned()),
                    ("solo".to_owned(), "only".to_owned())
                ]
            );
        });
    }

    #[test]
    fn set_local_writes_under_this_system() {
        in_solo_db(|conn| {
            set_local(conn, "release", "sources", &vec!["a"]).unwrap();
            let row = get_owned(conn, LOCAL, "release", "sources")
                .unwrap()
                .unwrap();
            assert_eq!(row.json, r#"["a"]"#);
        });
    }

    fn row(owner: &str, json: &str) -> OwnedRow {
        OwnedRow {
            id: utils::id::new(),
            host_owner: owner.to_owned(),
            noun: "service".to_owned(),
            name: "plex".to_owned(),
            json: json.to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_by: "test".to_owned(),
        }
    }

    fn proposed(conn: &Connection, row: &OwnedRow) -> Result<()> {
        ConsistentTables::registered().validate(conn, &TableOp::upsert(row)?)
    }

    #[test]
    fn the_leader_admits_only_rows_owned_by_a_member() {
        let conn = crate::testing::test_conn().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            rusqlite::params![LOCAL_SYSTEM_ID_SETTING, LOCAL],
        )
        .unwrap();
        assert!(proposed(&conn, &row(LOCAL, "{}")).is_ok());
        assert!(proposed(&conn, &row("host-z", "{}")).is_err());
        assert!(proposed(&conn, &row("", "{}")).is_err());
        conn.execute(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, ca_cert_pem, first_seen_at, last_seen_at) VALUES (?1, 'z', '', 0, 0)",
            params!["host-z"],
        )
        .unwrap();
        assert!(proposed(&conn, &row("host-z", "{}")).is_ok());
    }

    #[test]
    fn every_node_refuses_a_row_that_is_not_json() {
        let conn = crate::testing::test_conn().unwrap();
        let tables = ConsistentTables::registered();
        let op = TableOp::upsert(&row(LOCAL, "not-json")).unwrap();
        assert_eq!(
            tables.transact(&conn, &[op]).unwrap(),
            vec![crate::consistent::WriteOutcome::Rejected]
        );
        assert_eq!(count(&conn).unwrap(), 0);
    }

    #[test]
    fn an_owner_a_noun_and_a_name_never_change() {
        let conn = crate::testing::test_conn().unwrap();
        let tables = ConsistentTables::registered();
        let stored = row(LOCAL, "{}");
        tables
            .apply(&conn, &TableOp::upsert(&stored).unwrap())
            .unwrap();
        let moved = OwnedRow {
            host_owner: PEER.to_owned(),
            ..stored
        };
        assert_eq!(
            tables
                .apply(&conn, &TableOp::upsert(&moved).unwrap())
                .unwrap(),
            crate::consistent::WriteOutcome::Rejected
        );
    }

    #[test]
    fn schema_register_and_get() {
        let conn = crate::testing::test_conn().unwrap();
        register_schema(
            &conn,
            "service",
            r#"{"type":"object","properties":{"runtime":{"type":"string"},"token":{"type":"string","x-orca-secret-ref":true}}}"#,
            &["api_key", "password"],
            RequiredAuthority::Billable,
        )
        .unwrap();
        let s = get_schema(&conn, "service").unwrap().unwrap();
        assert_eq!(s.noun, "service");
        let sensitive: Vec<String> = serde_json::from_str(&s.sensitive_fields).unwrap();
        assert_eq!(sensitive, vec!["api_key", "password"]);
        assert_eq!(s.required_authority(), RequiredAuthority::Billable);
        assert_eq!(s.secret_ref_fields(), vec!["api_key", "password", "token"]);
        assert_eq!(list_schemas(&conn).unwrap(), vec![s]);
    }

    #[test]
    fn a_schema_that_declares_no_authority_needs_elevated() {
        let s = ConfigSchema {
            noun: "service".to_owned(),
            schema_json: r#"{"type":"object","x-orca-authority":"root"}"#.to_owned(),
            sensitive_fields: "[]".to_owned(),
            registered_at: String::new(),
        };
        assert_eq!(s.required_authority(), RequiredAuthority::Elevated);
        let bare = ConfigSchema {
            schema_json: r#"{"type":"object"}"#.to_owned(),
            ..s
        };
        assert_eq!(bare.required_authority(), RequiredAuthority::Elevated);
        assert!(
            register_schema(
                &crate::testing::test_conn().unwrap(),
                "x",
                "[]",
                &[],
                RequiredAuthority::Admin
            )
            .is_err()
        );
    }
}

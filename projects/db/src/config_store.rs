use anyhow::{Context, Result, bail};
use contract::config_format::{AUTHORITY_KEY, RequiredAuthority, SECRET_REF_KEY};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::atomic::{AtomicI64, Ordering};
use utils::json::{ConfigJson, ReplicaJson};

pub const PEER_WRITABLE_NOUNS: &[&str] = &["display", "graphics", "host_status"];

#[derive::orca_struct(no_schema, eq, verbatim)]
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

#[derive::orca_struct(no_schema, eq, verbatim)]
pub struct ConfigSchema {
    pub noun: String,
    pub schema_json: String,
    pub sensitive_fields: String,
    pub registered_at: String,
}

#[derive::orca_struct(no_schema, eq, verbatim)]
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

pub fn list(
    conn: &Connection,
    noun: Option<&str>,
    host_owner: Option<&str>,
) -> Result<Vec<ConfigRow>> {
    let mut sql = String::from(
        "SELECT id, host_owner, noun, name, json, is_replica, updated_at, updated_by
         FROM config_rows WHERE 1=1",
    );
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

pub fn local_system_id(conn: &Connection) -> String {
    crate::settings::get(conn, LOCAL_SYSTEM_ID_SETTING)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub fn reconcile_ownership(conn: &Connection, local_id: &str) -> Result<usize> {
    let mut changed = 0usize;

    let mut stmt = conn.prepare(
        "SELECT id, host_owner, noun, name, json, is_replica, updated_at, updated_by
         FROM config_rows WHERE is_replica = 0 AND host_owner <> ?1",
    )?;
    let strays: Vec<ConfigRow> = stmt
        .query_map(params![local_id], row_from)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);

    for row in strays {
        if get_owned(conn, local_id, &row.noun, &row.name)?.is_some() {
            conn.execute("DELETE FROM config_rows WHERE id = ?1", params![row.id])?;
        } else {
            conn.execute(
                "UPDATE config_rows SET host_owner = ?2 WHERE id = ?1",
                params![row.id, local_id],
            )?;
        }
        changed += 1;
    }

    changed += conn.execute(
        "DELETE FROM config_rows
          WHERE is_replica = 1 AND host_owner <> ?1
            AND host_owner NOT IN (SELECT peer_id FROM mesh_peers)",
        params![local_id],
    )?;

    if changed > 0 {
        crate::replicate::notify_write("config_rows");
    }
    Ok(changed)
}

pub fn get_owned(
    conn: &Connection,
    host_owner: &str,
    noun: &str,
    name: &str,
) -> Result<Option<ConfigRow>> {
    let r = conn
        .query_row(
            "SELECT id, host_owner, noun, name, json, is_replica, updated_at, updated_by
             FROM config_rows WHERE noun = ?1 AND name = ?2 AND host_owner = ?3",
            params![noun, name, host_owner],
            row_from,
        )
        .optional()?;
    Ok(r)
}

pub fn get(conn: &Connection, noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    let r = conn
        .query_row(
            "SELECT id, host_owner, noun, name, json, is_replica, updated_at, updated_by
             FROM config_rows WHERE noun = ?1 AND name = ?2
             ORDER BY is_replica ASC, updated_at DESC, id ASC
             LIMIT 1",
            params![noun, name],
            row_from,
        )
        .optional()?;
    Ok(r)
}

pub fn get_local(conn: &Connection, noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    let r = conn
        .query_row(
            "SELECT id, host_owner, noun, name, json, is_replica, updated_at, updated_by
             FROM config_rows WHERE noun = ?1 AND name = ?2 AND is_replica = 0
             ORDER BY updated_at DESC, id ASC
             LIMIT 1",
            params![noun, name],
            row_from,
        )
        .optional()?;
    Ok(r)
}

#[derive(Debug, Clone, Copy)]
pub struct RowKey<'a> {
    pub host_owner: &'a str,
    pub noun: &'a str,
    pub name: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub struct MeshRowUpdate<'a> {
    pub payload_json: &'a str,
    pub updated_at: &'a str,
    pub updated_by: &'a str,
    pub is_replica: bool,
    pub uuidv7: &'a str,
    pub version: RowVersion<'a>,
}

const HLC_COUNTER_BITS: u32 = 16;

static HLC_LAST: AtomicI64 = AtomicI64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RowVersion<'a> {
    pub stamp: i64,
    pub origin: &'a str,
}

impl<'a> RowVersion<'a> {
    #[must_use]
    pub fn from_updated_at(updated_at: &str, origin: &'a str) -> Self {
        let millis =
            utils::time::Timestamp::parse_rfc3339(updated_at).map_or(0, |t| t.unix_millis());
        Self {
            stamp: millis << HLC_COUNTER_BITS,
            origin,
        }
    }

    const fn wall_millis(self) -> i64 {
        self.stamp >> HLC_COUNTER_BITS
    }
}

fn next_hlc_stamp(floor: i64) -> i64 {
    let wall = utils::time::now_millis_since_epoch() << HLC_COUNTER_BITS;
    let advance = |last: i64| wall.max(last + 1).max(floor + 1);
    let prev = HLC_LAST
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |last| {
            Some(advance(last))
        })
        .unwrap_or_else(|last| last);
    advance(prev)
}

fn observe_hlc_stamp(stamp: i64) {
    HLC_LAST.fetch_max(stamp, Ordering::SeqCst);
}

fn stored_version(conn: &Connection, key: RowKey<'_>) -> Result<Option<(i64, String)>> {
    Ok(conn
        .query_row(
            "SELECT version, origin FROM config_rows WHERE noun = ?1 AND name = ?2 AND host_owner = ?3",
            params![key.noun, key.name, key.host_owner],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub fn set(
    conn: &Connection,
    local_host: &str,
    key: RowKey<'_>,
    payload_json: &str,
    updated_by: &str,
) -> Result<bool> {
    let created = set_unannounced(conn, local_host, key, payload_json, updated_by)?;
    announce_rows_changed();
    Ok(created)
}

pub fn announce_rows_changed() {
    crate::replicate::notify_write("config_rows");
}

pub fn set_unannounced(
    conn: &Connection,
    local_host: &str,
    key: RowKey<'_>,
    payload_json: &str,
    updated_by: &str,
) -> Result<bool> {
    let RowKey {
        host_owner,
        noun,
        name,
    } = key;
    if host_owner != local_host {
        bail!(
            "refusing to write config row owned by '{host_owner}' from host '{local_host}' \
             — route via mesh once peer dispatch lands (§3.3)"
        );
    }
    serde_json::from_str::<serde::de::IgnoredAny>(payload_json)
        .with_context(|| format!("payload for {noun}/{name} is not valid JSON"))?;

    let prior = get_owned(conn, host_owner, noun, name)?;
    if let Some(p) = &prior {
        record_history(conn, &p.id, &p.json, updated_by)?;
    }
    let row_id = prior.as_ref().map_or_else(utils::id::new, |p| p.id.clone());
    let floor = stored_version(conn, key)?.map_or(0, |(stamp, _)| stamp);
    let stamp = next_hlc_stamp(floor);

    conn.execute(
        "INSERT INTO config_rows (id, host_owner, noun, name, json, is_replica, updated_at, updated_by, uuidv7, version, origin)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), ?6, ?1, ?7, ?2)
         ON CONFLICT(noun, name, host_owner) DO UPDATE SET
             json       = excluded.json,
             is_replica = 0,
             updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
             updated_by = excluded.updated_by,
             version    = excluded.version,
             origin     = excluded.origin",
        params![row_id, host_owner, noun, name, payload_json, updated_by, stamp],
    )?;
    crate::replication_ops::note_write(
        conn,
        "config_rows",
        "id",
        &row_id,
        utils::time::now_millis_since_epoch(),
    )?;
    Ok(prior.is_none())
}

pub fn upsert_mesh_row(
    conn: &Connection,
    key: RowKey<'_>,
    update: MeshRowUpdate<'_>,
) -> Result<bool> {
    let RowKey {
        host_owner,
        noun,
        name,
    } = key;
    let MeshRowUpdate {
        payload_json,
        updated_at,
        updated_by,
        is_replica,
        uuidv7,
        version,
    } = update;
    serde_json::from_str::<serde::de::IgnoredAny>(payload_json)
        .with_context(|| format!("mesh payload for {noun}/{name} is not valid JSON"))?;
    if let Err(reason) = ::replicate::replicate_table::check_incoming_lww(updated_at)
        .and_then(|_| ::replicate::replicate_table::check_incoming_millis(version.wall_millis()))
    {
        ::replicate::replicate_table::audit_reject(
            "config_rows",
            &(host_owner, noun, name),
            reason,
        );
        return Ok(false);
    }
    let row_id = if uuidv7.is_empty() {
        get_owned(conn, host_owner, noun, name)?.map_or_else(utils::id::new, |p| p.id)
    } else {
        uuidv7.to_owned()
    };
    let newer = stored_version(conn, key)?
        .is_none_or(|(stamp, origin)| (version.stamp, version.origin) > (stamp, origin.as_str()));
    let rep = i64::from(is_replica);
    let n = if newer {
        observe_hlc_stamp(version.stamp);
        conn.execute(
            "INSERT INTO config_rows (id, host_owner, noun, name, json, is_replica, updated_at, updated_by, uuidv7, version, origin)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?1, ?9, ?10)
             ON CONFLICT(noun, name, host_owner) DO UPDATE SET
                 json       = excluded.json,
                 is_replica = excluded.is_replica,
                 updated_at = excluded.updated_at,
                 updated_by = excluded.updated_by,
                 version    = excluded.version,
                 origin     = excluded.origin",
            params![
                row_id,
                host_owner,
                noun,
                name,
                payload_json,
                rep,
                updated_at,
                updated_by,
                version.stamp,
                version.origin
            ],
        )?
    } else {
        0
    };
    let converged = if !uuidv7.is_empty()
        && let Some(local) = get_owned(conn, host_owner, noun, name)?
        && uuidv7 < local.id.as_str()
    {
        conn.execute(
            "UPDATE config_history SET row_id = ?2 WHERE row_id = ?1",
            params![local.id, uuidv7],
        )?;
        conn.execute(
            "UPDATE config_rows SET id = ?2, uuidv7 = ?2 WHERE id = ?1",
            params![local.id, uuidv7],
        )?
    } else {
        0
    };
    Ok(n > 0 || converged > 0)
}

fn replicate_export(conn: &Connection) -> Result<ReplicaJson> {
    let mut stmt = conn.prepare(
        "SELECT host_owner, noun, name, json, updated_at, updated_by, uuidv7, version, origin
           FROM config_rows ORDER BY id",
    )?;
    let rows: Vec<ReplicaJson> = stmt
        .query_map([], |r| {
            Ok(serde_json::json!({
                "host_owner": r.get::<_, String>(0)?,
                "noun":       r.get::<_, String>(1)?,
                "name":       r.get::<_, String>(2)?,
                "json":       r.get::<_, String>(3)?,
                "updated_at": r.get::<_, String>(4)?,
                "updated_by": r.get::<_, String>(5)?,
                "uuidv7":     r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                "version":    r.get::<_, i64>(7)?,
                "origin":     r.get::<_, String>(8)?,
            }))
        })?
        .collect::<std::result::Result<_, _>>()?;
    Ok(ReplicaJson::Array(rows))
}

fn replicate_merge(conn: &Connection, rows: ReplicaJson) -> Result<usize> {
    let local = local_system_id(conn);
    let arr: Vec<ReplicaJson> = serde_json::from_value(rows).unwrap_or_default();
    let mut merged = 0usize;
    for row in arr {
        let field = |k: &str| {
            row.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned()
        };
        let host_owner = field("host_owner");
        let noun = field("noun");
        let name = field("name");
        if host_owner.is_empty() || noun.is_empty() || name.is_empty() {
            continue;
        }
        if !PEER_WRITABLE_NOUNS.contains(&noun.as_str()) {
            ::replicate::replicate_table::audit_reject(
                "config_rows",
                &(&host_owner, &noun, &name),
                "noun is local-only",
            );
            continue;
        }
        if ::replicate::replicate_table::current_merge_peer().as_deref()
            != Some(host_owner.as_str())
        {
            ::replicate::replicate_table::audit_reject(
                "config_rows",
                &(&host_owner, &noun, &name),
                "host_owner is not the sending peer",
            );
            continue;
        }
        let json = field("json");
        let updated_at = field("updated_at");
        let updated_by = {
            let u = field("updated_by");
            if u.is_empty() { "mesh".to_owned() } else { u }
        };
        let uuidv7 = field("uuidv7");
        let origin = {
            let o = field("origin");
            if o.is_empty() { host_owner.clone() } else { o }
        };
        let version = row
            .get("version")
            .and_then(ReplicaJson::as_i64)
            .map_or_else(
                || RowVersion::from_updated_at(&updated_at, &origin),
                |stamp| RowVersion {
                    stamp,
                    origin: &origin,
                },
            );
        let is_replica = local.is_empty() || host_owner != local;
        if upsert_mesh_row(
            conn,
            RowKey {
                host_owner: &host_owner,
                noun: &noun,
                name: &name,
            },
            MeshRowUpdate {
                payload_json: &json,
                updated_at: &updated_at,
                updated_by: &updated_by,
                is_replica,
                uuidv7: &uuidv7,
                version,
            },
        )? {
            merged += 1;
        }
    }
    Ok(merged)
}

inventory::submit! {
    ::replicate::ReplicatedRegistration {
        name: "config_rows",
        export: replicate_export,
        merge: replicate_merge,
        keys: &["id"],
        peer_delete: Some(peer_may_delete),
    }
}

fn peer_may_delete(conn: &Connection, row_id: &str) -> bool {
    let sender = ::replicate::replicate_table::current_merge_peer();
    conn.query_row(
        "SELECT noun, host_owner FROM config_rows WHERE id = ?1",
        params![row_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()
    .ok()
    .flatten()
    .is_some_and(|(noun, owner)| {
        PEER_WRITABLE_NOUNS.contains(&noun.as_str()) && sender.as_deref() == Some(owner.as_str())
    })
}

pub fn delete(
    conn: &Connection,
    local_host: &str,
    key: RowKey<'_>,
    deleted_by: &str,
) -> Result<bool> {
    let removed = delete_unannounced(conn, local_host, key, deleted_by)?;
    if removed {
        announce_rows_changed();
    }
    Ok(removed)
}

pub fn delete_unannounced(
    conn: &Connection,
    local_host: &str,
    key: RowKey<'_>,
    deleted_by: &str,
) -> Result<bool> {
    let RowKey {
        host_owner,
        noun,
        name,
    } = key;
    if host_owner != local_host {
        bail!(
            "refusing to delete config row owned by '{host_owner}' from host '{local_host}' \
             — route via mesh once peer dispatch lands (§3.3)"
        );
    }
    let Some(row) = get_owned(conn, host_owner, noun, name)? else {
        return Ok(false);
    };
    let row_id = row.id;
    record_history(conn, &row_id, &row.json, deleted_by)?;
    let n = conn.execute("DELETE FROM config_rows WHERE id = ?1", params![row_id])?;
    if n > 0 {
        crate::replication_ops::note_delete(
            conn,
            "config_rows",
            "id",
            &row_id,
            utils::time::now_millis_since_epoch(),
        )?;
    }
    Ok(n > 0)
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

pub fn get_by_id(conn: &Connection, row_id: &str) -> Result<Option<ConfigRow>> {
    let r = conn
        .query_row(
            "SELECT id, host_owner, noun, name, json, is_replica, updated_at, updated_by
             FROM config_rows WHERE id = ?1",
            params![row_id],
            row_from,
        )
        .optional()?;
    Ok(r)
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
    use crate::testing::test_conn;

    const LOCAL: &str = "host-g";

    fn set_local(conn: &Connection, noun: &str, name: &str, json: &str) -> Result<bool> {
        set(
            conn,
            LOCAL,
            RowKey {
                host_owner: LOCAL,
                noun,
                name,
            },
            json,
            "test",
        )
    }

    #[test]
    fn get_local_never_falls_back_to_a_replica() {
        let conn = test_conn().unwrap();
        upsert_mesh_row(
            &conn,
            RowKey {
                host_owner: "host-b",
                noun: "backup",
                name: "targets",
            },
            MeshRowUpdate {
                payload_json: r#"{"targets":[]}"#,
                updated_at: "2026-01-01T00:00:00Z",
                updated_by: "host-b",
                is_replica: true,
                uuidv7: "",
                version: RowVersion::from_updated_at("2026-01-01T00:00:00Z", "host-b"),
            },
        )
        .unwrap();
        assert!(get(&conn, "backup", "targets").unwrap().is_some());
        assert!(get_local(&conn, "backup", "targets").unwrap().is_none());

        set_local(&conn, "backup", "targets", r#"{"targets":[1]}"#).unwrap();
        let own = get_local(&conn, "backup", "targets").unwrap().unwrap();
        assert_eq!(own.host_owner, LOCAL);
        assert!(!own.is_replica);
    }

    #[test]
    fn set_get_round_trip() {
        #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
        struct Stored {
            runtime: String,
        }
        let conn = test_conn().unwrap();
        let created = set_local(&conn, "service", "plex", r#"{"runtime":"lxc:110"}"#).unwrap();
        assert!(created);

        let r = get(&conn, "service", "plex").unwrap().unwrap();
        assert_eq!(r.noun, "service");
        assert_eq!(r.name, "plex");
        assert_eq!(r.host_owner, "host-g");
        assert!(!r.is_replica);
        let v: Stored = serde_json::from_str(&r.json).unwrap();
        assert_eq!(v.runtime, "lxc:110");
    }

    #[test]
    fn set_records_history_on_update() {
        let conn = test_conn().unwrap();
        set_local(&conn, "service", "plex", r#"{"v":1}"#).unwrap();
        let created = set_local(&conn, "service", "plex", r#"{"v":2}"#).unwrap();
        assert!(!created, "second set should be an update");

        let row = get(&conn, "service", "plex").unwrap().unwrap();
        let h = history(&conn, &row.id).unwrap();
        assert_eq!(h.len(), 1);
        assert!(h[0].prior_json.contains("\"v\":1"));
    }

    #[test]
    fn cross_host_write_refused() {
        let conn = test_conn().unwrap();
        let err = set(
            &conn,
            "host-g",
            RowKey {
                host_owner: "host-b",
                noun: "service",
                name: "jellyfin",
            },
            "{}",
            "test",
        )
        .unwrap_err();
        assert!(err.to_string().contains("refusing to write"), "got: {err}");
    }

    #[test]
    fn delete_records_history_and_removes() {
        let conn = test_conn().unwrap();
        set_local(&conn, "schedule", "host.backup", r#"{"cron":"0 * * * *"}"#).unwrap();
        let row_id = get(&conn, "schedule", "host.backup").unwrap().unwrap().id;
        let removed = delete(
            &conn,
            LOCAL,
            RowKey {
                host_owner: LOCAL,
                noun: "schedule",
                name: "host.backup",
            },
            "test",
        )
        .unwrap();
        assert!(removed);
        assert!(get(&conn, "schedule", "host.backup").unwrap().is_none());

        let h = history(&conn, &row_id).unwrap();
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn delete_records_a_replication_op() {
        let conn = test_conn().unwrap();
        set_local(&conn, "schedule", "host.backup", r#"{"cron":"@daily"}"#).unwrap();
        let row_id = get(&conn, "schedule", "host.backup").unwrap().unwrap().id;
        delete(
            &conn,
            LOCAL,
            RowKey {
                host_owner: LOCAL,
                noun: "schedule",
                name: "host.backup",
            },
            "test",
        )
        .unwrap();
        let op: String = conn
            .query_row(
                "SELECT op FROM replication_ops WHERE entity='config_rows' AND key_val=?1",
                params![row_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(op, "delete", "delete must leave a durable command-log op");
    }

    #[test]
    fn a_recreated_row_survives_the_earlier_tombstone() {
        let conn = test_conn().unwrap();
        set_local(&conn, "service", "plex", r#"{"v":1}"#).unwrap();
        let gone = get(&conn, "service", "plex").unwrap().unwrap().id;
        delete(
            &conn,
            LOCAL,
            RowKey {
                host_owner: LOCAL,
                noun: "service",
                name: "plex",
            },
            "test",
        )
        .unwrap();

        set_local(&conn, "service", "plex", r#"{"v":2}"#).unwrap();
        let live = get(&conn, "service", "plex").unwrap().unwrap().id;
        assert_ne!(live, gone, "a new row is a new id");

        let op: String = conn
            .query_row(
                "SELECT op FROM replication_ops WHERE entity='config_rows' AND key_val=?1",
                params![gone],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(op, "delete", "the tombstone names the row that was deleted");

        crate::replication_ops::apply_pending_deletes(&conn).unwrap();
        let row = get(&conn, "service", "plex").unwrap().unwrap();
        assert_eq!(row.id, live, "the re-created row survives");
        assert!(row.json.contains("\"v\":2"));
    }

    #[test]
    fn the_id_is_a_uuidv7_not_a_rebuilt_key() {
        let conn = test_conn().unwrap();
        set_local(&conn, "host_status", "retention_max_mb", "25").unwrap();
        let row = get(&conn, "host_status", "retention_max_mb")
            .unwrap()
            .unwrap();
        assert!(
            utils::id::is_uuidv7(&row.id),
            "id must be a uuidv7, got {}",
            row.id
        );
        assert!(
            get_by_id(&conn, &row.id).unwrap().is_some(),
            "addressable by id"
        );
    }

    #[test]
    fn an_id_outlives_a_restatement_of_its_owner() {
        let conn = test_conn().unwrap();
        set_local(&conn, "host_status", "retention_days", "2").unwrap();
        let before = get(&conn, "host_status", "retention_days")
            .unwrap()
            .unwrap()
            .id;
        reconcile_ownership(&conn, LOCAL).unwrap();
        set_local(&conn, "host_status", "retention_days", "3").unwrap();
        let after = get(&conn, "host_status", "retention_days")
            .unwrap()
            .unwrap();
        assert_eq!(after.id, before);
        assert_eq!(after.json, "3");
    }

    fn stray_owned_row(conn: &Connection, owner: &str, noun: &str, name: &str, json: &str) {
        conn.execute(
            "INSERT INTO config_rows (id, host_owner, noun, name, json, is_replica, updated_at, updated_by, uuidv7)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, '2026-07-26T20:51:23Z', 'system.retention.set', ?1)",
            params![utils::id::new(), owner, noun, name, json],
        )
        .unwrap();
    }

    #[test]
    fn a_row_owned_by_a_dead_identity_comes_back_under_this_system() {
        let conn = test_conn().unwrap();
        stray_owned_row(
            &conn,
            "019e710a-b21c-79e0-bb76-2563af169c1c",
            "host_status",
            "retention_max_mb",
            "25",
        );
        assert_eq!(reconcile_ownership(&conn, LOCAL).unwrap(), 1);

        let row = get(&conn, "host_status", "retention_max_mb")
            .unwrap()
            .unwrap();
        assert_eq!(row.host_owner, LOCAL);
        assert_eq!(row.json, "25", "the value carries over");
        set_local(&conn, "host_status", "retention_max_mb", "50").unwrap();
        assert_eq!(
            get(&conn, "host_status", "retention_max_mb")
                .unwrap()
                .unwrap()
                .json,
            "50"
        );
    }

    #[test]
    fn a_stray_row_gives_way_to_the_one_this_system_already_holds() {
        let conn = test_conn().unwrap();
        set_local(&conn, "host_status", "retention_days", "2").unwrap();
        stray_owned_row(&conn, "dead-id", "host_status", "retention_days", "0.5");

        assert_eq!(reconcile_ownership(&conn, LOCAL).unwrap(), 1);
        let rows = list(&conn, Some("host_status"), None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].host_owner, LOCAL);
        assert_eq!(rows[0].json, "2");
    }

    #[test]
    fn a_replica_of_a_system_still_in_the_roster_is_kept() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, peer_port,
                                    ca_cert_pem, first_seen_at, last_seen_at)
             VALUES ('peer-b', 'host-b', 12002, '', 0, 0)",
            [],
        )
        .unwrap();
        merge_remote(
            &conn,
            RowKey {
                host_owner: "peer-b",
                noun: "graphics",
                name: "prefs",
            },
            "{}",
            "2026-07-05T10:00:00Z",
        );
        merge_remote(
            &conn,
            RowKey {
                host_owner: "gone-id",
                noun: "display",
                name: "target",
            },
            "{}",
            "2026-07-05T10:00:00Z",
        );

        assert_eq!(reconcile_ownership(&conn, LOCAL).unwrap(), 1);
        assert!(get(&conn, "graphics", "prefs").unwrap().is_some());
        assert!(get(&conn, "display", "target").unwrap().is_none());
    }

    #[test]
    fn reconcile_is_idempotent() {
        let conn = test_conn().unwrap();
        stray_owned_row(&conn, "dead-id", "host_status", "retention_days", "0.5");
        assert_eq!(reconcile_ownership(&conn, LOCAL).unwrap(), 1);
        assert_eq!(reconcile_ownership(&conn, LOCAL).unwrap(), 0);
    }

    #[test]
    fn get_prefers_the_row_this_system_owns_over_a_replica() {
        let conn = test_conn().unwrap();
        merge_remote(
            &conn,
            RowKey {
                host_owner: "peer-b",
                noun: "host_status",
                name: "retention_days",
            },
            "9",
            "2027-01-01T00:00:00Z",
        );
        set_local(&conn, "host_status", "retention_days", "2").unwrap();
        let row = get(&conn, "host_status", "retention_days")
            .unwrap()
            .unwrap();
        assert_eq!(row.host_owner, LOCAL, "this system's own row decides");
        assert_eq!(row.json, "2");
    }

    #[test]
    fn invalid_json_rejected() {
        let conn = test_conn().unwrap();
        let err = set_local(&conn, "service", "plex", "not-json").unwrap_err();
        assert!(err.to_string().contains("not valid JSON"), "got: {err}");
    }

    #[test]
    fn list_filters_by_noun_and_owner() {
        let conn = test_conn().unwrap();
        set_local(&conn, "service", "plex", "{}").unwrap();
        set_local(&conn, "service", "immich", "{}").unwrap();
        set_local(&conn, "schedule", "host.backup", "{}").unwrap();

        let services = list(&conn, Some("service"), None).unwrap();
        assert_eq!(services.len(), 2);

        let all_thor = list(&conn, None, Some("host-g")).unwrap();
        assert_eq!(all_thor.len(), 3);

        let none = list(&conn, None, Some("host-b")).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn schema_register_and_get() {
        let conn = test_conn().unwrap();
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
                &test_conn().unwrap(),
                "x",
                "[]",
                &[],
                RequiredAuthority::Admin
            )
            .is_err()
        );
    }

    #[test]
    fn unannounced_writes_leave_replication_to_the_caller() {
        let conn = test_conn().unwrap();
        let key = RowKey {
            host_owner: LOCAL,
            noun: "service",
            name: "media-1",
        };
        assert!(set_unannounced(&conn, LOCAL, key, r#"{"name":"media-1"}"#, "t").unwrap());
        assert!(
            get_owned(&conn, LOCAL, "service", "media-1")
                .unwrap()
                .is_some()
        );
        assert!(delete_unannounced(&conn, LOCAL, key, "t").unwrap());
        assert!(
            get_owned(&conn, LOCAL, "service", "media-1")
                .unwrap()
                .is_none()
        );
    }

    fn merge_remote(conn: &Connection, key: RowKey<'_>, json: &str, ts: &str) -> bool {
        upsert_mesh_row(
            conn,
            key,
            MeshRowUpdate {
                payload_json: json,
                updated_at: ts,
                updated_by: "mesh",
                is_replica: true,
                uuidv7: "",
                version: RowVersion::from_updated_at(ts, key.host_owner),
            },
        )
        .unwrap()
    }

    #[test]
    fn uuidv7_converges_to_min_across_peers() {
        let conn = test_conn().unwrap();
        let ts = "2026-07-05T10:00:00Z";
        upsert_mesh_row(
            &conn,
            RowKey {
                host_owner: "host-b",
                noun: "display",
                name: "t",
            },
            MeshRowUpdate {
                payload_json: r#"{"v":1}"#,
                updated_at: ts,
                updated_by: "mesh",
                is_replica: true,
                uuidv7: "ffff",
                version: RowVersion::from_updated_at(ts, "host-b"),
            },
        )
        .unwrap();
        assert!(
            upsert_mesh_row(
                &conn,
                RowKey {
                    host_owner: "host-b",
                    noun: "display",
                    name: "t"
                },
                MeshRowUpdate {
                    payload_json: r#"{"v":1}"#,
                    updated_at: ts,
                    updated_by: "mesh",
                    is_replica: true,
                    uuidv7: "0000",
                    version: RowVersion::from_updated_at(ts, "host-b"),
                }
            )
            .unwrap(),
            "adopting a smaller incoming id is a change"
        );
        let got = get_owned(&conn, "host-b", "display", "t")
            .unwrap()
            .unwrap()
            .id;
        assert_eq!(got, "0000", "peer converges DOWN to the smaller id");
        assert!(
            !upsert_mesh_row(
                &conn,
                RowKey {
                    host_owner: "host-b",
                    noun: "display",
                    name: "t"
                },
                MeshRowUpdate {
                    payload_json: r#"{"v":1}"#,
                    updated_at: ts,
                    updated_by: "mesh",
                    is_replica: true,
                    uuidv7: "eeee",
                    version: RowVersion::from_updated_at(ts, "host-b"),
                }
            )
            .unwrap(),
            "a larger id must not change the converged minimum"
        );
        let still = get_owned(&conn, "host-b", "display", "t")
            .unwrap()
            .unwrap()
            .id;
        assert_eq!(still, "0000", "minimum is stable");
    }

    #[test]
    fn mesh_row_stamps_is_replica_and_preserves_updated_at() {
        let conn = test_conn().unwrap();
        assert!(merge_remote(
            &conn,
            RowKey {
                host_owner: "host-b",
                noun: "display",
                name: "target"
            },
            r#"{"refresh":120}"#,
            "2026-07-05T10:00:00Z"
        ));
        let r = list(&conn, Some("display"), None).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].host_owner, "host-b");
        assert!(
            r[0].is_replica,
            "received remote row must be marked is_replica"
        );
        assert_eq!(
            r[0].updated_at, "2026-07-05T10:00:00Z",
            "origin ts preserved"
        );
    }

    #[test]
    fn peer_merge_drops_local_only_nouns() {
        let conn = test_conn().unwrap();
        let rows = serde_json::json!([
            {"host_owner": "host-b", "noun": "backup", "name": "targets", "json": "{}", "updated_at": "2026-07-05T10:00:00Z", "updated_by": "peer"},
            {"host_owner": "host-b", "noun": "ports", "name": "p", "json": "{}", "updated_at": "2026-07-05T10:00:00Z", "updated_by": "peer"},
            {"host_owner": "host-b", "noun": "display", "name": "target", "json": "{}", "updated_at": "2026-07-05T10:00:00Z", "updated_by": "peer"},
        ]);
        let n = ::replicate::replicate_table::with_merge_peer("host-b", || {
            replicate_merge(&conn, rows).unwrap()
        });
        assert_eq!(n, 1);
        assert!(get(&conn, "backup", "targets").unwrap().is_none());
        assert!(get(&conn, "display", "target").unwrap().is_some());
    }

    #[test]
    fn mesh_row_lww_compares_instants_not_strings() {
        let conn = test_conn().unwrap();
        merge_remote(
            &conn,
            RowKey {
                host_owner: "host-b",
                noun: "display",
                name: "target",
            },
            r#"{"v":1}"#,
            "2026-07-05T10:00:00Z",
        );
        for bad in [
            "9",
            "2026-07-05t11:00:00z",
            "2026-07-05T11:00:00+14:00",
            "2026-07-05T11:00:00.5Z",
        ] {
            assert!(
                !merge_remote(
                    &conn,
                    RowKey {
                        host_owner: "host-b",
                        noun: "display",
                        name: "target"
                    },
                    r#"{"v":9}"#,
                    bad
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn mesh_row_rejects_future_and_unparseable_lww() {
        let conn = test_conn().unwrap();
        merge_remote(
            &conn,
            RowKey {
                host_owner: "host-b",
                noun: "display",
                name: "target",
            },
            r#"{"v":1}"#,
            "2026-07-05T10:00:00Z",
        );
        for bad in ["9999-01-01T00:00:00Z", "zzzz"] {
            assert!(!merge_remote(
                &conn,
                RowKey {
                    host_owner: "host-b",
                    noun: "display",
                    name: "target"
                },
                r#"{"v":9}"#,
                bad
            ));
        }
        assert!(
            get(&conn, "display", "target")
                .unwrap()
                .unwrap()
                .json
                .contains("\"v\":1")
        );
    }

    #[test]
    fn mesh_row_is_last_write_wins() {
        let conn = test_conn().unwrap();
        merge_remote(
            &conn,
            RowKey {
                host_owner: "host-b",
                noun: "display",
                name: "target",
            },
            r#"{"v":1}"#,
            "2026-07-05T10:00:00Z",
        );
        assert!(
            !merge_remote(
                &conn,
                RowKey {
                    host_owner: "host-b",
                    noun: "display",
                    name: "target"
                },
                r#"{"v":0}"#,
                "2026-07-05T09:00:00Z"
            ),
            "older must not overwrite"
        );
        assert!(
            get(&conn, "display", "target")
                .unwrap()
                .unwrap()
                .json
                .contains("\"v\":1")
        );
        assert!(merge_remote(
            &conn,
            RowKey {
                host_owner: "host-b",
                noun: "display",
                name: "target"
            },
            r#"{"v":2}"#,
            "2026-07-05T11:00:00Z"
        ));
        assert!(
            get(&conn, "display", "target")
                .unwrap()
                .unwrap()
                .json
                .contains("\"v\":2")
        );
    }

    #[test]
    fn replicate_export_includes_owned_and_replicas() {
        let conn = test_conn().unwrap();
        set_local(&conn, "display", "target", r#"{"mine":true}"#).unwrap();
        merge_remote(
            &conn,
            RowKey {
                host_owner: "host-b",
                noun: "graphics",
                name: "prefs",
            },
            r#"{"theirs":true}"#,
            "2026-07-05T10:00:00Z",
        );
        let arr = replicate_export(&conn).unwrap();
        assert_eq!(
            arr.as_array().unwrap().len(),
            2,
            "export must include owned rows AND replicas"
        );
    }

    #[test]
    fn peer_rows_must_be_owned_by_the_sender() {
        let conn = test_conn().unwrap();
        crate::settings::set(&conn, LOCAL_SYSTEM_ID_SETTING, LOCAL).unwrap();
        let bundle = serde_json::json!([
            {"host_owner": LOCAL, "noun": "display", "name": "target", "json": "{\"restored\":true}", "updated_at": "2026-07-05T10:00:00Z", "updated_by": "peer"},
            {"host_owner": "host-c", "noun": "display", "name": "other", "json": "{}", "updated_at": "2026-07-05T10:00:00Z", "updated_by": "peer"},
            {"host_owner": "host-b", "noun": "graphics", "name": "prefs", "json": "{\"x\":1}", "updated_at": "2026-07-05T10:00:00Z", "updated_by": "peer"}
        ]);
        let n = ::replicate::replicate_table::with_merge_peer("host-b", || {
            replicate_merge(&conn, bundle).unwrap()
        });
        assert_eq!(n, 1);
        assert!(get(&conn, "display", "target").unwrap().is_none());
        assert!(get(&conn, "display", "other").unwrap().is_none());
        assert!(get(&conn, "graphics", "prefs").unwrap().unwrap().is_replica);
    }

    const NODE_A: &str = "host-a";
    const SAME_SECOND: &str = "2026-12-29T00:00:00Z";

    fn key_on(owner: &str) -> RowKey<'_> {
        RowKey {
            host_owner: owner,
            noun: "display",
            name: "target",
        }
    }

    fn write_on_a(conn: &Connection, i: usize) {
        set_unannounced(
            conn,
            NODE_A,
            key_on(NODE_A),
            &format!(r#"{{"v":{i}}}"#),
            "t",
        )
        .unwrap();
        conn.execute(
            "UPDATE config_rows SET updated_at = ?1",
            params![SAME_SECOND],
        )
        .unwrap();
    }

    fn ship_from_a(from: &Connection, to: &Connection) -> usize {
        let rows = replicate_export(from).unwrap();
        ::replicate::replicate_table::with_merge_peer(NODE_A, || replicate_merge(to, rows).unwrap())
    }

    fn json_on(conn: &Connection, owner: &str) -> String {
        get_owned(conn, owner, "display", "target")
            .unwrap()
            .unwrap()
            .json
    }

    #[test]
    fn every_write_within_one_second_reaches_every_peer() {
        let a = test_conn().unwrap();
        let eager = test_conn().unwrap();
        let late = test_conn().unwrap();
        for i in 0..200 {
            write_on_a(&a, i);
            assert_eq!(ship_from_a(&a, &eager), 1, "write {i} must replicate");
        }
        ship_from_a(&a, &late);
        for peer in [&eager, &late] {
            assert_eq!(json_on(peer, NODE_A), r#"{"v":199}"#);
        }
        assert_eq!(ship_from_a(&a, &eager), 0, "an equal version is a no-op");
    }

    fn merge_concurrent(conn: &Connection, json: &str, origin: &str) {
        upsert_mesh_row(
            conn,
            key_on("host-b"),
            MeshRowUpdate {
                payload_json: json,
                updated_at: SAME_SECOND,
                updated_by: origin,
                is_replica: true,
                uuidv7: "",
                version: RowVersion {
                    stamp: 7 << HLC_COUNTER_BITS,
                    origin,
                },
            },
        )
        .unwrap();
    }

    #[test]
    fn concurrent_writes_resolve_to_one_winner_everywhere() {
        let first = test_conn().unwrap();
        let second = test_conn().unwrap();
        merge_concurrent(&first, r#"{"from":"x"}"#, "node-x");
        merge_concurrent(&first, r#"{"from":"y"}"#, "node-y");
        merge_concurrent(&second, r#"{"from":"y"}"#, "node-y");
        merge_concurrent(&second, r#"{"from":"x"}"#, "node-x");
        assert_eq!(json_on(&first, "host-b"), r#"{"from":"y"}"#);
        assert_eq!(json_on(&second, "host-b"), r#"{"from":"y"}"#);
    }

    #[test]
    fn a_peer_behind_converges_after_repair() {
        let a = test_conn().unwrap();
        let peer = test_conn().unwrap();
        write_on_a(&a, 1);
        ship_from_a(&a, &peer);
        write_on_a(&a, 2);
        write_on_a(&a, 3);
        assert_ne!(
            crate::replicate::roots(&a).unwrap().get("config_rows"),
            crate::replicate::roots(&peer).unwrap().get("config_rows")
        );
        let bundle = crate::replicate::export_all(&a).unwrap();
        ::replicate::replicate_table::with_merge_peer(NODE_A, || {
            crate::replicate::merge_bundle(&peer, bundle).unwrap()
        });
        assert_eq!(json_on(&peer, NODE_A), r#"{"v":3}"#);
        assert_eq!(
            crate::replicate::roots(&a).unwrap().get("config_rows"),
            crate::replicate::roots(&peer).unwrap().get("config_rows")
        );
    }

    #[test]
    fn migration_orders_existing_rows_by_updated_at() {
        let conn = test_conn().unwrap();
        conn.execute_batch(include_str!(
            "../migrations/20261229000000__config_rows_version.down.sql"
        ))
        .unwrap();
        for (name, at) in [
            ("late", "2026-07-05T10:00:02Z"),
            ("early", "2026-07-05T10:00:00Z"),
            ("mid", "2026-07-05T10:00:01Z"),
        ] {
            conn.execute(
                "INSERT INTO config_rows (id, host_owner, noun, name, json, updated_at, uuidv7)
                 VALUES (?1, 'h', 'display', ?2, '{}', ?3, ?1)",
                params![utils::id::new(), name, at],
            )
            .unwrap();
        }
        conn.execute_batch(include_str!(
            "../migrations/20261229000000__config_rows_version.up.sql"
        ))
        .unwrap();
        let mut stmt = conn
            .prepare("SELECT name, version, origin, updated_at FROM config_rows ORDER BY version")
            .unwrap();
        let rows: Vec<(String, i64, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(names, ["early", "mid", "late"]);
        for (_, version, origin, at) in &rows {
            assert_eq!(origin, "h");
            assert_eq!(*version, RowVersion::from_updated_at(at, "h").stamp);
        }
    }
}

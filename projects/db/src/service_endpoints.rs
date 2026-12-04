//! Typed endpoints on service instances. `instance_id` is the `endpoints.id`
//! of a `service.instance` row; rows are mesh-replicated last-write-wins on
//! `updated_at`. A delete is a tombstone (`deleted_at`) so it replicates too.

#![allow(clippy::disallowed_types)]

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const TABLE: &str = "service_endpoints";
const COLUMNS: &[&str] = &[
    "id",
    "instance_id",
    "url",
    "protocol",
    "tags",
    "label",
    "updated_at",
    "deleted_at",
];
const SELECT_LIVE: &str = "SELECT id, instance_id, url, protocol, tags, label FROM service_endpoints WHERE deleted_at IS NULL";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceEndpointRow {
    pub id: String,
    pub instance_id: String,
    pub url: String,
    pub protocol: String,
    pub tags: Vec<String>,
    pub label: Option<String>,
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<ServiceEndpointRow> {
    let tags: String = r.get(4)?;
    Ok(ServiceEndpointRow {
        id: r.get(0)?,
        instance_id: r.get(1)?,
        url: r.get(2)?,
        protocol: r.get(3)?,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        label: r.get(5)?,
    })
}

pub fn list(conn: &Connection, instance_id: Option<&str>) -> Result<Vec<ServiceEndpointRow>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT_LIVE} AND (?1 IS NULL OR instance_id = ?1) ORDER BY id"
    ))?;
    let rows = stmt
        .query_map(params![instance_id], from_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<ServiceEndpointRow>> {
    Ok(conn
        .query_row(&format!("{SELECT_LIVE} AND id = ?1"), params![id], from_row)
        .optional()?)
}

pub fn upsert(conn: &Connection, row: &ServiceEndpointRow) -> Result<()> {
    if !utils::id::is_uuidv7(&row.id) {
        anyhow::bail!("service endpoint id must be a UUIDv7, got {:?}", row.id);
    }
    conn.execute(
        "INSERT INTO service_endpoints (id, instance_id, url, protocol, tags, label, updated_at, deleted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)
         ON CONFLICT(id) DO UPDATE SET instance_id = excluded.instance_id, url = excluded.url,
             protocol = excluded.protocol, tags = excluded.tags, label = excluded.label,
             deleted_at = NULL,
             updated_at = MAX(excluded.updated_at, service_endpoints.updated_at + 1)",
        params![
            row.id,
            row.instance_id,
            row.url,
            row.protocol,
            serde_json::to_string(&row.tags)?,
            row.label,
            utils::time::now_millis_since_epoch(),
        ],
    )?;
    Ok(())
}

pub fn delete(conn: &Connection, id: &str) -> Result<bool> {
    let now = utils::time::now_millis_since_epoch();
    Ok(conn.execute(
        "UPDATE service_endpoints SET deleted_at = ?2, updated_at = MAX(?2, updated_at + 1)
         WHERE id = ?1 AND deleted_at IS NULL",
        params![id, now],
    )? > 0)
}

/// Tombstones every live endpoint of `instance_id`; returns how many.
pub fn delete_for_instance(conn: &Connection, instance_id: &str) -> Result<usize> {
    let now = utils::time::now_millis_since_epoch();
    Ok(conn.execute(
        "UPDATE service_endpoints SET deleted_at = ?2, updated_at = MAX(?2, updated_at + 1)
         WHERE instance_id = ?1 AND deleted_at IS NULL",
        params![instance_id, now],
    )?)
}

fn export(conn: &Connection) -> Result<Value> {
    macro_runtime::replicate_table::export_table(conn, TABLE, COLUMNS, "id")
}

/// Paired members are trusted with endpoint config the same as the admin verbs
/// that write it, so a peer may introduce and rewrite every column, `url` included.
const PEER_WRITABLE: &[&str] = &[
    "instance_id",
    "url",
    "protocol",
    "tags",
    "label",
    "deleted_at",
];

fn merge(conn: &Connection, rows: Value) -> Result<usize> {
    macro_runtime::replicate_table::merge_table(
        conn,
        TABLE,
        COLUMNS,
        "id",
        "updated_at",
        PEER_WRITABLE,
        rows,
    )
}

inventory::submit! {
    macro_runtime::ReplicatedRegistration {
        name: TABLE,
        export,
        merge,
        keys: &["id"],
        peer_delete: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, instance: &str) -> ServiceEndpointRow {
        ServiceEndpointRow {
            id: id.into(),
            instance_id: instance.into(),
            url: "https://llm.example.com/v1".into(),
            protocol: "openai-compatible".into(),
            tags: vec!["llm".into()],
            label: Some("primary".into()),
        }
    }

    #[test]
    fn a_row_round_trips_updates_in_place_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = crate::open_default().unwrap();
            let a = row(&utils::id::new(), "inst-a");
            let b = row(&utils::id::new(), "inst-b");
            upsert(&conn, &a).unwrap();
            upsert(&conn, &b).unwrap();
            assert_eq!(get(&conn, &a.id).unwrap(), Some(a.clone()));
            assert_eq!(list(&conn, Some("inst-a")).unwrap(), vec![a.clone()]);
            assert_eq!(list(&conn, None).unwrap().len(), 2);

            let moved = ServiceEndpointRow {
                label: None,
                tags: vec![],
                ..a.clone()
            };
            upsert(&conn, &moved).unwrap();
            assert_eq!(get(&conn, &a.id).unwrap(), Some(moved));

            assert!(delete(&conn, &a.id).unwrap());
            assert!(!delete(&conn, &a.id).unwrap());
            assert_eq!(get(&conn, &a.id).unwrap(), None);
        });
    }

    #[test]
    fn a_new_row_and_its_later_edit_replicate_to_a_peer() {
        let here = crate::testing::test_conn();
        let peer = crate::testing::test_conn();
        let original = row(&utils::id::new(), "inst-a");
        upsert(&here, &original).unwrap();
        assert_eq!(merge(&peer, export(&here).unwrap()).unwrap(), 1);
        assert_eq!(get(&peer, &original.id).unwrap(), Some(original.clone()));

        let edited = ServiceEndpointRow {
            url: "https://llm2.example.com/v1".into(),
            protocol: "ollama".into(),
            tags: vec!["gpu".into()],
            label: None,
            ..original.clone()
        };
        upsert(&here, &edited).unwrap();
        assert_eq!(merge(&peer, export(&here).unwrap()).unwrap(), 1);
        assert_eq!(get(&peer, &original.id).unwrap(), Some(edited));
    }

    #[test]
    fn a_delete_replicates_and_a_stale_peer_copy_does_not_resurrect_it() {
        let here = crate::testing::test_conn();
        let peer = crate::testing::test_conn();
        let r = row(&utils::id::new(), "inst-a");
        upsert(&here, &r).unwrap();
        merge(&peer, export(&here).unwrap()).unwrap();
        let stale_peer_copy = export(&peer).unwrap();

        assert!(delete(&here, &r.id).unwrap());
        assert_eq!(merge(&here, stale_peer_copy).unwrap(), 0);
        assert_eq!(get(&here, &r.id).unwrap(), None);

        assert_eq!(merge(&peer, export(&here).unwrap()).unwrap(), 1);
        assert_eq!(get(&peer, &r.id).unwrap(), None);
        assert!(list(&peer, None).unwrap().is_empty());
    }

    #[test]
    fn a_non_uuidv7_id_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = crate::open_default().unwrap();
            assert!(upsert(&conn, &row("not-a-uuid", "i")).is_err());
        });
    }
}

use super::*;

const LOCAL: &str = "host-g";
const NODE_A: &str = "host-a";
const NODE_B: &str = "host-b";
const SAME_SECOND: &str = "2026-12-29T00:00:00Z";

fn on<R>(dir: &tempfile::TempDir, name: &str, f: impl FnOnce() -> R) -> R {
    db::with_thread_db_path(&dir.path().join(name), || {
        drop(db::open_default().unwrap());
        f()
    })
}

fn in_db<R>(f: impl FnOnce() -> R) -> R {
    let dir = tempfile::tempdir().unwrap();
    on(&dir, "orca.db", f)
}

fn key<'a>(owner: &'a str, noun: &'a str, name: &'a str) -> RowKey<'a> {
    RowKey {
        host_owner: owner,
        noun,
        name,
    }
}

fn write_local(noun: &str, name: &str, json: &str) -> bool {
    set(LOCAL, key(LOCAL, noun, name), json, "test").unwrap()
}

fn json_of(owner: &str, noun: &str, name: &str) -> String {
    get_owned(owner, noun, name).unwrap().unwrap().json
}

fn exported() -> ReplicaJson {
    db::table::reading(ConfigRow::export).unwrap()
}

fn ship_to(store: &ConfigStore, sender: &str, rows: ReplicaJson) -> usize {
    ::replicate::replicate_table::with_merge_peer(sender, || {
        db::table::in_transaction(|tx| store.merge(tx, rows)).unwrap()
    })
}

#[test]
fn schema_lock_matches_the_declared_tables() {
    db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
}

#[test]
fn a_local_write_round_trips_and_records_history() {
    in_db(|| {
        assert!(write_local("service", "plex", r#"{"v":1}"#));
        assert!(!write_local("service", "plex", r#"{"v":2}"#));
        let row = get("service", "plex").unwrap().unwrap();
        assert_eq!(row.host_owner, LOCAL);
        assert!(!row.is_replica);
        assert_eq!(row.uuidv7.as_deref(), Some(row.id.as_str()));
        let h = history(&row.id).unwrap();
        assert_eq!(h.len(), 1);
        assert!(h[0].prior_json.contains("\"v\":1"));
        assert!(set(LOCAL, key(LOCAL, "service", "x"), "not json", "t").is_err());
    });
}

#[test]
fn another_hosts_row_is_never_written_or_deleted_here() {
    in_db(|| {
        let err = set(LOCAL, key(NODE_B, "service", "j"), "{}", "t").unwrap_err();
        assert!(err.to_string().contains("refusing to write"), "got: {err}");
        let err = delete(LOCAL, key(NODE_B, "service", "j"), "t").unwrap_err();
        assert!(err.to_string().contains("refusing to delete"), "got: {err}");
    });
}

#[test]
fn a_delete_keeps_history_and_leaves_a_tombstone() {
    in_db(|| {
        write_local("schedule", "backup", r#"{"cron":"0 * * * *"}"#);
        let id = get("schedule", "backup").unwrap().unwrap().id;
        assert!(delete(LOCAL, key(LOCAL, "schedule", "backup"), "t").unwrap());
        assert!(!delete(LOCAL, key(LOCAL, "schedule", "backup"), "t").unwrap());
        assert!(get("schedule", "backup").unwrap().is_none());
        assert_eq!(history(&id).unwrap().len(), 1);
        let deleted = db::pool::with_pooled_or_open(|conn| {
            db::replication_ops::is_deleted(
                conn,
                ConfigRow::TABLE,
                &id,
                utils::time::now_millis_since_epoch(),
                i64::MAX / 2,
            )
        })
        .unwrap();
        assert!(deleted);
    });
}

#[test]
fn get_prefers_the_owned_row_and_get_local_never_reads_a_replica() {
    in_db(|| {
        upsert_mesh_row(
            key(NODE_B, "backup", "targets"),
            MeshRowUpdate::replica(r#"{"theirs":1}"#, "2026-01-01T00:00:00Z", NODE_B, NODE_B),
        )
        .unwrap();
        assert!(get("backup", "targets").unwrap().is_some());
        assert!(get_local("backup", "targets").unwrap().is_none());
        write_local("backup", "targets", r#"{"mine":1}"#);
        assert_eq!(get("backup", "targets").unwrap().unwrap().host_owner, LOCAL);
        assert_eq!(
            get_local("backup", "targets").unwrap().unwrap().host_owner,
            LOCAL
        );
        assert_eq!(list(Some("backup"), None).unwrap().len(), 2);
        assert_eq!(list(None, Some(NODE_B)).unwrap().len(), 1);
    });
}

#[test]
fn a_mesh_row_id_converges_to_the_smallest_across_peers() {
    in_db(|| {
        let ts = "2026-07-05T10:00:00Z";
        let update = |uuidv7| MeshRowUpdate {
            uuidv7,
            ..MeshRowUpdate::replica(r#"{"v":1}"#, ts, "mesh", NODE_B)
        };
        upsert_mesh_row(key(NODE_B, "display", "t"), update("ffff")).unwrap();
        let id = get_owned(NODE_B, "display", "t").unwrap().unwrap().id;
        let entry = ConfigHistoryEntry {
            id: 0,
            row_id: id,
            prior_json: "{}".to_owned(),
            changed_at: utils::time::now_rfc3339(),
            changed_by: "t".to_owned(),
            uuidv7: None,
        };
        Table::<ConfigHistoryEntry>::insert(&entry).unwrap();
        assert!(upsert_mesh_row(key(NODE_B, "display", "t"), update("0000")).unwrap());
        assert!(!upsert_mesh_row(key(NODE_B, "display", "t"), update("eeee")).unwrap());
        assert_eq!(
            get_owned(NODE_B, "display", "t").unwrap().unwrap().id,
            "0000"
        );
        assert_eq!(history("0000").unwrap().len(), 1);
    });
}

#[test]
fn a_peer_may_only_send_its_own_rows_of_peer_writable_nouns() {
    in_db(|| {
        settings::set(settings::LOCAL_SYSTEM_ID, LOCAL).unwrap();
        let bundle = serde_json::json!([
            {"host_owner": LOCAL, "noun": "display", "name": "target", "json": "{}", "updated_at": "2026-07-05T10:00:00Z"},
            {"host_owner": "host-c", "noun": "display", "name": "other", "json": "{}", "updated_at": "2026-07-05T10:00:00Z"},
            {"host_owner": NODE_B, "noun": "backup", "name": "targets", "json": "{}", "updated_at": "2026-07-05T10:00:00Z"},
            {"host_owner": NODE_B, "noun": "graphics", "name": "prefs", "json": "{}", "updated_at": "2026-07-05T10:00:00Z"}
        ]);
        assert_eq!(ship_to(&STORE, NODE_B, bundle), 1);
        assert!(get("display", "target").unwrap().is_none());
        assert!(get("backup", "targets").unwrap().is_none());
        let prefs = get("graphics", "prefs").unwrap().unwrap();
        assert!(prefs.is_replica);
        assert_eq!(prefs.updated_by, "mesh");
    });
}

#[test]
fn only_the_owning_peer_may_delete_a_peer_writable_row() {
    in_db(|| {
        write_local("backup", "targets", "{}");
        upsert_mesh_row(
            key(NODE_B, "display", "target"),
            MeshRowUpdate::replica("{}", "2026-07-05T10:00:00Z", NODE_B, NODE_B),
        )
        .unwrap();
        let local = get("backup", "targets").unwrap().unwrap().id;
        let theirs = get("display", "target").unwrap().unwrap().id;
        let may = |sender: &str, id: &str| {
            ::replicate::replicate_table::with_merge_peer(sender, || {
                db::table::reading(|tx| Ok(ConfigRow::peer_may_delete(tx, id))).unwrap()
            })
        };
        assert!(!may(NODE_B, &local));
        assert!(may(NODE_B, &theirs));
        assert!(!may("host-c", &theirs));
    });
}

#[test]
fn concurrent_writes_resolve_to_one_winner_everywhere() {
    let merge = |json: &str, origin: &str| {
        upsert_mesh_row(
            key(NODE_B, "display", "target"),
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
    };
    let dir = tempfile::tempdir().unwrap();
    on(&dir, "first.db", || {
        merge(r#"{"from":"x"}"#, "node-x");
        merge(r#"{"from":"y"}"#, "node-y");
        assert_eq!(json_of(NODE_B, "display", "target"), r#"{"from":"y"}"#);
    });
    on(&dir, "second.db", || {
        merge(r#"{"from":"y"}"#, "node-y");
        merge(r#"{"from":"x"}"#, "node-x");
        assert_eq!(json_of(NODE_B, "display", "target"), r#"{"from":"y"}"#);
    });
}

#[test]
fn every_write_within_one_second_reaches_a_peer() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..50 {
        let rows = on(&dir, "a.db", || {
            set(
                NODE_A,
                key(NODE_A, "display", "target"),
                &format!(r#"{{"v":{i}}}"#),
                "t",
            )
            .unwrap();
            exported()
        });
        let shipped = on(&dir, "peer.db", || ship_to(&STORE, NODE_A, rows));
        assert_eq!(shipped, 1, "write {i} must replicate");
    }
    on(&dir, "peer.db", || {
        assert_eq!(json_of(NODE_A, "display", "target"), r#"{"v":49}"#);
    });
}

fn wall_now() -> i64 {
    utils::time::now_millis_since_epoch()
}

fn wall_ahead() -> i64 {
    wall_now() + 3_000
}

#[test]
fn a_skewed_peer_converges_without_dragging_the_local_clock() {
    let ahead = ConfigStore::with_clock(wall_ahead);
    let local = ConfigStore::with_clock(wall_now);
    let dir = tempfile::tempdir().unwrap();
    let write = |store: &ConfigStore, owner: &str, json: &str| {
        db::table::in_transaction(|tx| {
            store.set_unannounced(
                tx,
                owner,
                key(owner, "display", "target"),
                LocalRowWrite {
                    payload_json: json,
                    updated_by: "t",
                },
            )
        })
        .unwrap();
        exported()
    };
    for i in 0..5 {
        let from_a = on(&dir, "a.db", || {
            write(&ahead, NODE_A, &format!(r#"{{"a":{i}}}"#))
        });
        let from_b = on(&dir, "b.db", || {
            let rows = write(&local, NODE_B, &format!(r#"{{"b":{i}}}"#));
            ship_to(&local, NODE_A, from_a);
            rows
        });
        on(&dir, "a.db", || ship_to(&ahead, NODE_B, from_b));
        let bound = i64::try_from(MAX_HLC_DRIFT.as_millis()).unwrap();
        assert!(local.clock_millis() <= wall_now() + bound);
    }
    on(&dir, "b.db", || {
        assert_eq!(json_of(NODE_A, "display", "target"), r#"{"a":4}"#);
    });
    on(&dir, "a.db", || {
        assert_eq!(json_of(NODE_B, "display", "target"), r#"{"b":4}"#);
    });
}

#[test]
fn reconcile_adopts_strays_and_drops_replicas_of_departed_systems() {
    in_db(|| {
        write_local("service", "kept", r#"{"mine":1}"#);
        let stray = |name: &str| {
            db::table::in_transaction(|tx| {
                tx.insert(&ConfigRow {
                    id: utils::id::new(),
                    host_owner: "dead-id".to_owned(),
                    noun: "service".to_owned(),
                    name: name.to_owned(),
                    json: "{}".to_owned(),
                    is_replica: false,
                    updated_at: utils::time::now_rfc3339(),
                    updated_by: "t".to_owned(),
                    uuidv7: None,
                    version: 0,
                    origin: String::new(),
                })
            })
            .unwrap();
        };
        stray("adopted");
        stray("kept");
        upsert_mesh_row(
            key("gone", "display", "target"),
            MeshRowUpdate::replica("{}", "2026-07-05T10:00:00Z", "gone", "gone"),
        )
        .unwrap();
        assert_eq!(reconcile_ownership(LOCAL, &[]).unwrap(), 3);
        assert_eq!(
            get_owned(LOCAL, "service", "adopted")
                .unwrap()
                .unwrap()
                .json,
            "{}"
        );
        assert_eq!(json_of(LOCAL, "service", "kept"), r#"{"mine":1}"#);
        assert_eq!(count().unwrap(), 2);
        assert_eq!(reconcile_ownership(LOCAL, &[]).unwrap(), 0);
    });
}

#[test]
fn a_schema_records_its_authority_and_secret_fields() {
    in_db(|| {
        register_schema(
            "service",
            r#"{"type":"object","properties":{"token":{"x-orca-secret-ref":true}}}"#,
            &["password"],
            RequiredAuthority::Admin,
        )
        .unwrap();
        register_schema(
            "service",
            r#"{"type":"object"}"#,
            &[],
            RequiredAuthority::Admin,
        )
        .unwrap();
        let schema = get_schema("service").unwrap().unwrap();
        assert_eq!(schema.required_authority(), RequiredAuthority::Admin);
        assert!(schema.secret_ref_fields().is_empty());
        assert!(schema.uuidv7.is_some());
        assert_eq!(list_schemas().unwrap().len(), 1);
        assert!(register_schema("bad", "[]", &[], RequiredAuthority::Admin).is_err());
    });
}

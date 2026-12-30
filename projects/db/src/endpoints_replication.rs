use anyhow::Result;
use rusqlite::Connection;
use utils::json::ReplicaJson;

const COLUMNS: &[&str] = &[
    "id",
    "provider",
    "name",
    "routes",
    "enabled",
    "auth_principal",
    "insecure",
    "created_at",
    "updated_at",
    "config",
];

fn export(conn: &Connection) -> Result<ReplicaJson> {
    ::replicate::replicate_table::export_table(conn, "endpoints", COLUMNS, "id")
}

fn merge(conn: &Connection, rows: ReplicaJson) -> Result<usize> {
    ::replicate::replicate_table::merge_table(
        conn,
        ::replicate::replicate_table::TableShape {
            table: "endpoints",
            columns: COLUMNS,
            pk: "id",
            lww: "updated_at",
            peer_writable: &[],
        },
        rows,
    )
}

inventory::submit! {
    ::replicate::ReplicatedRegistration {
        name: "endpoints",
        export,
        merge,
        keys: &["id"],
        peer_delete: None,
        unhashed: &[],
    }
}

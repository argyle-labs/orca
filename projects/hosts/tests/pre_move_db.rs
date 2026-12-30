#[test]
fn db_created_before_host_capabilities_moved_to_hosts_reapplies_nothing() {
    let conn = db::testing::pre_split_db_brought_current(&["host_capabilities"]).unwrap();
    hosts::host_capabilities::list_all(&conn).unwrap();
}

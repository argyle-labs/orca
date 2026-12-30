#[test]
fn db_created_before_service_endpoints_moved_to_system_services_reapplies_nothing() {
    let conn = db::testing::pre_split_db_brought_current(&[
        "service_endpoints",
        "service_endpoints_tombstones",
    ])
    .unwrap();
    system_services::service_endpoint_store::list(&conn, None).unwrap();
}

#[test]
fn db_created_before_schedule_owners_moved_to_system_lifecycle_reapplies_nothing() {
    let conn = db::testing::pre_split_db_brought_current(&[
        "schedule_owners",
        "schedule_owners_custody_cleared",
    ])
    .unwrap();
    system_lifecycle::schedule_owners::get(&conn, "nightly").unwrap();
}

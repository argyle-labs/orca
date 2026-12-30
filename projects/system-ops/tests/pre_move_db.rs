#[test]
fn db_created_before_session_events_moved_to_system_ops_reapplies_nothing() {
    let conn = db::testing::pre_split_db_brought_current(&[]).unwrap();
    system_ops::session_events::sweep(&conn, 14).unwrap();
    system_ops::session_events::search_events(&conn, "anything", 1).unwrap();
}

#[test]
fn db_created_before_dismissable_notifications_moved_to_notifications_reapplies_nothing() {
    db::testing::pre_split_db_brought_current(&["dismissable_notifications"]).unwrap();
}

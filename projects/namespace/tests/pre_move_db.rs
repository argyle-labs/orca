#[test]
fn db_created_before_profiles_moved_to_namespace_reapplies_nothing() {
    let conn = db::testing::pre_split_db_brought_current(&[
        "user_active_profile_uuidv7",
        "profile_shares_uuidv7",
        "profile_credentials_uuidv7",
    ])
    .unwrap();
    namespace::profiles::list_for_user(&conn, "u-1").unwrap();
    namespace::profile_creds::list(&conn, "p-1").unwrap();
}

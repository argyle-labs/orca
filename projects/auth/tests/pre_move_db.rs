#[test]
fn db_created_before_accounts_approvals_and_oauth_moved_to_auth_reapplies_nothing() {
    let conn = db::testing::pre_split_db_brought_current(&[
        "oauth_tokens_uuidv7",
        "approval_requests",
        "accounts",
        "account_owner",
    ])
    .unwrap();
    auth::oauth_store::get(&conn, "svc").unwrap();
    auth::user_two_factor::get(&conn, "u-1").unwrap();
}

#[test]
fn db_created_before_schedule_owners_moved_to_system_lifecycle_reapplies_nothing() {
    let conn = db::testing::pre_split_db_brought_current(&[
        "schedule_owners",
        "schedule_owners_custody_cleared",
    ])
    .unwrap();
    system_lifecycle::schedule_owners::get(&conn, "nightly").unwrap();
}

#[test]
fn scheduler_runs_detail_lookup_uses_the_job_id_index() {
    let conn = db::testing::test_conn().unwrap();
    let plan: String = conn
        .query_row(
            "EXPLAIN QUERY PLAN SELECT id FROM scheduler_runs WHERE job_name = 'nightly' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(3),
        )
        .unwrap();
    assert!(plan.contains("idx_scheduler_runs_job_id"), "{plan}");
}

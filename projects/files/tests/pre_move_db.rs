#[test]
fn db_created_before_doc_tables_moved_to_files_reapplies_nothing() {
    let conn = db::testing::pre_split_db_brought_current(&[
        "doc_roots_uuidv7",
        "doc_ignore_patterns_uuidv7",
    ])
    .unwrap();
    assert!(
        files::docs::list_ignore_patterns(&conn)
            .unwrap()
            .contains(&".git".to_owned())
    );
}

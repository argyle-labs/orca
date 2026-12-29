use db::testing::{bring_schema_current, migration_history, restore_dump};

#[test]
fn db_created_before_doc_tables_moved_to_files_reapplies_nothing() {
    let conn = restore_dump(include_str!("fixtures/pre_move_orca.sql")).unwrap();
    let before = migration_history(&conn).unwrap();
    assert!(before.iter().any(|(_, slug, _)| slug == "doc_roots_uuidv7"));
    assert!(
        before
            .iter()
            .any(|(_, slug, _)| slug == "doc_ignore_patterns_uuidv7")
    );

    bring_schema_current(&conn).unwrap();

    assert_eq!(migration_history(&conn).unwrap(), before);
    assert_eq!(
        usize::try_from(db::applied_count(&conn).unwrap()).unwrap(),
        db::migration_count().unwrap()
    );
    assert!(
        files::docs::list_ignore_patterns(&conn)
            .unwrap()
            .contains(&".git".to_owned())
    );
}

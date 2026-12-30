#[test]
fn db_created_before_model_tables_moved_to_model_reapplies_nothing() {
    let conn =
        db::testing::pre_split_db_brought_current(&["llm_providers_uuidv7", "models_uuidv7"])
            .unwrap();
    model::model_store::list(&conn).unwrap();
    model::llm::list(&conn).unwrap();
}

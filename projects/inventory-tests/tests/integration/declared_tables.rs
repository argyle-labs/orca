use std::collections::BTreeMap;

#[test]
fn every_declared_table_is_locked_and_migrated() {
    let locked = db::schema::Lock::parse(include_str!("../../../../schema.lock")).unwrap();
    let declared: BTreeMap<_, _> = db::schema::declarations()
        .into_iter()
        .map(|declared| (declared.name, declared.table))
        .collect();
    assert_eq!(locked.table, declared);
    db::schema::check_migrated(&db::testing::test_conn().unwrap()).unwrap();
}

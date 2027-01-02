use super::{DeclaredTable, Lock, TableDeclaration, plan};

#[orca::object(table = "widgets")]
struct WidgetV1 {
    #[orca(key)]
    id: String,
    label: String,
    #[orca(default = 0)]
    count: i64,
}

#[orca::object(table = "widgets")]
struct WidgetV2 {
    #[orca(key)]
    id: String,
    #[orca(was = "label", index)]
    title: String,
    #[orca(default = 0)]
    count: i64,
    note: Option<String>,
}

#[orca::object(table = "widgets")]
struct WidgetV3 {
    #[orca(key)]
    id: String,
    #[orca(index)]
    title: String,
    #[orca(default = 0)]
    count: Option<i64>,
    #[orca(drop)]
    note: Option<String>,
}

#[orca::object(table = "widgets")]
struct WidgetForgotten {
    #[orca(key)]
    id: String,
    #[orca(index)]
    title: String,
}

fn declared<T: DeclaredTable>() -> Vec<TableDeclaration> {
    vec![TableDeclaration::from(&T::SCHEMA)]
}

#[test]
fn a_new_table_is_created_and_dropped_on_the_way_down() {
    let created = plan(&declared::<WidgetV1>(), &Lock::default()).unwrap();
    assert_eq!(
        created.up,
        "CREATE TABLE widgets (\n    id TEXT PRIMARY KEY,\n    label TEXT NOT NULL,\n    count INTEGER NOT NULL DEFAULT 0\n);\n"
    );
    assert_eq!(created.down, "DROP TABLE widgets;\n");
    assert_eq!(
        Lock::parse(&created.lock.render().unwrap()).unwrap(),
        created.lock
    );
    assert!(
        plan(&declared::<WidgetV1>(), &created.lock)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_rename_an_added_column_and_an_index_alter_in_place() {
    let v1 = plan(&declared::<WidgetV1>(), &Lock::default())
        .unwrap()
        .lock;
    let v2 = plan(&declared::<WidgetV2>(), &v1).unwrap();
    assert_eq!(
        v2.up,
        "ALTER TABLE widgets RENAME COLUMN label TO title;\n\
         ALTER TABLE widgets ADD COLUMN note TEXT;\n\
         CREATE INDEX widgets_title ON widgets(title);\n"
    );
    assert_eq!(
        v2.down,
        "DROP INDEX widgets_title;\n\
         ALTER TABLE widgets RENAME COLUMN title TO label;\n\
         ALTER TABLE widgets DROP COLUMN note;\n"
    );
}

#[test]
fn a_nullability_change_rebuilds_the_table_and_cannot_go_down() {
    let v1 = plan(&declared::<WidgetV1>(), &Lock::default())
        .unwrap()
        .lock;
    let v2 = plan(&declared::<WidgetV2>(), &v1).unwrap().lock;
    let v3 = plan(&declared::<WidgetV3>(), &v2).unwrap();
    assert_eq!(
        v3.up,
        "-- orca:irreversible\n\
         CREATE TABLE widgets__rebuild (\n    id TEXT PRIMARY KEY,\n    title TEXT NOT NULL,\n    count INTEGER DEFAULT 0\n);\n\
         INSERT INTO widgets__rebuild (id, title, count) SELECT id, title, count FROM widgets;\n\
         DROP TABLE widgets;\n\
         ALTER TABLE widgets__rebuild RENAME TO widgets;\n\
         CREATE INDEX widgets_title ON widgets(title);\n"
    );
    assert_eq!(v3.down, "-- irreversible rebuild of widgets\nSELECT 1;\n");
}

#[test]
fn a_column_removed_without_drop_is_refused() {
    let v1 = plan(&declared::<WidgetV1>(), &Lock::default())
        .unwrap()
        .lock;
    let v2 = plan(&declared::<WidgetV2>(), &v1).unwrap().lock;
    let err = plan(&declared::<WidgetForgotten>(), &v2)
        .unwrap_err()
        .to_string();
    assert!(err.contains("`widgets.count`"), "{err}");
    assert!(err.contains("drop"), "{err}");
}

#[orca::object(
    table = "gadgets",
    index(name = "gadgets_one_main", columns = ["main"], unique, filter = "main = 1"),
    trigger(
        name = "gadgets_stamp",
        sql = "CREATE TRIGGER gadgets_stamp AFTER INSERT ON gadgets BEGIN SELECT 1; END"
    )
)]
struct GadgetV1 {
    #[orca(key)]
    id: String,
    #[orca(default = 0)]
    main: i64,
}

#[orca::object(
    table = "gadgets",
    index(name = "gadgets_one_main", columns = ["main"], unique, filter = "main = 1"),
    trigger(
        name = "gadgets_stamp",
        sql = "CREATE TRIGGER gadgets_stamp AFTER INSERT ON gadgets BEGIN SELECT 1; END"
    )
)]
struct GadgetV2 {
    #[orca(key)]
    id: String,
    #[orca(default = 0)]
    main: Option<i64>,
}

#[test]
fn a_rebuild_recreates_named_indexes_and_triggers_after_the_copy() {
    let v1 = plan(&declared::<GadgetV1>(), &Lock::default()).unwrap();
    assert!(v1.up.ends_with(
        "CREATE UNIQUE INDEX gadgets_one_main ON gadgets(main) WHERE main = 1;\n\
         CREATE TRIGGER gadgets_stamp AFTER INSERT ON gadgets BEGIN SELECT 1; END;\n"
    ));
    let v2 = plan(&declared::<GadgetV2>(), &v1.lock).unwrap();
    assert!(
        v2.up.ends_with(
            "ALTER TABLE gadgets__rebuild RENAME TO gadgets;\n\
             CREATE UNIQUE INDEX gadgets_one_main ON gadgets(main) WHERE main = 1;\n\
             CREATE TRIGGER gadgets_stamp AFTER INSERT ON gadgets BEGIN SELECT 1; END;\n"
        ),
        "{}",
        v2.up
    );
}

#[test]
fn a_dropped_column_reads_as_its_default() {
    use crate::table::TableRow;
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let row = conn
        .query_row("SELECT 'w' AS id, 't' AS title, 3 AS count", [], |row| {
            WidgetV3::read(row)
        })
        .unwrap();
    assert_eq!(
        (row.id.as_str(), row.title.as_str(), row.count, row.note),
        ("w", "t", Some(3), None)
    );
}

#[orca::object(no_schema, copy, eq, rename_all = "kebab-case")]
enum Shade {
    Light,
    Dark,
}

impl super::Column for Shade {
    const KIND: super::ColumnKind = super::ColumnKind::Text;
    const CHECK: Option<super::ColumnCheck> = Some(super::ColumnCheck::OneOf(&["light", "dark"]));
}

#[orca::object(table = "swatches")]
struct SwatchV1 {
    #[orca(key)]
    id: String,
    shade: Shade,
    #[orca(default = 0)]
    weight: i64,
}

#[orca::object(table = "swatches")]
struct SwatchV2 {
    #[orca(key)]
    id: String,
    shade: Shade,
    #[orca(default = 0)]
    weight: Option<i64>,
}

#[test]
fn an_enum_column_keeps_its_check_through_a_rebuild() {
    let created = plan(&declared::<SwatchV1>(), &Lock::default()).unwrap();
    assert!(
        created
            .up
            .contains("shade TEXT NOT NULL CHECK (shade IN ('light', 'dark'))"),
        "{}",
        created.up
    );
    let rebuilt = plan(&declared::<SwatchV2>(), &created.lock).unwrap();
    assert!(rebuilt.up.contains("swatches__rebuild"), "{}", rebuilt.up);
    assert!(
        rebuilt
            .up
            .contains("shade TEXT NOT NULL CHECK (shade IN ('light', 'dark'))"),
        "{}",
        rebuilt.up
    );
}

#[test]
fn a_declared_table_without_a_migration_is_reported() {
    let conn = crate::testing::test_conn().unwrap();
    let missing = super::check_migrated(&conn).unwrap_err().to_string();
    assert!(missing.contains("swatches."), "{missing}");
}

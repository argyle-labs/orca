use std::collections::HashSet;

use anyhow::{Result, bail};
use db::plugin_tables::{physical_table_name, validate_ident};
use plugin_abi::SchemaDecl;
use rusqlite::Connection;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SecretColumnMigration {
    pub moved: usize,
    pub already_stored: usize,
    pub skipped: usize,
    pub names: Vec<String>,
}

fn valid_instance(pk: &str) -> bool {
    !pk.is_empty() && !pk.contains('.') && !pk.chars().any(char::is_control)
}

pub fn migrate_secret_columns(
    conn: &Connection,
    principal: &str,
    decl: &SchemaDecl,
    dry_run: bool,
) -> Result<SecretColumnMigration> {
    let report = SecretColumnMigration::default();
    if !decl
        .tables
        .iter()
        .any(|t| t.columns.iter().any(|c| c.secret))
    {
        return Ok(report);
    }
    if decl.namespace != principal {
        bail!(
            "schema namespace `{}` is not the plugin id `{principal}`; refusing to migrate secret columns",
            decl.namespace
        );
    }
    let tx = conn.unchecked_transaction()?;
    let mut migration = ColumnMigration {
        tx: &tx,
        namespace: &decl.namespace,
        dry_run,
        seen: HashSet::new(),
        report,
    };
    for table in &decl.tables {
        migration.migrate_table(table)?;
    }
    let report = migration.report;
    tx.commit()?;
    Ok(report)
}

struct ColumnMigration<'a> {
    tx: &'a rusqlite::Transaction<'a>,
    namespace: &'a str,
    dry_run: bool,
    seen: HashSet<String>,
    report: SecretColumnMigration,
}

impl ColumnMigration<'_> {
    fn migrate_table(&mut self, table: &plugin_abi::TableDef) -> Result<()> {
        let secret_cols: Vec<_> = table.columns.iter().filter(|c| c.secret).collect();
        if secret_cols.is_empty() {
            return Ok(());
        }
        let Some(pk) = table.columns.iter().find(|c| c.constraints.primary_key) else {
            bail!(
                "table `{}` declares secret columns but no primary key",
                table.table
            );
        };
        validate_ident("column", &pk.name)?;
        let physical = physical_table_name(self.namespace, &table.table)?;
        for col in secret_cols {
            self.migrate_column(&physical, pk, col)?;
        }
        Ok(())
    }

    fn migrate_column(
        &mut self,
        physical: &str,
        pk: &plugin_abi::ColumnDef,
        col: &plugin_abi::ColumnDef,
    ) -> Result<()> {
        validate_ident("column", &col.name)?;
        let rows: Vec<(String, String)> = {
            let mut stmt = self.tx.prepare(&format!(
                "SELECT CAST(\"{pk}\" AS TEXT), CAST(\"{c}\" AS TEXT) FROM \"{physical}\" \
                 WHERE \"{pk}\" IS NOT NULL AND \"{c}\" IS NOT NULL AND \"{c}\" != ''",
                pk = pk.name,
                c = col.name
            ))?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let cleared = if col.constraints.not_null {
            "''"
        } else {
            "NULL"
        };
        for (instance, value) in rows {
            if !valid_instance(&instance) {
                self.report.skipped += 1;
                continue;
            }
            let name = format!("{}.{instance}.{}", self.namespace, col.name);
            if !self.seen.insert(name.clone()) {
                bail!(
                    "secret name `{name}` is produced by more than one table; refusing to migrate"
                );
            }
            let stored = crate::get(self.tx, &name)?.is_some();
            if stored {
                self.report.already_stored += 1;
            } else {
                self.report.moved += 1;
            }
            if !self.dry_run {
                self.move_value(&name, &value, stored)?;
                self.tx.execute(
                    &format!(
                        "UPDATE \"{physical}\" SET \"{c}\" = {cleared} \
                         WHERE CAST(\"{pk}\" AS TEXT) = ?1",
                        c = col.name,
                        pk = pk.name
                    ),
                    [&instance],
                )?;
            }
            self.report.names.push(name);
        }
        Ok(())
    }

    fn move_value(&self, name: &str, value: &str, stored: bool) -> Result<()> {
        if !stored {
            crate::upsert(self.tx, name, crate::BACKEND_INLINE, "", None)?;
            crate::write_inline_value(self.tx, name, value)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;
    use plugin_abi::{ColumnConstraints, ColumnDef, TableDef};

    fn col(name: &str) -> ColumnDef {
        ColumnDef {
            name: name.into(),
            sql_type: "TEXT".into(),
            ..Default::default()
        }
    }

    fn decl() -> SchemaDecl {
        SchemaDecl {
            instance_config: None,
            namespace: "acme".into(),
            tables: vec![TableDef {
                table: "endpoints".into(),
                columns: vec![
                    ColumnDef {
                        constraints: ColumnConstraints {
                            primary_key: true,
                            ..ColumnConstraints::default()
                        },
                        ..col("name")
                    },
                    ColumnDef {
                        secret: true,
                        ..col("token")
                    },
                ],
                indexes: vec![],
            }],
        }
    }

    fn seeded() -> Connection {
        let conn = test_conn().unwrap();
        db::plugin_tables::apply_decl(&conn, "acme", &decl()).unwrap();
        conn.execute_batch(
            "INSERT INTO plug__acme__endpoints (name, token) VALUES \
             ('a', 'tok-a'), ('b', ''), ('c', NULL)",
        )
        .unwrap();
        conn
    }

    fn column(conn: &Connection, name: &str) -> Option<String> {
        conn.query_row(
            "SELECT token FROM plug__acme__endpoints WHERE name = ?1",
            [name],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn moves_value_into_store_and_nulls_column() {
        let conn = seeded();
        let r = migrate_secret_columns(&conn, "acme", &decl(), false).unwrap();
        assert_eq!(r.moved, 1);
        assert_eq!(r.names, vec!["acme.a.token".to_owned()]);
        assert_eq!(
            crate::read_inline_value(&conn, "acme.a.token")
                .unwrap()
                .as_deref(),
            Some("tok-a")
        );
        assert_eq!(column(&conn, "a"), None);
    }

    #[test]
    fn is_idempotent() {
        let conn = seeded();
        migrate_secret_columns(&conn, "acme", &decl(), false).unwrap();
        let again = migrate_secret_columns(&conn, "acme", &decl(), false).unwrap();
        assert_eq!(again, SecretColumnMigration::default());
    }

    #[test]
    fn store_value_wins_over_column() {
        let conn = seeded();
        crate::upsert(&conn, "acme.a.token", "inline", "", None).unwrap();
        crate::write_inline_value(&conn, "acme.a.token", "kept").unwrap();
        let r = migrate_secret_columns(&conn, "acme", &decl(), false).unwrap();
        assert_eq!((r.moved, r.already_stored), (0, 1));
        assert_eq!(
            crate::read_inline_value(&conn, "acme.a.token")
                .unwrap()
                .as_deref(),
            Some("kept")
        );
        assert_eq!(column(&conn, "a"), None);
    }

    #[test]
    fn refuses_namespace_other_than_principal() {
        let conn = seeded();
        assert!(migrate_secret_columns(&conn, "evil", &decl(), false).is_err());
        assert!(crate::get(&conn, "acme.a.token").unwrap().is_none());
        assert_eq!(column(&conn, "a").as_deref(), Some("tok-a"));
    }

    #[test]
    fn skips_primary_keys_that_would_reshape_the_name() {
        let conn = seeded();
        conn.execute_batch(
            "INSERT INTO plug__acme__endpoints (name, token) VALUES \
             ('x.y', 'tok-dot'), ('', 'tok-empty'), ('..', 'tok-dots')",
        )
        .unwrap();
        let r = migrate_secret_columns(&conn, "acme", &decl(), false).unwrap();
        assert_eq!((r.moved, r.skipped), (1, 3));
        assert_eq!(column(&conn, "x.y").as_deref(), Some("tok-dot"));
        assert!(crate::get(&conn, "acme.x.y.token").unwrap().is_none());
    }

    #[test]
    fn colliding_tables_roll_back() {
        let conn = seeded();
        let mut d = decl();
        let mut other = d.tables[0].clone();
        other.table = "mirrors".into();
        d.tables.push(other);
        db::plugin_tables::apply_decl(&conn, &d.namespace, &d).unwrap();
        conn.execute_batch("INSERT INTO plug__acme__mirrors (name, token) VALUES ('a', 'tok-m')")
            .unwrap();
        assert!(migrate_secret_columns(&conn, "acme", &d, false).is_err());
        assert!(crate::get(&conn, "acme.a.token").unwrap().is_none());
        assert_eq!(column(&conn, "a").as_deref(), Some("tok-a"));
    }

    #[test]
    fn dry_run_reports_without_writing() {
        let conn = seeded();
        let r = migrate_secret_columns(&conn, "acme", &decl(), true).unwrap();
        assert_eq!(r.moved, 1);
        assert_eq!(r.names, vec!["acme.a.token".to_owned()]);
        assert!(crate::get(&conn, "acme.a.token").unwrap().is_none());
        assert_eq!(column(&conn, "a").as_deref(), Some("tok-a"));
    }
}

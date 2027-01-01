use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::consistent::{Cell, ConsistentTable, RowOp, TableOp, WriteOutcome};

pub use plugin_abi::{
    ColumnConstraints, ColumnDef as ColumnSpec, IndexDef as IndexSpec, SchemaDecl,
    TableDef as TableSchema,
};

#[orca::object(no_schema, eq, default, verbatim)]
pub struct MigrationReport {
    pub physical_table: String,
    pub created_table: bool,
    pub added_columns: Vec<String>,
    pub created_indexes: Vec<String>,
}

pub fn validate_ident(kind: &str, s: &str) -> Result<()> {
    let ok = !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_lowercase() || (i > 0 && b.is_ascii_digit()));
    if !ok {
        bail!("invalid {kind} identifier `{s}`: must match [a-z_][a-z0-9_]* (max 64)");
    }
    Ok(())
}

pub fn validate_segment(kind: &str, s: &str) -> Result<()> {
    validate_ident(kind, s)?;
    if s.contains("__") {
        bail!("invalid {kind} identifier `{s}`: must not contain `__`");
    }
    Ok(())
}

pub fn validate_principal(s: &str) -> Result<()> {
    if !contract::plugin::is_valid_plugin_id(s) {
        bail!(
            "invalid principal `{s}`: must match [a-z][a-z0-9-]* without trailing or doubled `-` (max 64)"
        );
    }
    Ok(())
}

pub fn namespace_segment(namespace: &str) -> Result<String> {
    validate_principal(namespace)?;
    Ok(namespace.replace('-', "_"))
}

fn validate_type(t: &str) -> Result<()> {
    match t.to_ascii_uppercase().as_str() {
        "TEXT" | "INTEGER" | "REAL" | "BLOB" | "NUMERIC" => Ok(()),
        other => bail!("invalid column type `{other}`: allowed TEXT|INTEGER|REAL|BLOB|NUMERIC"),
    }
}

pub fn physical_table_name(namespace: &str, table: &str) -> Result<String> {
    let ns = namespace_segment(namespace)?;
    validate_segment("table", table)?;
    Ok(format!("plug__{ns}__{table}"))
}

pub fn drop_namespace(conn: &Connection, namespace: &str) -> Result<Vec<String>> {
    let prefix = format!("plug__{}__", namespace_segment(namespace)?);
    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let mut tables: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|n| {
            n.strip_prefix(&prefix)
                .is_some_and(|t| validate_segment("table", t).is_ok())
        })
        .collect();
    tables.sort();
    conn.execute_batch("SAVEPOINT drop_namespace")?;
    for t in &tables {
        if let Err(e) = conn.execute_batch(&format!("DROP TABLE \"{t}\"")) {
            conn.execute_batch("ROLLBACK TO drop_namespace; RELEASE drop_namespace")?;
            return Err(e.into());
        }
    }
    conn.execute_batch("RELEASE drop_namespace")?;
    Ok(tables)
}

fn physical_index_name(namespace: &str, table: &str, index: &str) -> Result<String> {
    validate_ident("index", index)?;
    Ok(format!("plug__{namespace}__{table}__{index}"))
}

fn existing_columns(conn: &Connection, physical: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{physical}\")"))?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn column_ddl(c: &ColumnSpec) -> Result<String> {
    validate_ident("column", &c.name)?;
    validate_type(&c.sql_type)?;
    let mut ddl = format!("\"{}\" {}", c.name, c.sql_type.to_ascii_uppercase());
    if c.constraints.primary_key {
        ddl.push_str(" PRIMARY KEY");
    }
    if c.constraints.not_null {
        ddl.push_str(" NOT NULL");
    }
    if let Some(d) = &c.default {
        let Some(lit) = default_literal(d) else {
            bail!("column `{}` default `{d}` is not a literal", c.name);
        };
        _ = write!(ddl, " DEFAULT {lit}");
    }
    Ok(ddl)
}

fn default_literal(d: &str) -> Option<String> {
    let d = d.trim();
    let upper = d.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "NULL" | "CURRENT_TIMESTAMP" | "CURRENT_DATE" | "CURRENT_TIME"
    ) {
        return Some(upper);
    }
    if is_numeric_literal(d) {
        return Some(d.to_owned());
    }
    let inner = d.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut value = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\'' && chars.next() != Some('\'') {
            return None;
        }
        value.push(ch);
    }
    Some(format!("'{}'", value.replace('\'', "''")))
}

fn is_numeric_literal(d: &str) -> bool {
    let body = d.strip_prefix(['-', '+']).unwrap_or(d);
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e.strip_prefix(['-', '+']).unwrap_or(e))),
        None => (body, None),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    (!int.is_empty() || !frac.is_empty())
        && digits(int)
        && digits(frac)
        && exponent.is_none_or(|e| !e.is_empty() && digits(e))
}

fn apply(conn: &Connection, namespace: &str, schema: &TableSchema) -> Result<MigrationReport> {
    let physical = physical_table_name(namespace, &schema.table)?;
    if schema.columns.is_empty() {
        bail!("table `{}` declares no columns", schema.table);
    }

    let mut report = MigrationReport {
        physical_table: physical.clone(),
        ..Default::default()
    };

    let existing = existing_columns(conn, &physical)?;
    if existing.is_empty() {
        let cols = schema
            .columns
            .iter()
            .map(column_ddl)
            .collect::<Result<Vec<_>>>()?
            .join(", ");
        conn.execute_batch(&format!("CREATE TABLE \"{physical}\" ({cols})"))?;
        report.created_table = true;
    } else {
        for c in &schema.columns {
            validate_ident("column", &c.name)?;
            if let Some((_, live_type)) = existing.iter().find(|(n, _)| n == &c.name) {
                if !live_type.eq_ignore_ascii_case(&c.sql_type) {
                    bail!(
                        "column `{}.{}` is {live_type} on disk but declared {}; \
                         refusing implicit destructive retype",
                        schema.table,
                        c.name,
                        c.sql_type
                    );
                }
                continue;
            }
            if c.constraints.not_null && c.default.is_none() {
                bail!(
                    "new column `{}.{}` is NOT NULL but has no default; \
                     a default is required to add it to an existing table",
                    schema.table,
                    c.name
                );
            }
            conn.execute_batch(&format!(
                "ALTER TABLE \"{physical}\" ADD COLUMN {}",
                column_ddl(c)?
            ))?;
            report.added_columns.push(c.name.clone());
        }
    }

    for idx in &schema.indexes {
        let phys_idx = physical_index_name(namespace, &schema.table, &idx.name)?;
        if idx.columns.is_empty() {
            bail!("index `{}` lists no columns", idx.name);
        }
        for col in &idx.columns {
            validate_ident("column", col)?;
        }
        let cols = idx
            .columns
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let unique = if idx.unique { "UNIQUE " } else { "" };
        conn.execute_batch(&format!(
            "CREATE {unique}INDEX IF NOT EXISTS \"{phys_idx}\" ON \"{physical}\" ({cols})"
        ))?;
        report.created_indexes.push(phys_idx);
    }

    Ok(report)
}

pub fn apply_decl(
    conn: &Connection,
    principal: &str,
    decl: &SchemaDecl,
) -> Result<Vec<MigrationReport>> {
    if decl.tables.is_empty() {
        return Ok(Vec::new());
    }
    if decl.namespace.is_empty() {
        bail!("schema declaration lists tables but no namespace");
    }
    validate_principal(principal)?;
    if decl.namespace != principal {
        bail!(
            "plugin '{principal}' declared schema namespace '{}' — refusing foreign namespace",
            decl.namespace
        );
    }
    let mut reports = Vec::with_capacity(decl.tables.len());
    for table in &decl.tables {
        reports.push(apply(conn, &decl.namespace, table)?);
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        Connection::open_in_memory().expect("in-memory db")
    }

    fn schema_v1() -> TableSchema {
        TableSchema {
            table: "servers".into(),
            columns: vec![
                ColumnSpec {
                    name: "id".into(),
                    sql_type: "TEXT".into(),
                    constraints: ColumnConstraints {
                        not_null: true,
                        primary_key: true,
                    },
                    default: None,
                    secret: false,
                },
                ColumnSpec {
                    name: "url".into(),
                    sql_type: "TEXT".into(),
                    constraints: ColumnConstraints {
                        not_null: true,
                        primary_key: false,
                    },
                    default: None,
                    secret: false,
                },
            ],
            indexes: vec![IndexSpec {
                name: "by_url".into(),
                columns: vec!["url".into()],
                unique: false,
            }],
        }
    }

    #[test]
    fn drop_namespace_touches_only_that_exact_id() {
        let c = conn();
        for ns in ["foo", "foo-bar", "foox", "fo"] {
            apply(&c, ns, &schema_v1()).unwrap();
        }
        c.execute_batch("CREATE TABLE plug_foo__x (id TEXT)")
            .unwrap();
        assert_eq!(
            drop_namespace(&c, "foo").unwrap(),
            vec!["plug__foo__servers"]
        );
        let mut left: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        left.sort();
        assert_eq!(
            left,
            vec![
                "plug__fo__servers",
                "plug__foo_bar__servers",
                "plug__foox__servers",
                "plug_foo__x"
            ]
        );
        assert!(drop_namespace(&c, "foo").unwrap().is_empty());
        assert!(drop_namespace(&c, "f%").is_err());
    }

    #[test]
    fn physical_name_is_namespaced_and_isolating() {
        let n = physical_table_name("mcp", "servers").unwrap();
        assert_eq!(n, "plug__mcp__servers");
        assert!(physical_table_name("mcp", "plugins; DROP TABLE x").is_err());
        assert!(physical_table_name("../core", "servers").is_err());
        assert!(physical_table_name("MCP", "servers").is_err());
    }

    #[test]
    fn create_then_additive_migrate_preserves_data() {
        let c = conn();
        let r = apply(&c, "mcp", &schema_v1()).unwrap();
        assert!(r.created_table);
        assert_eq!(r.physical_table, "plug__mcp__servers");

        c.execute(
            "INSERT INTO \"plug__mcp__servers\" (id, url) VALUES ('a', 'http://x')",
            [],
        )
        .unwrap();

        let again = apply(&c, "mcp", &schema_v1()).unwrap();
        assert!(!again.created_table);
        assert!(again.added_columns.is_empty());

        let mut v2 = schema_v1();
        v2.columns.push(ColumnSpec {
            name: "label".into(),
            sql_type: "TEXT".into(),
            constraints: ColumnConstraints {
                not_null: false,
                primary_key: false,
            },
            default: None,
            secret: false,
        });
        v2.columns.push(ColumnSpec {
            name: "enabled".into(),
            sql_type: "INTEGER".into(),
            constraints: ColumnConstraints {
                not_null: true,
                primary_key: false,
            },
            default: Some("1".into()),
            secret: false,
        });
        let mig = apply(&c, "mcp", &v2).unwrap();
        assert_eq!(mig.added_columns, vec!["label", "enabled"]);

        let (url, enabled): (String, i64) = c
            .query_row(
                "SELECT url, enabled FROM \"plug__mcp__servers\" WHERE id='a'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(url, "http://x");
        assert_eq!(enabled, 1);
    }

    #[test]
    fn default_accepts_only_literals() {
        for (input, want) in [
            ("0", "0"),
            ("-12", "-12"),
            ("3.5", "3.5"),
            ("1e-3", "1e-3"),
            ("null", "NULL"),
            ("current_timestamp", "CURRENT_TIMESTAMP"),
            ("CURRENT_DATE", "CURRENT_DATE"),
            ("CURRENT_TIME", "CURRENT_TIME"),
            ("''", "''"),
            ("'pending'", "'pending'"),
            ("'it''s'", "'it''s'"),
        ] {
            assert_eq!(default_literal(input).as_deref(), Some(want), "{input}");
        }
        for bad in [
            "",
            "'unterminated",
            "'a' || 'b'",
            "'x'' ",
            "'a'b'",
            "1 + 1",
            "(SELECT 1)",
            "abs(1)",
            "x'00'",
            "TRUE",
            "1e",
            ".",
            "0) CHECK (1",
        ] {
            assert_eq!(default_literal(bad), None, "{bad}");
        }
    }

    #[test]
    fn non_literal_default_is_refused() {
        let c = conn();
        let mut bad = schema_v1();
        bad.columns.push(ColumnSpec {
            name: "evil".into(),
            sql_type: "TEXT".into(),
            constraints: ColumnConstraints {
                not_null: false,
                primary_key: false,
            },
            default: Some("(SELECT value FROM secrets)".into()),
            secret: false,
        });
        assert!(apply(&c, "mcp", &bad).is_err());
    }

    #[test]
    fn not_null_add_without_default_is_refused() {
        let c = conn();
        apply(&c, "mcp", &schema_v1()).unwrap();
        let mut bad = schema_v1();
        bad.columns.push(ColumnSpec {
            name: "required".into(),
            sql_type: "TEXT".into(),
            constraints: ColumnConstraints {
                not_null: true,
                primary_key: false,
            },
            default: None,
            secret: false,
        });
        assert!(apply(&c, "mcp", &bad).is_err());
    }

    #[test]
    fn conflicting_retype_is_refused_not_silently_rebuilt() {
        let c = conn();
        apply(&c, "mcp", &schema_v1()).unwrap();
        let mut retype = schema_v1();
        retype.columns[1].sql_type = "INTEGER".into();
        let err = apply(&c, "mcp", &retype).unwrap_err();
        assert!(err.to_string().contains("destructive retype"));
    }

    #[test]
    fn two_plugins_same_logical_table_are_isolated() {
        let c = conn();
        apply(&c, "mcp", &schema_v1()).unwrap();
        apply(&c, "docker", &schema_v1()).unwrap();
        c.execute(
            "INSERT INTO \"plug__mcp__servers\" (id, url) VALUES ('m', 'mcp')",
            [],
        )
        .unwrap();
        let docker_count: i64 = c
            .query_row("SELECT COUNT(*) FROM \"plug__docker__servers\"", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            docker_count, 0,
            "mcp's insert must not appear in docker's table"
        );
    }

    fn decl(namespace: &str) -> SchemaDecl {
        SchemaDecl {
            namespace: namespace.into(),
            tables: vec![schema_v1()],
            instance_config: None,
        }
    }

    #[test]
    fn apply_decl_binds_namespace_to_principal() {
        let c = conn();
        assert!(apply_decl(&c, "mcp", &decl("mcp")).is_ok());
        for (principal, ns) in [
            ("mcp", "docker"),
            ("mcp", "mcpx"),
            ("mcp", "mc"),
            ("mcp", "mcp_"),
            ("mcp", "MCP"),
            ("mcp", "mcp__x"),
            ("", "mcp"),
            ("mcp__x", "mcp__x"),
        ] {
            assert!(
                apply_decl(&c, principal, &decl(ns)).is_err(),
                "{principal}/{ns}"
            );
        }
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name LIKE 'plug%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    fn is_ident(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '_'
    }

    fn mentions(body: &str, needle: &str) -> bool {
        body.match_indices(needle).any(|(i, _)| {
            let before = body.get(..i).and_then(|s| s.chars().next_back());
            let after = body.get(i + needle.len()..).and_then(|s| s.chars().next());
            !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
        })
    }

    fn rust_sources(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut stack = vec![root.to_path_buf()];
        let mut files = Vec::new();
        while let Some(dir) = stack.pop() {
            for path in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()) {
                let skipped = path
                    .file_name()
                    .is_some_and(|n| n == "target" || n == "node_modules" || n == ".git");
                if path.is_dir() && !skipped {
                    stack.push(path);
                } else if !path.is_dir() && path.extension().is_some_and(|x| x == "rs") {
                    files.push(path);
                }
            }
        }
        files
    }

    fn non_test_body(src: &str) -> String {
        src.rfind("#[cfg(test)]\nmod tests")
            .and_then(|i| src.get(..i))
            .unwrap_or(src)
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn plugin_table_entry_points_are_bound_to_a_principal() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let allowed = [
            ("db/src/plugin_db_policy.rs", "exec_db_op"),
            ("plugin-toolkit/src/runtime.rs", "exec_db_op_pooled"),
            ("system-plugins/src/plugin_manager.rs", "apply_decl"),
        ];
        let needles = ["exec_db_op", "exec_db_op_pooled", "apply_decl"];
        let mut bad = Vec::new();
        for path in rust_sources(&root) {
            let rel = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel.contains("/tests/") || rel == "db/src/plugin_tables.rs" {
                continue;
            }
            let body = non_test_body(&std::fs::read_to_string(&path).unwrap());
            for n in needles {
                if mentions(&body, n) && !allowed.contains(&(rel.as_str(), n)) {
                    bad.push(format!("{rel}: {n}"));
                }
            }
        }
        assert!(bad.is_empty(), "unbound plugin-table entry points: {bad:?}");
    }

    #[test]
    fn injection_attempts_are_rejected() {
        let c = conn();
        let mut evil = schema_v1();
        evil.columns[0].name = "id\"); DROP TABLE plugins;--".into();
        assert!(apply(&c, "mcp", &evil).is_err());
        evil = schema_v1();
        evil.columns[0].sql_type = "TEXT); DROP TABLE plugins;--".into();
        assert!(apply(&c, "mcp", &evil).is_err());
    }
}

use plugin_abi::{DbOp, DbReply, DbRow, DbValue};

fn resolve_op_table(namespace: &str, table: &str) -> Result<String> {
    if namespace.is_empty() {
        validate_ident("table", table)?;
        Ok(table.to_owned())
    } else {
        physical_table_name(namespace, table)
    }
}

fn to_sql(v: &DbValue) -> rusqlite::types::Value {
    use rusqlite::types::Value;
    match v {
        DbValue::Null => Value::Null,
        DbValue::Int(i) => Value::Integer(*i),
        DbValue::Real(f) => Value::Real(*f),
        DbValue::Text(s) => Value::Text(s.clone()),
        DbValue::Bool(b) => Value::Integer(i64::from(*b)),
        DbValue::Blob(b) => Value::Blob(b.clone()),
    }
}

fn from_sql(v: rusqlite::types::ValueRef<'_>) -> DbValue {
    use rusqlite::types::ValueRef;
    match v {
        ValueRef::Null => DbValue::Null,
        ValueRef::Integer(i) => DbValue::Int(i),
        ValueRef::Real(f) => DbValue::Real(f),
        ValueRef::Text(t) => DbValue::Text(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => DbValue::Blob(b.to_vec()),
    }
}

fn collect_rows<P: rusqlite::Params>(
    stmt: &mut rusqlite::Statement<'_>,
    params: P,
) -> Result<Vec<DbRow>> {
    let cols: Vec<String> = stmt.column_names().map(ToOwned::to_owned).collect();
    let mut rows = stmt.query(params)?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let mut map = DbRow::new();
        for (i, name) in cols.iter().enumerate() {
            map.insert(name.clone(), from_sql(r.get_ref(i)?));
        }
        out.push(map);
    }
    Ok(out)
}

const fn sql_type_for(v: &DbValue) -> &'static str {
    match v {
        DbValue::Int(_) | DbValue::Bool(_) => "INTEGER",
        DbValue::Real(_) => "REAL",
        DbValue::Blob(_) => "BLOB",
        DbValue::Text(_) | DbValue::Null => "TEXT",
    }
}

fn ensure_table_for_row(
    conn: &Connection,
    physical: &str,
    row: &DbRow,
    allow_ddl: bool,
) -> Result<()> {
    let existing = existing_columns(conn, physical)?;
    if !allow_ddl {
        if existing.is_empty() {
            bail!("table `{physical}` does not exist");
        }
        if let Some(k) = row
            .keys()
            .find(|k| !existing.iter().any(|(n, _)| n == k.as_str()))
        {
            bail!("unknown column `{k}` on `{physical}`");
        }
        return Ok(());
    }
    if existing.is_empty() {
        let pk = if row.contains_key("name") {
            "name"
        } else {
            let Some(first) = row.keys().next() else {
                bail!("cannot create `{physical}` from an empty row");
            };
            first.as_str()
        };
        let mut defs = Vec::with_capacity(row.len());
        for (k, v) in row {
            validate_ident("column", k)?;
            let ty = sql_type_for(v);
            if k == pk {
                defs.push(format!("\"{k}\" {ty} PRIMARY KEY"));
            } else {
                defs.push(format!("\"{k}\" {ty}"));
            }
        }
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS \"{physical}\" ({});",
            defs.join(", ")
        ))?;
    } else {
        let have: std::collections::HashSet<&str> =
            existing.iter().map(|(n, _)| n.as_str()).collect();
        for (k, v) in row {
            if !have.contains(k.as_str()) {
                validate_ident("column", k)?;
                let ty = sql_type_for(v);
                conn.execute_batch(&format!(
                    "ALTER TABLE \"{physical}\" ADD COLUMN \"{k}\" {ty};"
                ))?;
            }
        }
    }
    Ok(())
}

fn write_row(
    conn: &Connection,
    namespace: &str,
    table: &str,
    row: &DbRow,
    replace: bool,
) -> Result<DbReply> {
    let physical = resolve_op_table(namespace, table)?;
    if row.is_empty() {
        bail!("write to `{table}` has no columns");
    }
    if let Some(spec) = consistent_spec(&physical) {
        let key: Vec<Cell> = spec
            .key
            .iter()
            .map(|column| row.get(*column).map_or(Cell::Null, cell_of))
            .collect();
        let cells = spec
            .columns
            .iter()
            .map(|column| {
                row.get(*column).map_or_else(
                    || unwritten(conn, spec, column, &key),
                    |value| Ok(cell_of(value)),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let op = if replace {
            RowOp::Upsert { row: cells }
        } else {
            RowOp::InsertUnique { row: cells }
        };
        return propose(conn, spec, op, &key, row);
    }
    ensure_table_for_row(conn, &physical, row, !namespace.is_empty())?;
    let mut cols = Vec::new();
    let mut placeholders = Vec::new();
    let mut vals: Vec<rusqlite::types::Value> = Vec::new();
    for (i, (k, v)) in row.iter().enumerate() {
        validate_ident("column", k)?;
        cols.push(format!("\"{k}\""));
        placeholders.push(format!("?{}", i + 1));
        vals.push(to_sql(v));
    }
    let verb = if replace {
        "INSERT OR REPLACE"
    } else {
        "INSERT"
    };
    let sql = format!(
        "{verb} INTO \"{physical}\" ({}) VALUES ({})",
        cols.join(", "),
        placeholders.join(", ")
    );
    let n = conn.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
    Ok(DbReply {
        rows: Vec::new(),
        affected: u64::try_from(n)?,
    })
}

fn update_row(
    conn: &Connection,
    namespace: &str,
    table: &str,
    key_col: &str,
    row: &DbRow,
) -> Result<DbReply> {
    let physical = resolve_op_table(namespace, table)?;
    validate_ident("column", key_col)?;
    let key_val = row
        .get(key_col)
        .ok_or_else(|| anyhow::anyhow!("update of `{table}` missing key column `{key_col}`"))?;
    if let Some(spec) = consistent_spec(&physical) {
        single_key(spec, key_col)?;
        let key = [cell_of(key_val)];
        let mut set = BTreeMap::new();
        for (column, value) in row
            .iter()
            .filter(|(column, _)| *column != key_col && !is_local(spec, column))
        {
            let cell = cell_of(value);
            if spec.mutable.contains(&column.as_str())
                || unwritten(conn, spec, column, &key)? != cell
            {
                set.insert(column.clone(), cell);
            }
        }
        let op = RowOp::Update {
            key: key.to_vec(),
            set,
        };
        return propose(conn, spec, op, &key, row);
    }
    let mut sets = Vec::new();
    let mut vals: Vec<rusqlite::types::Value> = Vec::new();
    let mut idx = 1;
    for (k, v) in row {
        if k == key_col {
            continue;
        }
        validate_ident("column", k)?;
        sets.push(format!("\"{k}\" = ?{idx}"));
        vals.push(to_sql(v));
        idx += 1;
    }
    if sets.is_empty() {
        bail!("update of `{table}` sets no columns");
    }
    vals.push(to_sql(key_val));
    let sql = format!(
        "UPDATE \"{physical}\" SET {} WHERE \"{key_col}\" = ?{idx}",
        sets.join(", ")
    );
    let n = conn.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
    Ok(DbReply {
        rows: Vec::new(),
        affected: u64::try_from(n)?,
    })
}

fn unwritten(
    conn: &Connection,
    spec: &ConsistentTable,
    column: &str,
    key: &[Cell],
) -> Result<Cell> {
    let declared: Option<Option<String>> = conn
        .query_row(
            "SELECT dflt_value FROM pragma_table_info(?1) WHERE name = ?2",
            rusqlite::params![spec.table, column],
            |found| found.get(0),
        )
        .optional()?;
    let Some(default) = declared else {
        return Ok(Cell::Null);
    };
    let matches: Vec<String> = spec
        .key
        .iter()
        .enumerate()
        .map(|(i, key_column)| format!("\"{key_column}\" = ?{}", i + 1))
        .collect();
    let stored: Option<rusqlite::types::Value> = conn
        .query_row(
            &format!(
                "SELECT \"{column}\" FROM \"{}\" WHERE {}",
                spec.table,
                matches.join(" AND ")
            ),
            rusqlite::params_from_iter(key.iter().cloned().map(rusqlite::types::Value::from)),
            |found| found.get(0),
        )
        .optional()?;
    if let Some(stored) = stored {
        return Ok(Cell::from(stored));
    }
    let Some(default) = default else {
        return Ok(Cell::Null);
    };
    let value: rusqlite::types::Value =
        conn.query_row(&format!("SELECT {default}"), [], |found| found.get(0))?;
    Ok(Cell::from(value))
}

pub(crate) fn consistent_spec(physical: &str) -> Option<&'static ConsistentTable> {
    ::inventory::iter::<ConsistentTable>().find(|spec| spec.table == physical)
}

fn cell_of(value: &DbValue) -> Cell {
    Cell::from(to_sql(value))
}

fn is_local(spec: &ConsistentTable, column: &str) -> bool {
    spec.local
        .is_some_and(|local| local.columns.contains(&column))
}

fn single_key(spec: &ConsistentTable, key_col: &str) -> Result<()> {
    if spec.key != [key_col] {
        bail!(
            "`{}` is keyed by ({}), not `{key_col}`",
            spec.table,
            spec.key.join(", ")
        );
    }
    Ok(())
}

fn propose(
    conn: &Connection,
    spec: &ConsistentTable,
    op: RowOp,
    key: &[Cell],
    row: &DbRow,
) -> Result<DbReply> {
    if let Some(column) = row
        .keys()
        .find(|column| !spec.columns.contains(&column.as_str()) && !is_local(spec, column))
    {
        bail!("`{}` has no column `{column}`", spec.table);
    }
    let outcome = crate::consistent::write_one(TableOp {
        table: spec.table.to_owned(),
        op,
    })?;
    let affected = match outcome {
        WriteOutcome::Applied => 1,
        WriteOutcome::Missing => 0,
        WriteOutcome::Conflict | WriteOutcome::Rejected => {
            bail!("write to `{}` was refused: {outcome:?}", spec.table)
        }
    };
    let local: Vec<(&String, &DbValue)> = row
        .iter()
        .filter(|(column, _)| is_local(spec, column))
        .collect();
    if affected > 0 && !local.is_empty() {
        let sets: Vec<String> = local
            .iter()
            .enumerate()
            .map(|(i, (column, _))| format!("\"{column}\" = ?{}", i + 1))
            .collect();
        let matches: Vec<String> = spec
            .key
            .iter()
            .enumerate()
            .map(|(i, column)| format!("\"{column}\" = ?{}", local.len() + i + 1))
            .collect();
        let vals = local
            .iter()
            .map(|(_, value)| to_sql(value))
            .chain(key.iter().cloned().map(rusqlite::types::Value::from));
        conn.execute(
            &format!(
                "UPDATE \"{}\" SET {} WHERE {}",
                spec.table,
                sets.join(", "),
                matches.join(" AND ")
            ),
            rusqlite::params_from_iter(vals),
        )?;
    }
    Ok(DbReply {
        rows: Vec::new(),
        affected,
    })
}

pub fn exec_db_op(conn: &Connection, op: &DbOp) -> Result<DbReply> {
    match op {
        DbOp::List { namespace, table } => list_rows(conn, namespace, table),
        DbOp::Get {
            namespace,
            table,
            key_col,
            key,
        } => get_rows(conn, &resolve_op_table(namespace, table)?, key_col, key),
        DbOp::Insert {
            namespace,
            table,
            row,
        } => write_row(conn, namespace, table, row, false),
        DbOp::Upsert {
            namespace,
            table,
            row,
        } => write_row(conn, namespace, table, row, true),
        DbOp::Update {
            namespace,
            table,
            key_col,
            row,
        } => update_row(conn, namespace, table, key_col, row),
        DbOp::Delete {
            namespace,
            table,
            key_col,
            key,
        } => delete_row(conn, &resolve_op_table(namespace, table)?, key_col, key),
    }
}

fn list_rows(conn: &Connection, namespace: &str, table: &str) -> Result<DbReply> {
    let physical = resolve_op_table(namespace, table)?;
    if existing_columns(conn, &physical)?.is_empty() {
        return Ok(DbReply::default());
    }
    let mut stmt = conn.prepare(&format!("SELECT * FROM \"{physical}\""))?;
    let rows = collect_rows(&mut stmt, [])?;
    Ok(DbReply { rows, affected: 0 })
}

fn get_rows(conn: &Connection, physical: &str, key_col: &str, key: &str) -> Result<DbReply> {
    validate_ident("column", key_col)?;
    if existing_columns(conn, physical)?.is_empty() {
        return Ok(DbReply::default());
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT * FROM \"{physical}\" WHERE \"{key_col}\" = ?1"
    ))?;
    let rows = collect_rows(&mut stmt, rusqlite::params![key])?;
    Ok(DbReply { rows, affected: 0 })
}

fn delete_row(conn: &Connection, physical: &str, key_col: &str, key: &str) -> Result<DbReply> {
    validate_ident("column", key_col)?;
    if let Some(spec) = consistent_spec(physical) {
        single_key(spec, key_col)?;
        let key = vec![Cell::Text(key.to_owned())];
        let op = RowOp::Delete { key: key.clone() };
        return propose(conn, spec, op, &key, &DbRow::new());
    }
    let n = conn.execute(
        &format!("DELETE FROM \"{physical}\" WHERE \"{key_col}\" = ?1"),
        rusqlite::params![key],
    )?;
    Ok(DbReply {
        rows: Vec::new(),
        affected: u64::try_from(n)?,
    })
}

pub fn exec_db_op_pooled(op: &DbOp) -> Result<DbReply> {
    crate::pool::with_pooled_or_open(|conn| exec_db_op(conn, op))
}

#[cfg(test)]
mod exec_db_op_tests {
    use super::*;
    use plugin_abi::{DbOp, DbValue};

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE proxmox_endpoints (
                name TEXT PRIMARY KEY,
                base_url TEXT,
                insecure INTEGER NOT NULL DEFAULT 0,
                routes TEXT NOT NULL DEFAULT '[]',
                enabled INTEGER NOT NULL DEFAULT 1
            )",
        )
        .unwrap();
        conn
    }

    fn row(name: &str, url: &str, insecure: bool) -> DbRow {
        let mut m = DbRow::new();
        m.insert("name".into(), DbValue::Text(name.into()));
        m.insert("base_url".into(), DbValue::Text(url.into()));
        m.insert("insecure".into(), DbValue::Bool(insecure));
        m.insert("routes".into(), DbValue::Text("[]".into()));
        m.insert("enabled".into(), DbValue::Bool(true));
        m
    }

    fn setup_endpoints() -> Connection {
        crate::testing::test_conn().unwrap()
    }

    fn endpoints_row(id: &str, provider: &str, name: &str) -> DbRow {
        let mut m = DbRow::new();
        m.insert("id".into(), DbValue::Text(id.into()));
        m.insert("provider".into(), DbValue::Text(provider.into()));
        m.insert("name".into(), DbValue::Text(name.into()));
        m.insert("routes".into(), DbValue::Text("[]".into()));
        m.insert("enabled".into(), DbValue::Bool(true));
        m.insert("updated_at".into(), DbValue::Int(1));
        m
    }

    #[test]
    fn shared_endpoints_insert_lands_provider_tagged_row() {
        let conn = setup_endpoints();
        exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: String::new(),
                table: "endpoints".into(),
                row: endpoints_row("id-prox-1", "proxmox", "node-13"),
            },
        )
        .unwrap();
        let l = exec_db_op(
            &conn,
            &DbOp::List {
                namespace: String::new(),
                table: "endpoints".into(),
            },
        )
        .unwrap();
        assert_eq!(l.rows.len(), 1);
        assert_eq!(
            l.rows[0].get("provider"),
            Some(&DbValue::Text("proxmox".into()))
        );
        assert_eq!(
            l.rows[0].get("id"),
            Some(&DbValue::Text("id-prox-1".into()))
        );
    }

    #[test]
    fn shared_endpoints_two_providers_same_name_coexist() {
        let conn = setup_endpoints();
        exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: String::new(),
                table: "endpoints".into(),
                row: endpoints_row("id-a", "proxmox", "node-13"),
            },
        )
        .unwrap();
        exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: String::new(),
                table: "endpoints".into(),
                row: endpoints_row("id-b", "docker", "node-13"),
            },
        )
        .unwrap();
        let l = exec_db_op(
            &conn,
            &DbOp::List {
                namespace: String::new(),
                table: "endpoints".into(),
            },
        )
        .unwrap();
        assert_eq!(l.rows.len(), 2, "same name under two providers = two rows");
    }

    #[test]
    fn shared_endpoints_update_and_delete_by_id() {
        let conn = setup_endpoints();
        exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: String::new(),
                table: "endpoints".into(),
                row: endpoints_row("id-x", "proxmox", "node-14"),
            },
        )
        .unwrap();

        let mut upd = endpoints_row("id-x", "proxmox", "node-14");
        upd.insert("enabled".into(), DbValue::Bool(false));
        let u = exec_db_op(
            &conn,
            &DbOp::Update {
                namespace: String::new(),
                table: "endpoints".into(),
                key_col: "id".into(),
                row: upd,
            },
        )
        .unwrap();
        assert_eq!(u.affected, 1);
        let g = exec_db_op(
            &conn,
            &DbOp::Get {
                namespace: String::new(),
                table: "endpoints".into(),
                key_col: "id".into(),
                key: "id-x".into(),
            },
        )
        .unwrap();
        assert_eq!(g.rows[0].get("enabled"), Some(&DbValue::Int(0)));

        let d = exec_db_op(
            &conn,
            &DbOp::Delete {
                namespace: String::new(),
                table: "endpoints".into(),
                key_col: "id".into(),
                key: "id-x".into(),
            },
        )
        .unwrap();
        assert_eq!(d.affected, 1);
    }

    #[test]
    fn insert_auto_materializes_table_and_upsert_converges_on_name_pk() {
        let conn = Connection::open_in_memory().unwrap();
        let table = "endpoints".to_owned();

        let r = exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: "proxmox".into(),
                table: table.clone(),
                row: row("node-13", "https://10.0.0.7:8006", true),
            },
        )
        .unwrap();
        assert_eq!(r.affected, 1);

        exec_db_op(
            &conn,
            &DbOp::Upsert {
                namespace: "proxmox".into(),
                table: table.clone(),
                row: row("node-13", "https://10.0.0.7:8006", false),
            },
        )
        .unwrap();
        let l = exec_db_op(
            &conn,
            &DbOp::List {
                namespace: "proxmox".into(),
                table: table.clone(),
            },
        )
        .unwrap();
        assert_eq!(l.rows.len(), 1, "upsert must converge on the name PK");
        assert_eq!(l.rows[0].get("insecure"), Some(&DbValue::Int(0)));

        let mut evolved = row("node-14", "https://10.0.0.8:8006", true);
        evolved.insert("token_id".into(), DbValue::Text("root@pam!orca".into()));
        exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: "proxmox".into(),
                table: table.clone(),
                row: evolved,
            },
        )
        .unwrap();
        let got = exec_db_op(
            &conn,
            &DbOp::Get {
                namespace: "proxmox".into(),
                table,
                key_col: "name".into(),
                key: "node-14".into(),
            },
        )
        .unwrap();
        assert_eq!(
            got.rows[0].get("token_id"),
            Some(&DbValue::Text("root@pam!orca".into()))
        );
    }

    #[test]
    fn core_table_write_runs_no_ddl() {
        let conn = setup();
        let missing = exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: String::new(),
                table: "not_migrated".into(),
                row: row("node-13", "https://x", true),
            },
        );
        assert!(missing.is_err());
        let mut extra = row("node-13", "https://x", true);
        extra.insert("token_id".into(), DbValue::Text("t".into()));
        let err = exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: String::new(),
                table: "proxmox_endpoints".into(),
                row: extra,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unknown column"), "got: {err}");
        assert!(
            !existing_columns(&conn, "proxmox_endpoints")
                .unwrap()
                .iter()
                .any(|(n, _)| n == "token_id")
        );
    }

    #[test]
    fn list_and_get_on_missing_table_return_empty() {
        let conn = Connection::open_in_memory().unwrap();
        let table = "proxmox_endpoints".to_owned();

        let l = exec_db_op(
            &conn,
            &DbOp::List {
                namespace: String::new(),
                table: table.clone(),
            },
        )
        .expect("List on a missing table must not error");
        assert!(l.rows.is_empty());
        assert_eq!(l.affected, 0);

        let g = exec_db_op(
            &conn,
            &DbOp::Get {
                namespace: String::new(),
                table,
                key_col: "name".into(),
                key: "node-13".into(),
            },
        )
        .expect("Get on a missing table must not error");
        assert!(g.rows.is_empty());
        assert_eq!(g.affected, 0);
    }

    const ROUNDTRIP_TABLE: &str = "proxmox_endpoints";

    fn insert_endpoint(conn: &Connection, name: &str, url: &str, insecure: bool) -> DbReply {
        exec_db_op(
            conn,
            &DbOp::Insert {
                namespace: String::new(),
                table: ROUNDTRIP_TABLE.into(),
                row: row(name, url, insecure),
            },
        )
        .unwrap()
    }

    fn get_endpoint(conn: &Connection, name: &str) -> DbReply {
        exec_db_op(
            conn,
            &DbOp::Get {
                namespace: String::new(),
                table: ROUNDTRIP_TABLE.into(),
                key_col: "name".into(),
                key: name.into(),
            },
        )
        .unwrap()
    }

    fn list_endpoints(conn: &Connection) -> DbReply {
        exec_db_op(
            conn,
            &DbOp::List {
                namespace: String::new(),
                table: ROUNDTRIP_TABLE.into(),
            },
        )
        .unwrap()
    }

    #[test]
    fn insert_get_list_update_delete_roundtrip() {
        let conn = setup();

        let inserted = insert_endpoint(&conn, "host-c", "https://10.0.0.7:8006", true);
        assert_eq!(inserted.affected, 1);

        let fetched = get_endpoint(&conn, "host-c");
        assert_eq!(fetched.rows.len(), 1);
        assert_eq!(
            fetched.rows[0].get("base_url"),
            Some(&DbValue::Text("https://10.0.0.7:8006".into()))
        );
        assert_eq!(fetched.rows[0].get("insecure"), Some(&DbValue::Int(1)));

        insert_endpoint(&conn, "host-b", "https://10.0.0.9:8006", false);
        assert_eq!(list_endpoints(&conn).rows.len(), 2);

        let updated = exec_db_op(
            &conn,
            &DbOp::Update {
                namespace: String::new(),
                table: ROUNDTRIP_TABLE.into(),
                key_col: "name".into(),
                row: row("host-c", "https://new:8006", true),
            },
        )
        .unwrap();
        assert_eq!(updated.affected, 1);
        assert_eq!(
            get_endpoint(&conn, "host-c").rows[0].get("base_url"),
            Some(&DbValue::Text("https://new:8006".into()))
        );

        let deleted = exec_db_op(
            &conn,
            &DbOp::Delete {
                namespace: String::new(),
                table: ROUNDTRIP_TABLE.into(),
                key_col: "name".into(),
                key: "host-b".into(),
            },
        )
        .unwrap();
        assert_eq!(deleted.affected, 1);
        assert_eq!(list_endpoints(&conn).rows.len(), 1);
    }

    const RAFT_NOTES: &str = "plug__raftnotes__notes";

    ::inventory::submit! {
        ConsistentTable {
            table: RAFT_NOTES,
            key: &["name"],
            columns: &["name", "body"],
            mutable: &["body"],
            unique: &[],
            local: Some(crate::consistent::LocalColumns {
                table: RAFT_NOTES,
                columns: &["seen"],
            }),
            on_apply: None,
            verify: None,
            admit: None,
            delete: crate::consistent::DeletePolicy::Verified,
            expires: None,
            node_only_read: false,
        }
    }

    fn note(name: &str, body: &str) -> DbRow {
        let mut r = DbRow::new();
        r.insert("name".into(), DbValue::Text(name.into()));
        r.insert("body".into(), DbValue::Text(body.into()));
        r
    }

    fn notes_op(op: &DbOp) -> Result<DbReply> {
        crate::pool::with_pooled_or_open(|conn| exec_db_op(conn, op))
    }

    #[test]
    fn writes_to_a_consistent_plugin_table_go_through_raft() {
        crate::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        let setup = crate::open_unencrypted(&path).unwrap();
        setup
            .execute_batch(&format!(
                "CREATE TABLE {RAFT_NOTES} (name TEXT PRIMARY KEY, body TEXT, seen INTEGER)"
            ))
            .unwrap();
        drop(setup);
        crate::with_thread_db_path(&path, || {
            let insert = |row| DbOp::Insert {
                namespace: "raftnotes".into(),
                table: "notes".into(),
                row,
            };
            assert_eq!(notes_op(&insert(note("a", "one"))).unwrap().affected, 1);
            assert!(notes_op(&insert(note("a", "dup"))).is_err());
            let mut update = note("a", "two");
            update.insert("seen".into(), DbValue::Int(1));
            let updated = notes_op(&DbOp::Update {
                namespace: "raftnotes".into(),
                table: "notes".into(),
                key_col: "name".into(),
                row: update,
            })
            .unwrap();
            assert_eq!(updated.affected, 1);
            let got = notes_op(&DbOp::Get {
                namespace: "raftnotes".into(),
                table: "notes".into(),
                key_col: "name".into(),
                key: "a".into(),
            })
            .unwrap();
            assert_eq!(got.rows[0].get("body"), Some(&DbValue::Text("two".into())));
            assert_eq!(got.rows[0].get("seen"), Some(&DbValue::Int(1)));
            let mut stray = note("b", "x");
            stray.insert("nope".into(), DbValue::Int(1));
            assert!(notes_op(&insert(stray)).is_err());
            let delete = || DbOp::Delete {
                namespace: "raftnotes".into(),
                table: "notes".into(),
                key_col: "name".into(),
                key: "a".into(),
            };
            assert_eq!(notes_op(&delete()).unwrap().affected, 1);
            assert_eq!(notes_op(&delete()).unwrap().affected, 0);
        });
    }

    #[test]
    fn rejects_injection_and_bad_identifiers() {
        let conn = setup();
        let bad = exec_db_op(
            &conn,
            &DbOp::List {
                namespace: String::new(),
                table: "proxmox_endpoints; DROP TABLE proxmox_endpoints".into(),
            },
        );
        assert!(bad.is_err());
    }

    #[test]
    fn namespaced_table_resolves_to_plug_prefix() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE plug__myplugin__data (name TEXT PRIMARY KEY, v TEXT)")
            .unwrap();
        let mut r = DbRow::new();
        r.insert("name".into(), DbValue::Text("k".into()));
        r.insert("v".into(), DbValue::Text("hello".into()));
        exec_db_op(
            &conn,
            &DbOp::Insert {
                namespace: "myplugin".into(),
                table: "data".into(),
                row: r,
            },
        )
        .unwrap();
        let g = exec_db_op(
            &conn,
            &DbOp::Get {
                namespace: "myplugin".into(),
                table: "data".into(),
                key_col: "name".into(),
                key: "k".into(),
            },
        )
        .unwrap();
        assert_eq!(g.rows[0].get("v"), Some(&DbValue::Text("hello".into())));
    }
}

#[cfg(test)]
mod segment_tests {
    use super::*;

    #[test]
    fn double_underscore_segments_rejected() {
        assert!(physical_table_name("a", "b").is_ok());
        assert!(physical_table_name("a__b", "c").is_err());
        assert!(physical_table_name("a", "b__c").is_err());
        assert!(physical_table_name("a_b", "c_d").is_err());
        assert!(physical_table_name("a", "c_d").is_ok());
    }

    #[test]
    fn hyphenated_namespace_maps_to_underscore() {
        assert_eq!(
            physical_table_name("calibre-web", "books").unwrap(),
            "plug__calibre_web__books"
        );
        assert_eq!(
            physical_table_name("zwave-js-ui", "nodes").unwrap(),
            "plug__zwave_js_ui__nodes"
        );
    }

    #[test]
    fn principal_rules() {
        for ok in ["calibre-web", "uptime-kuma", "zwave-js-ui", "mcp", "a1"] {
            assert!(validate_principal(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "a--b",
            "calibre_web",
            "1a",
            "A",
            "a.b",
            "a b",
            "a\"",
            &"a".repeat(65),
        ] {
            assert!(validate_principal(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mapping_is_injective() {
        assert!(physical_table_name("calibre_web", "t").is_err());
        assert!(physical_table_name("a--b", "t").is_err());
        assert_ne!(
            physical_table_name("a-b", "c").unwrap(),
            physical_table_name("a", "b_c").unwrap()
        );
    }
}

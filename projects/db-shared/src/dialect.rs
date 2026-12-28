use crate::StoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    Postgres,
    Mysql,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedMigration {
    pub version: i64,
    pub slug: &'static str,
    pub sql: String,
}

struct MigrationSource {
    version: i64,
    slug: &'static str,
    sql: &'static str,
}

const SOURCES: &[MigrationSource] = &[MigrationSource {
    version: 1,
    slug: "member_roles",
    sql: include_str!("../migrations/0001__member_roles.sql"),
}];

impl Dialect {
    #[must_use]
    pub fn migrations(self) -> Vec<RenderedMigration> {
        SOURCES
            .iter()
            .map(|source| RenderedMigration {
                version: source.version,
                slug: source.slug,
                sql: self
                    .column_types()
                    .iter()
                    .fold(source.sql.to_owned(), |sql, (token, ty)| {
                        sql.replace(token, ty)
                    }),
            })
            .collect()
    }

    const fn column_types(self) -> [(&'static str, &'static str); 4] {
        match self {
            Self::Sqlite => [
                ("{key}", "TEXT"),
                ("{text}", "TEXT"),
                ("{ts}", "INTEGER"),
                ("{int}", "INTEGER"),
            ],
            Self::Postgres => [
                ("{key}", "TEXT"),
                ("{text}", "TEXT"),
                ("{ts}", "BIGINT"),
                ("{int}", "BIGINT"),
            ],
            Self::Mysql => [
                ("{key}", "VARCHAR(191)"),
                ("{text}", "TEXT"),
                ("{ts}", "BIGINT"),
                ("{int}", "BIGINT"),
            ],
        }
    }

    pub fn render(self, sql: &str) -> Result<String, StoreError> {
        let mut out = String::with_capacity(sql.len());
        let mut chars = sql.chars().peekable();
        let mut next_expected = 1_usize;
        while let Some(c) = chars.next() {
            if c != '$' {
                out.push(c);
                continue;
            }
            let mut digits = String::new();
            while let Some(d) = chars.next_if(char::is_ascii_digit) {
                digits.push(d);
            }
            let Ok(index) = digits.parse::<usize>() else {
                out.push(c);
                out.push_str(&digits);
                continue;
            };
            match self {
                Self::Postgres => {
                    out.push('$');
                    out.push_str(&digits);
                }
                Self::Sqlite => {
                    out.push('?');
                    out.push_str(&digits);
                }
                Self::Mysql => {
                    if index != next_expected {
                        return Err(StoreError::PlaceholderOrder(index));
                    }
                    next_expected = next_expected.saturating_add(1);
                    out.push('?');
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQL: &str = "SELECT a FROM t WHERE a = $1 AND b = $2";

    #[test]
    fn renders_placeholders_per_dialect() {
        assert_eq!(Dialect::Postgres.render(SQL).ok().as_deref(), Some(SQL));
        assert_eq!(
            Dialect::Sqlite.render(SQL).ok().as_deref(),
            Some("SELECT a FROM t WHERE a = ?1 AND b = ?2")
        );
        assert_eq!(
            Dialect::Mysql.render(SQL).ok().as_deref(),
            Some("SELECT a FROM t WHERE a = ? AND b = ?")
        );
    }

    #[test]
    fn mysql_refuses_reordered_placeholders() {
        assert!(matches!(
            Dialect::Mysql.render("SELECT $2, $1"),
            Err(StoreError::PlaceholderOrder(2))
        ));
    }

    const ALL: [Dialect; 3] = [Dialect::Sqlite, Dialect::Postgres, Dialect::Mysql];
    const DIALECT_SPECIFIC: [&str; 7] = [
        "INSERT OR",
        "strftime",
        "rowid",
        "AUTOINCREMENT",
        "datetime(",
        "ON CONFLICT",
        "?",
    ];

    #[test]
    fn sources_are_portable() {
        for source in SOURCES {
            for pattern in DIALECT_SPECIFIC {
                assert!(
                    !source.sql.contains(pattern),
                    "{}: `{pattern}`",
                    source.slug
                );
            }
        }
    }

    #[test]
    fn every_type_token_is_rendered() {
        for dialect in ALL {
            for migration in dialect.migrations() {
                assert!(
                    !migration.sql.contains('{'),
                    "{dialect:?} {}",
                    migration.slug
                );
            }
        }
    }

    #[test]
    fn versions_ascend() {
        let versions: Vec<i64> = SOURCES.iter().map(|s| s.version).collect();
        assert!(versions.windows(2).all(|w| w.first() < w.get(1)));
    }
}

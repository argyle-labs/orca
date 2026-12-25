use std::collections::BTreeMap;
use std::path::{Component, Path};

use contract::config_format::{
    ConfigFileFormat, DeclaredObject, FormatProblem, FormatRead, ObjectKey,
};

pub const NAME: &str = "orca-toml";

#[derive(Debug, Clone, Copy, Default)]
pub struct NativeToml;

#[must_use]
pub fn host_of(path: &Path) -> Option<String> {
    let parts = path
        .components()
        .map(|c| match c {
            Component::Normal(s) => s.to_str(),
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let ["config", host, file] = parts.as_slice() else {
        return None;
    };
    let toml = Path::new(file)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
    (!host.starts_with('_') && toml).then(|| (*host).to_owned())
}

fn toml_error_at(source: &str, e: &toml::de::Error) -> String {
    e.span().map_or_else(
        || "not valid TOML".to_owned(),
        |span| {
            let before = source.get(..span.start).unwrap_or(source);
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
            format!("not valid TOML at line {line}, column {column}")
        },
    )
}

#[must_use]
pub fn read_rows(host: &str, path: &str, source: &str) -> FormatRead {
    let mut read = FormatRead::default();
    let table: toml::Table = match toml::from_str(source) {
        Ok(t) => t,
        Err(e) => {
            read.problems
                .push(FormatProblem::file(path, toml_error_at(source, &e)));
            return read;
        }
    };
    for (noun, value) in table {
        let toml::Value::Array(items) = value else {
            read.problems.push(FormatProblem::file(
                path,
                format!("`{noun}` must be an array-of-tables ([[{noun}]])"),
            ));
            continue;
        };
        for (idx, item) in items.into_iter().enumerate() {
            match row(host, &noun, idx, item) {
                Ok((key, body)) => read.objects.push(DeclaredObject {
                    key,
                    body,
                    path: path.to_owned(),
                }),
                Err(message) => read.problems.push(FormatProblem::file(path, message)),
            }
        }
    }
    read.objects.sort_by(|a, b| a.key.cmp(&b.key));
    read
}

fn row(
    host: &str,
    noun: &str,
    idx: usize,
    item: toml::Value,
) -> Result<(ObjectKey, utils::json::ConfigJson), String> {
    let toml::Value::Table(table) = item else {
        return Err(format!("`{noun}[{idx}]` must be a table"));
    };
    let name = table
        .get("name")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| format!("`{noun}[{idx}]` is missing a string `name`"))?
        .to_owned();
    let body = serde_json::to_value(table).map_err(|e| format!("`{noun}[{idx}]`: {e}"))?;
    Ok((
        ObjectKey {
            host_owner: host.to_owned(),
            noun: noun.to_owned(),
            name,
        },
        body,
    ))
}

impl ConfigFileFormat for NativeToml {
    fn name(&self) -> &str {
        NAME
    }

    fn claims(&self, path: &Path) -> bool {
        host_of(path).is_some()
    }

    fn read(&self, path: &Path, source: &str) -> FormatRead {
        let shown = path.display().to_string();
        match host_of(path) {
            Some(host) => read_rows(&host, &shown, source),
            None => FormatRead {
                objects: Vec::new(),
                problems: vec![FormatProblem::file(
                    shown,
                    "not a config/<system-id>/*.toml file",
                )],
            },
        }
    }

    fn write(&self, _path: &Path, objects: &[DeclaredObject]) -> Option<String> {
        let mut by_noun: BTreeMap<&str, Vec<toml::Value>> = BTreeMap::new();
        for object in objects {
            let value = toml::Value::try_from(&object.body).ok()?;
            by_noun.entry(&object.key.noun).or_default().push(value);
        }
        let table: toml::Table = by_noun
            .into_iter()
            .map(|(noun, rows)| (noun.to_owned(), toml::Value::Array(rows)))
            .collect();
        toml::to_string(&table).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_toml_error_names_the_place_never_the_text() {
        let read = read_rows(
            "h",
            "config/h/x.toml",
            "[[service]]\nname = \"a\"\ntoken = doc-secret-1\n",
        );
        assert_eq!(read.problems.len(), 1);
        let message = &read.problems[0].message;
        assert!(message.starts_with("not valid TOML at line 3"), "{message}");
        assert!(!message.contains("doc-secret-1"), "{message}");
    }
}

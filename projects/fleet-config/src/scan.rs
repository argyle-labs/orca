use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::common::SecretPath;
use crate::problem::{LintProblem, ProblemKind};

const SECRET_REF_SOURCE: &str = "source";
const SECRET_REF_PATH: &str = "path";

fn is_secret_ref(table: &DeTable<'_>) -> bool {
    let is_path = |value: &Spanned<DeValue<'_>>| {
        value
            .get_ref()
            .as_str()
            .is_some_and(|path| SecretPath::try_from(path.to_owned()).is_ok())
    };
    table.get(SECRET_REF_PATH).is_some_and(is_path)
        && table
            .keys()
            .all(|key| matches!(key.get_ref().as_ref(), SECRET_REF_SOURCE | SECRET_REF_PATH))
}

pub(crate) struct SecretSourceUse {
    pub name: String,
    pub offset: usize,
}

pub(crate) fn plaintext_secrets(file: &str, source: &str, table: &DeTable<'_>) -> Vec<LintProblem> {
    let mut found = Vec::new();
    walk(table, &mut |visit| {
        if let ScanVisit::Text { key, text, offset } = visit
            && scrub::is_secret(key, text)
        {
            found.push(LintProblem::at(
                file,
                source,
                offset,
                ProblemKind::PlaintextSecret,
                format!("`{key}` holds a plain string that looks like a secret; use a secret ref"),
            ));
        }
    });
    found
}

pub(crate) fn secret_sources(table: &DeTable<'_>) -> Vec<SecretSourceUse> {
    let mut found = Vec::new();
    walk(table, &mut |visit| {
        if let ScanVisit::SecretRef(secret_ref) = visit
            && let Some(name) = secret_ref.get(SECRET_REF_SOURCE)
            && let Some(text) = name.get_ref().as_str()
        {
            found.push(SecretSourceUse {
                name: text.to_owned(),
                offset: name.span().start,
            });
        }
    });
    found
}

enum ScanVisit<'v, 'de> {
    Text {
        key: &'v str,
        text: &'v str,
        offset: usize,
    },
    SecretRef(&'v DeTable<'de>),
}

fn walk<'de>(table: &DeTable<'de>, visit: &mut impl FnMut(ScanVisit<'_, 'de>)) {
    for (key, value) in table {
        walk_value(key.get_ref(), value, visit);
    }
}

fn walk_value<'de>(
    key: &str,
    value: &Spanned<DeValue<'de>>,
    visit: &mut impl FnMut(ScanVisit<'_, 'de>),
) {
    match value.get_ref() {
        DeValue::String(text) => visit(ScanVisit::Text {
            key,
            text,
            offset: value.span().start,
        }),
        DeValue::Array(items) => {
            for item in &**items {
                walk_value(key, item, visit);
            }
        }
        DeValue::Table(table) if is_secret_ref(table) => visit(ScanVisit::SecretRef(table)),
        DeValue::Table(table) => walk(table, visit),
        DeValue::Integer(_) | DeValue::Float(_) | DeValue::Boolean(_) | DeValue::Datetime(_) => {}
    }
}

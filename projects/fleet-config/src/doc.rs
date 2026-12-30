use std::fmt;

use utils::serde::de::DeserializeOwned;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocName(pub &'static str);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line: usize,
    pub column: usize,
}

impl Position {
    pub const START: Self = Self { line: 1, column: 1 };

    #[must_use]
    pub fn of_toml(source: &str, error: &toml::de::Error) -> Self {
        error
            .span()
            .map_or(Self::START, |span| Self::of(source, span.start))
    }

    #[must_use]
    pub fn of(source: &str, offset: usize) -> Self {
        let before = source.get(..offset).unwrap_or(source);
        Self {
            line: before.matches('\n').count() + 1,
            column: before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocDiagnostic {
    pub doc: DocName,
    pub at: Option<Position>,
    pub message: String,
}

impl DocDiagnostic {
    #[must_use]
    pub fn new(doc: DocName, message: impl Into<String>) -> Self {
        Self {
            doc,
            at: None,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn from_toml(doc: DocName, source: &str, error: &toml::de::Error) -> Self {
        Self {
            doc,
            at: Some(Position::of_toml(source, error)),
            message: error.message().to_owned(),
        }
    }
}

impl fmt::Display for DocDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.at {
            Some(Position { line, column }) => {
                write!(f, "{}:{line}:{column}: {}", self.doc.0, self.message)
            }
            None => write!(f, "{}: {}", self.doc.0, self.message),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocDiagnostics(pub Vec<DocDiagnostic>);

impl DocDiagnostics {
    #[must_use]
    pub fn into_messages(self) -> Vec<String> {
        self.0.iter().map(ToString::to_string).collect()
    }
}

impl fmt::Display for DocDiagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, d) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{d}")?;
        }
        Ok(())
    }
}

impl std::error::Error for DocDiagnostics {}

pub fn parse_doc<T: DeserializeOwned>(doc: DocName, source: &str) -> Result<T, DocDiagnostics> {
    toml::from_str(source)
        .map_err(|e| DocDiagnostics(vec![DocDiagnostic::from_toml(doc, source, &e)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: DocName = DocName("sample.toml");

    #[test]
    fn parse_doc_reads_a_valid_document() {
        let table: toml::Table = parse_doc(DOC, "a = 1\n").unwrap();
        assert_eq!(table["a"].as_integer(), Some(1));
    }

    #[test]
    fn parse_doc_locates_a_syntax_error() {
        let err = parse_doc::<toml::Table>(DOC, "a = 1\nb = \n").unwrap_err();
        assert_eq!(err.0.len(), 1);
        assert_eq!(err.0[0].doc, DOC);
        assert_eq!(err.0[0].at.map(|at| at.line), Some(2));
        assert!(err.to_string().starts_with("sample.toml:2:"), "{err}");
    }
}

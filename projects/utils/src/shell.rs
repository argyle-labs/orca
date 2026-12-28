#[must_use]
pub fn quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', r"'\''"))
}

#[must_use]
pub fn quote_double(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitError {
    UnterminatedQuote,
    TrailingEscape,
}

impl std::fmt::Display for SplitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnterminatedQuote => "unterminated quote",
            Self::TrailingEscape => "trailing backslash",
        })
    }
}

impl std::error::Error for SplitError {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Bare,
    Single,
    Double,
}

pub fn split(line: &str) -> Result<Vec<String>, SplitError> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut mode = Mode::Bare;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (mode, c) {
            (Mode::Bare, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            (Mode::Bare, '\'') => {
                mode = Mode::Single;
                in_word = true;
            }
            (Mode::Bare, '"') => {
                mode = Mode::Double;
                in_word = true;
            }
            (Mode::Bare, '\\') => {
                word.push(chars.next().ok_or(SplitError::TrailingEscape)?);
                in_word = true;
            }
            (Mode::Single, '\'') | (Mode::Double, '"') => mode = Mode::Bare,
            (Mode::Double, '\\') => {
                let next = chars.next().ok_or(SplitError::TrailingEscape)?;
                if !matches!(next, '"' | '\\' | '$' | '`') {
                    word.push('\\');
                }
                word.push(next);
            }
            (Mode::Bare | Mode::Single | Mode::Double, c) => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if mode != Mode::Bare {
        return Err(SplitError::UnterminatedQuote);
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quoted_argument_stays_one_word() {
        assert_eq!(quote("plain"), "'plain'");
        assert_eq!(quote("a b; rm -rf /"), "'a b; rm -rf /'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote(""), "''");
    }

    #[test]
    fn quote_double_escapes_quotes_backslashes_and_controls() {
        assert_eq!(quote_double(r#"a "b" \c"#), r#""a \"b\" \\c""#);
        assert_eq!(quote_double("x\ny\tz"), r#""x\ny\tz""#);
    }

    #[test]
    fn split_honours_posix_quoting() {
        assert_eq!(
            split(r#"run 'a b' "c \"d\"" e\ f ''"#).unwrap(),
            ["run", "a b", "c \"d\"", "e f", ""]
        );
        assert_eq!(split("  ").unwrap(), Vec::<String>::new());
        assert_eq!(split(r#""a\nb""#).unwrap(), [r"a\nb"]);
    }

    #[test]
    fn split_round_trips_quote() {
        for arg in ["it's", "a b", "", "$HOME"] {
            assert_eq!(split(&quote(arg)).unwrap(), [arg]);
        }
    }

    #[test]
    fn split_rejects_unbalanced_input() {
        assert_eq!(split("'open"), Err(SplitError::UnterminatedQuote));
        assert_eq!(split("x\\"), Err(SplitError::TrailingEscape));
    }
}

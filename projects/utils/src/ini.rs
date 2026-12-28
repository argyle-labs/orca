use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub entries: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Spaced,
    Quoted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InvalidEntry {
    Section(String),
    Key(String),
    Value(String),
}

impl std::fmt::Display for InvalidEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Section(s) => write!(f, "invalid ini section name {s:?}"),
            Self::Key(k) => write!(f, "invalid ini key {k:?}"),
            Self::Value(k) => write!(f, "value for ini key {k:?} would break the line"),
        }
    }
}

impl std::error::Error for InvalidEntry {}

fn breaks_line(s: &str) -> bool {
    s.chars().any(char::is_control)
}

fn check_entries(
    section: &str,
    settings: &[(&str, &str)],
    style: Style,
) -> Result<(), InvalidEntry> {
    if breaks_line(section) || section.contains([']', '[']) {
        return Err(InvalidEntry::Section(section.to_owned()));
    }
    for (key, value) in settings {
        let key_ok = !key.trim().is_empty()
            && key.trim() == *key
            && !breaks_line(key)
            && !key.contains(['=', '[', ';', '#']);
        if !key_ok {
            return Err(InvalidEntry::Key((*key).to_owned()));
        }
        let quoted_breaks = style == Style::Quoted && value.contains('"');
        if breaks_line(value) || quoted_breaks {
            return Err(InvalidEntry::Value((*key).to_owned()));
        }
    }
    Ok(())
}

impl Style {
    fn line(self, key: &str, value: &str) -> String {
        match self {
            Self::Spaced => format!("{key} = {value}"),
            Self::Quoted => format!("{key}=\"{value}\""),
        }
    }
}

fn section_name(line: &str) -> Option<&str> {
    line.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .map(|s| s.trim().trim_matches('"'))
}

fn key_value(line: &str) -> Option<(&str, &str)> {
    if line.starts_with(';') || line.starts_with('#') {
        return None;
    }
    line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
}

fn unquote(value: &str) -> &str {
    ['"', '`', '\'']
        .iter()
        .find_map(|q| value.strip_prefix(*q).and_then(|s| s.strip_suffix(*q)))
        .unwrap_or(value)
}

#[must_use]
pub fn parse(text: &str) -> Vec<Section> {
    let mut out = vec![Section::default()];
    for line in text.lines().map(str::trim) {
        if let Some(name) = section_name(line) {
            out.push(Section {
                name: name.to_owned(),
                entries: BTreeMap::new(),
            });
        } else if let Some((k, v)) = key_value(line)
            && let Some(section) = out.last_mut()
        {
            section.entries.insert(k.to_owned(), unquote(v).to_owned());
        }
    }
    out
}

#[must_use]
pub fn get(text: &str, section: &str, key: &str) -> Option<String> {
    let mut current = "";
    for line in text.lines().map(str::trim) {
        if let Some(name) = section_name(line) {
            current = name;
        } else if current.eq_ignore_ascii_case(section)
            && let Some((k, v)) = key_value(line)
            && k.eq_ignore_ascii_case(key)
        {
            return Some(unquote(v).to_owned());
        }
    }
    None
}

pub fn set_keys(
    text: &str,
    section: &str,
    settings: &[(&str, &str)],
    style: Style,
) -> Result<String, InvalidEntry> {
    check_entries(section, settings, style)?;
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut done = vec![false; settings.len()];
    let mut current = String::new();
    let mut header: Option<usize> = None;
    let mut section_end: Option<usize> = None;
    for (i, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if let Some(name) = section_name(trimmed) {
            name.clone_into(&mut current);
            if header.is_none() && current.eq_ignore_ascii_case(section) {
                header = Some(i);
            }
            continue;
        }
        if !current.eq_ignore_ascii_case(section) {
            continue;
        }
        if !trimmed.is_empty() {
            section_end = Some(i);
        }
        if let Some((k, _)) = key_value(trimmed)
            && let Some(j) = settings
                .iter()
                .position(|(sk, _)| sk.eq_ignore_ascii_case(k))
            && let (Some((key, value)), Some(seen)) = (settings.get(j), done.get_mut(j))
        {
            *line = style.line(key, value);
            *seen = true;
        }
    }
    let missing = settings
        .iter()
        .zip(&done)
        .filter(|(_, seen)| !**seen)
        .map(|((k, v), _)| style.line(k, v));
    if section.is_empty() {
        let at = section_end.map_or_else(
            || {
                lines
                    .iter()
                    .position(|l| section_name(l.trim()).is_some())
                    .unwrap_or(lines.len())
            },
            |i| i + 1,
        );
        lines.splice(at..at, missing);
    } else if let Some(h) = header {
        let at = section_end.map_or(h + 1, |i| i + 1);
        lines.splice(at..at, missing);
    } else {
        let missing: Vec<String> = missing.collect();
        if !missing.is_empty() {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.extend(missing);
        }
    }
    let mut out = lines.join("\n");
    if text.is_empty() || text.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP_INI: &str = "APP_NAME = Gitea\n\n[server]\nDOMAIN = \"git.example\"\n; comment = x\n\n[repository.signing]\nSIGNING_KEY = none\n";

    #[test]
    fn parse_groups_entries_under_their_section() {
        let sections = parse("A=\"1\"\n[\"media\"]\nuseCache=\"yes\"\n# x=y\n[b]\nk = `v`\n");
        let names: Vec<&str> = sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["", "media", "b"]);
        assert_eq!(sections[0].entries["A"], "1");
        assert_eq!(sections[1].entries["useCache"], "yes");
        assert!(!sections[1].entries.contains_key("# x"));
        assert_eq!(sections[2].entries["k"], "v");
    }

    #[test]
    fn get_matches_section_and_key_case_insensitively() {
        assert_eq!(
            get(APP_INI, "SERVER", "domain").as_deref(),
            Some("git.example")
        );
        assert_eq!(get(APP_INI, "", "app_name").as_deref(), Some("Gitea"));
        assert_eq!(get(APP_INI, "server", "comment"), None);
        assert_eq!(get(APP_INI, "missing", "x"), None);
    }

    #[test]
    fn set_keys_rewrites_in_place_and_appends_missing_keys() {
        let out = set_keys(
            APP_INI,
            "repository.signing",
            &[("SIGNING_KEY", "/k.pub"), ("WIKI", "always")],
            Style::Spaced,
        )
        .unwrap();
        assert_eq!(
            out,
            "APP_NAME = Gitea\n\n[server]\nDOMAIN = \"git.example\"\n; comment = x\n\n[repository.signing]\nSIGNING_KEY = /k.pub\nWIKI = always\n"
        );
    }

    #[test]
    fn set_keys_appends_an_absent_section() {
        let out = set_keys("[a]\nx = 1\n", "b", &[("y", "2")], Style::Spaced).unwrap();
        assert_eq!(out, "[a]\nx = 1\n\n[b]\ny = 2\n");
    }

    #[test]
    fn set_keys_on_the_global_part_uses_quoted_style() {
        let cfg = "shareCacheEnabled=\"no\"\nfoo=\"bar\"";
        let out = set_keys(
            cfg,
            "",
            &[("shareCacheEnabled", "yes"), ("new", "1")],
            Style::Quoted,
        )
        .unwrap();
        assert_eq!(out, "shareCacheEnabled=\"yes\"\nfoo=\"bar\"\nnew=\"1\"");
    }

    #[test]
    fn set_keys_is_a_no_op_when_values_already_match() {
        let cfg = "a=\"1\"\n";
        assert_eq!(
            set_keys(cfg, "", &[("a", "1")], Style::Quoted).unwrap(),
            cfg
        );
    }

    #[test]
    fn set_keys_refuses_entries_that_would_inject_lines() {
        let inject = |section: &str, key: &str, value: &str, style| {
            set_keys("[a]\nx = 1\n", section, &[(key, value)], style)
        };
        assert!(matches!(
            inject("a", "x", "1\n[evil]\nk = v", Style::Spaced),
            Err(InvalidEntry::Value(_))
        ));
        assert!(matches!(
            inject("", "x", "1\" evil=\"2", Style::Quoted),
            Err(InvalidEntry::Value(_))
        ));
        assert!(matches!(
            inject("a", "k = v\ny", "1", Style::Spaced),
            Err(InvalidEntry::Key(_))
        ));
        assert!(matches!(
            inject("a", "", "1", Style::Spaced),
            Err(InvalidEntry::Key(_))
        ));
        assert!(matches!(
            inject("a]\n[b", "x", "1", Style::Spaced),
            Err(InvalidEntry::Section(_))
        ));
        assert!(inject("a", "x", "has \"quotes\" ok", Style::Spaced).is_ok());
    }
}

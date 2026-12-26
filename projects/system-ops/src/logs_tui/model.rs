use std::collections::BTreeMap;

pub const LEVELS: [&str; 5] = ["ERROR", "WARN", "INFO", "DEBUG", "TRACE"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub raw: String,
    pub timestamp: Option<String>,
    pub level: Option<String>,
    pub target: Option<String>,
    pub message: String,
    pub fields: BTreeMap<String, String>,
}

impl Record {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let raw = raw.trim_end_matches(['\n', '\r']).to_owned();
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&raw) else {
            return Self {
                message: raw.clone(),
                raw,
                timestamp: None,
                level: None,
                target: None,
                fields: BTreeMap::new(),
            };
        };
        let take = |k: &str| map.get(k).and_then(|v| v.as_str()).map(str::to_owned);
        let mut fields = BTreeMap::new();
        for (k, v) in &map {
            if matches!(k.as_str(), "timestamp" | "level" | "target" | "message") {
                continue;
            }
            let rendered = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            fields.insert(k.clone(), rendered);
        }
        Self {
            timestamp: take("timestamp"),
            level: take("level").map(|l| l.to_ascii_uppercase()),
            target: take("target"),
            message: take("message").unwrap_or_default(),
            fields,
            raw,
        }
    }

    #[must_use]
    pub fn short_time(&self) -> &str {
        let Some(t) = &self.timestamp else {
            return "";
        };
        if t.as_bytes().get(10) == Some(&b'T')
            && let Some(hms) = t.get(11..19)
        {
            return hms;
        }
        t
    }
}

#[derive(Debug, Clone)]
pub struct Filters {
    pub levels: BTreeMap<String, bool>,
    pub muted_targets: BTreeMap<String, bool>,
    pub search: String,
    pub show_unlevelled: bool,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            levels: LEVELS.iter().map(|l| ((*l).to_owned(), true)).collect(),
            muted_targets: BTreeMap::new(),
            search: String::new(),
            show_unlevelled: true,
        }
    }
}

impl Filters {
    #[must_use]
    pub fn level_enabled(&self, level: &str) -> bool {
        self.levels.get(level).copied().unwrap_or(true)
    }

    pub fn toggle_level(&mut self, level: &str) {
        let e = self.levels.entry(level.to_owned()).or_insert(true);
        *e = !*e;
    }

    #[must_use]
    pub fn target_enabled(&self, target: &str) -> bool {
        !self.muted_targets.get(target).copied().unwrap_or(false)
    }

    pub fn toggle_target(&mut self, target: &str) {
        let e = self.muted_targets.entry(target.to_owned()).or_insert(false);
        *e = !*e;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    #[must_use]
    pub fn matches(&self, r: &Record) -> bool {
        match &r.level {
            Some(l) if !self.level_enabled(l) => return false,
            None if !self.show_unlevelled => return false,
            _ => {}
        }
        if let Some(t) = &r.target
            && !self.target_enabled(t)
        {
            return false;
        }
        self.search.is_empty() || r.raw.to_lowercase().contains(&self.search.to_lowercase())
    }

    #[must_use]
    pub fn is_narrowed(&self) -> bool {
        !self.search.is_empty()
            || !self.show_unlevelled
            || self.levels.values().any(|v| !v)
            || self.muted_targets.values().any(|v| *v)
    }
}

#[must_use]
pub fn visible(records: &[Record], f: &Filters) -> Vec<usize> {
    records
        .iter()
        .enumerate()
        .filter(|(_, r)| f.matches(r))
        .map(|(i, _)| i)
        .collect()
}

#[must_use]
pub fn targets_by_volume(records: &[Record]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for r in records {
        if let Some(t) = &r.target {
            *counts.entry(t.clone()).or_insert(0) += 1;
        }
    }
    let mut v: Vec<(String, usize)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

#[must_use]
pub fn clamp_selection(sel: usize, len: usize) -> usize {
    if len == 0 { 0 } else { sel.min(len - 1) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = r#"{"timestamp":"2026-10-02T03:08:35.460640Z","level":"WARN","message":"cookie session present but try_session_auth returned None","path":"/api/mcp/catalog","target":"orca::serve::middleware","span":{"name":"request"}}"#;

    #[test]
    fn a_real_daemon_line_parses_into_columns() {
        let r = Record::parse(REAL);
        assert_eq!(r.short_time(), "03:08:35");
        assert_eq!(r.level.as_deref(), Some("WARN"));
        assert_eq!(r.target.as_deref(), Some("orca::serve::middleware"));
        assert!(r.message.starts_with("cookie session present"));
        assert_eq!(&r.fields["path"], "/api/mcp/catalog");
        assert!(r.fields["span"].contains("request"));
    }

    #[test]
    fn a_line_that_is_not_json_is_kept_whole_not_dropped() {
        let r = Record::parse("thread 'main' panicked at src/lib.rs:42");
        assert_eq!(r.message, "thread 'main' panicked at src/lib.rs:42");
        assert_eq!(r.level, None);
        assert_eq!(r.short_time(), "");
    }

    #[test]
    fn unlevelled_lines_are_visible_by_default() {
        let recs = vec![Record::parse("thread 'main' panicked")];
        assert_eq!(visible(&recs, &Filters::default()), vec![0]);
    }

    #[test]
    fn muting_a_level_hides_only_that_level() {
        let recs = vec![
            Record::parse(r#"{"level":"INFO","message":"a"}"#),
            Record::parse(r#"{"level":"WARN","message":"b"}"#),
        ];
        let mut f = Filters::default();
        f.toggle_level("INFO");
        assert_eq!(visible(&recs, &f), vec![1]);
        assert!(f.is_narrowed());
    }

    #[test]
    fn a_target_unseen_at_startup_is_visible_when_it_first_appears() {
        let f = Filters::default();
        let r = Record::parse(r#"{"level":"INFO","target":"orca::brand::new","message":"x"}"#);
        assert!(f.matches(&r));
    }

    #[test]
    fn muting_a_target_hides_it_and_reset_brings_it_back() {
        let recs = vec![
            Record::parse(r#"{"level":"INFO","target":"orca::serve::middleware","message":"a"}"#),
            Record::parse(r#"{"level":"INFO","target":"orca::mesh","message":"b"}"#),
        ];
        let mut f = Filters::default();
        f.toggle_target("orca::serve::middleware");
        assert_eq!(visible(&recs, &f), vec![1]);
        f.reset();
        assert_eq!(visible(&recs, &f), vec![0, 1]);
        assert!(!f.is_narrowed());
    }

    #[test]
    fn search_is_case_insensitive_and_spans_the_whole_raw_line() {
        let recs = vec![Record::parse(REAL)];
        let mut f = Filters {
            search: "API/MCP".into(),
            ..Default::default()
        };
        assert_eq!(visible(&recs, &f), vec![0]);
        f.search = "nothing-here".into();
        assert!(visible(&recs, &f).is_empty());
    }

    #[test]
    fn targets_are_offered_noisiest_first() {
        let mut recs = vec![Record::parse(r#"{"target":"orca::mesh","message":"m"}"#)];
        for _ in 0..3 {
            recs.push(Record::parse(
                r#"{"target":"orca::serve::middleware","message":"x"}"#,
            ));
        }
        let t = targets_by_volume(&recs);
        assert_eq!(t[0], ("orca::serve::middleware".to_owned(), 3));
        assert_eq!(t[1], ("orca::mesh".to_owned(), 1));
    }

    #[test]
    fn selection_rides_the_end_of_a_shrinking_list() {
        assert_eq!(clamp_selection(9, 3), 2);
        assert_eq!(clamp_selection(9, 0), 0);
        assert_eq!(clamp_selection(1, 3), 1);
    }

    #[test]
    fn a_default_filter_hides_nothing() {
        let f = Filters::default();
        assert!(!f.is_narrowed(), "a fresh viewer must show the whole file");
        for lvl in LEVELS {
            assert!(f.level_enabled(lvl), "{lvl}");
        }
    }
}

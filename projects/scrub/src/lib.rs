use std::borrow::Cow;
use std::fmt::Write as _;

pub const REDACTED: &str = "***";

pub mod secret_refs;
#[cfg(feature = "sink")]
pub mod sink;
pub mod tokens;
pub mod url;

pub use secret_refs::{SchemeSet, secret_refs};
pub use tokens::{is_digest_field, looks_like_token};
pub use url::{is_sensitive_param, redact_url, redact_urls};

#[derive(Clone, Copy)]
enum Scope {
    Whole,
    Word,
    Fragment,
}

const SENSITIVE: &[(&str, Scope)] = &[
    ("key", Scope::Whole),
    ("value", Scope::Whole),
    ("credvalue", Scope::Whole),
    ("pin", Scope::Whole),
    ("otp", Scope::Whole),
    ("cookie", Scope::Whole),
    ("cookies", Scope::Whole),
    ("dsn", Scope::Word),
    ("connstr", Scope::Word),
    ("connectionstring", Scope::Fragment),
    ("databaseurl", Scope::Fragment),
    ("privkey", Scope::Fragment),
    ("signature", Scope::Whole),
    ("salt", Scope::Whole),
    ("seed", Scope::Whole),
    ("pass", Scope::Word),
    ("auth", Scope::Word),
    ("claim", Scope::Word),
    ("pw", Scope::Word),
    ("cred", Scope::Word),
    ("creds", Scope::Word),
    ("jwt", Scope::Word),
    ("hmac", Scope::Word),
    ("password", Scope::Fragment),
    ("passwd", Scope::Fragment),
    ("dbpass", Scope::Fragment),
    ("requirepass", Scope::Fragment),
    ("pwd", Scope::Fragment),
    ("passphrase", Scope::Fragment),
    ("secret", Scope::Fragment),
    ("apikey", Scope::Fragment),
    ("token", Scope::Fragment),
    ("credential", Scope::Fragment),
    ("privatekey", Scope::Fragment),
    ("accesskey", Scope::Fragment),
    ("sessionkey", Scope::Fragment),
    ("signingkey", Scope::Fragment),
    ("authorization", Scope::Fragment),
    ("basicauth", Scope::Fragment),
    ("bearer", Scope::Fragment),
];

const SECRET_URL_HOSTS: &[&str] = &[
    "hooks.slack.com",
    "discord.com",
    "discordapp.com",
    "ntfy.sh",
];

const SECRET_PATH_PREFIXES: &[&str] = &["/run/secrets/", "/var/run/secrets/"];

#[must_use]
pub fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

const FLAG_PREFIXES: &[&str] = &[
    "no", "disable", "disabled", "without", "skip", "enable", "enabled", "allow", "use",
];

fn is_flag_name(key: &str) -> bool {
    let trimmed = key.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    trimmed
        .split_once(|c: char| !c.is_ascii_alphanumeric())
        .is_some_and(|(first, rest)| {
            FLAG_PREFIXES.iter().any(|p| first.eq_ignore_ascii_case(p)) && is_sensitive_key(rest)
        })
}

const FOLD_BUFFER_KEEP: usize = 64 * 1024;

fn may_name_sensitive_key(text: &str) -> bool {
    thread_local! {
        static FOLDED: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }
    FOLDED.with_borrow_mut(|folded| {
        folded.clear();
        folded.extend(
            text.chars()
                .filter(char::is_ascii_alphanumeric)
                .map(|c| c.to_ascii_lowercase()),
        );
        let named = SENSITIVE.iter().any(|(word, _)| folded.contains(word));
        if folded.capacity() > FOLD_BUFFER_KEEP {
            folded.clear();
            folded.shrink_to(FOLD_BUFFER_KEEP);
        }
        named
    })
}

#[must_use]
pub fn is_sensitive_key(key: &str) -> bool {
    if is_flag_name(key) {
        return false;
    }
    let normalized = normalize_key(key);
    SENSITIVE.iter().any(|(word, scope)| match scope {
        Scope::Whole => normalized == *word,
        Scope::Fragment => normalized.contains(word),
        Scope::Word => {
            normalized == *word
                || key
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|segment| segment.eq_ignore_ascii_case(word))
        }
    })
}

#[expect(
    clippy::disallowed_types,
    reason = "redacts arbitrary JSON of any shape"
)]
pub fn redact_json_in_place(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if is_sensitive_key(k) {
                    *v = serde_json::Value::String(REDACTED.to_owned());
                } else {
                    redact_json_in_place(v);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for v in items.iter_mut() {
                redact_json_in_place(v);
            }
        }
        serde_json::Value::String(s) => redact_json_string(s),
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

#[expect(
    clippy::disallowed_types,
    reason = "a string field may carry free-form JSON of any shape"
)]
fn redact_json_string(s: &mut String) {
    if is_secret_value(s) {
        REDACTED.clone_into(s);
        return;
    }
    if let Ok(mut inner @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) =
        serde_json::from_str::<serde_json::Value>(s)
    {
        redact_json_in_place(&mut inner);
        *s = inner.to_string();
    } else {
        redact_free_text(s);
    }
}

fn redact_free_text(s: &mut String) {
    let redacted = redact_text(s);
    if redacted != *s {
        *s = redacted;
    }
}

#[expect(
    clippy::disallowed_types,
    reason = "redacts arbitrary JSON of any shape"
)]
#[must_use]
pub fn redact_json(mut value: serde_json::Value) -> serde_json::Value {
    redact_json_in_place(&mut value);
    value
}

pub fn scrub_json<T>(value: &T) -> Result<T, serde_json::Error>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let mut json = serde_json::to_value(value)?;
    redact_json_in_place(&mut json);
    serde_json::from_value(json)
}

fn is_token_like(segment: &str) -> bool {
    segment.len() >= 16
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && segment.chars().any(|c| c.is_ascii_digit())
        && segment.chars().any(|c| c.is_ascii_alphabetic())
}

pub fn is_secret_value(value: &str) -> bool {
    if SECRET_PATH_PREFIXES.iter().any(|p| value.starts_with(p)) || looks_like_token(value) {
        return true;
    }
    if value.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((_, rest)) = value.split_once("://") else {
        return false;
    };
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if authority
        .rsplit_once('@')
        .is_some_and(|(userinfo, _)| !userinfo.is_empty())
    {
        return true;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
    let path = path.split('#').next().unwrap_or("");
    (SECRET_URL_HOSTS
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")))
        && path.split('/').any(|s| !s.is_empty()))
        || path.contains("/webhooks/")
        || path.split('/').any(is_token_like)
        || query
            .split(['&', '#'])
            .filter_map(|kv| kv.split_once('='))
            .any(|(k, v)| !v.is_empty() && is_sensitive_key(k))
}

#[must_use]
pub fn is_secret(name: &str, value: &str) -> bool {
    is_sensitive_key(name) || (is_secret_value(value) && !is_digest_field(name, value))
}

#[expect(
    clippy::disallowed_types,
    reason = "redacts arbitrary JSON of any shape"
)]
pub fn redact_result_in_place(value: &mut serde_json::Value) {
    redact_result_walk(value, false);
}

#[expect(
    clippy::disallowed_types,
    reason = "redacts arbitrary JSON of any shape"
)]
fn redact_result_walk(value: &mut serde_json::Value, secret: bool) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                redact_result_walk(v, secret || is_sensitive_key(k));
            }
        }
        serde_json::Value::Array(items) => {
            for v in items.iter_mut() {
                redact_result_walk(v, secret);
            }
        }
        serde_json::Value::String(s) => {
            if secret || is_secret_value(s) {
                REDACTED.clone_into(s);
            } else {
                let redacted = redact_text(s);
                if redacted != *s {
                    *s = redacted;
                }
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

#[expect(
    clippy::disallowed_types,
    reason = "redacts arbitrary JSON of any shape"
)]
#[must_use]
pub fn redact_result(mut value: serde_json::Value) -> serde_json::Value {
    redact_result_in_place(&mut value);
    value
}

#[must_use]
pub fn without_locations(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            if names_a_location(word) {
                "<address>"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn names_a_location(word: &str) -> bool {
    let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '/' && c != ':');
    if bare.contains("://") || bare.starts_with('/') && bare.len() > 1 {
        return true;
    }
    let host = bare.rsplit_once(':').map_or(bare, |(h, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) {
            h
        } else {
            bare
        }
    });
    if host.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() >= 2
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        && labels
            .last()
            .is_some_and(|tld| tld.chars().all(|c| c.is_ascii_alphabetic()))
}

#[must_use]
pub fn redact_values(text: &str, values: &[&str]) -> String {
    let mut matchers = Matchers::default();
    for v in values.iter().filter(|v| !v.is_empty()) {
        matchers.add(v);
    }
    matchers.finish();
    scrub_line(&matchers.redact(text)).into_owned()
}

const MIN_SECRET_CHARS: usize = 4;
const MIN_BASE64_FRAGMENT_CHARS: usize = 8;

fn json_variants(secret: &str, out: &mut Vec<String>) {
    let json = serde_json::to_string(secret).unwrap_or_default();
    let json = json
        .strip_prefix('"')
        .and_then(|j| j.strip_suffix('"'))
        .unwrap_or_default()
        .to_owned();
    let mut lower = String::new();
    let mut upper = String::new();
    for c in json.chars() {
        if c.is_ascii() {
            lower.push(c);
            upper.push(c);
        } else {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                _ = write!(lower, "\\u{u:04x}");
                _ = write!(upper, "\\u{u:04X}");
            }
        }
    }
    for j in [json, lower, upper] {
        out.push(j.replace('/', &format!("{}/", '\\')));
        out.push(j);
    }
}

fn base64_variants(secret: &str, out: &mut Vec<String>) {
    let std_b64 = utils::encoding::base64_encode(secret.as_bytes());
    let url_b64 = utils::encoding::base64url_encode(secret.as_bytes());
    out.push(std_b64.trim_end_matches('=').to_owned());
    out.push(format!(
        "{url_b64}{}",
        "=".repeat((4 - url_b64.len() % 4) % 4)
    ));
    out.push(std_b64);
    out.push(url_b64);
    for k in 0..3 {
        let mut bytes = vec![0u8; k];
        bytes.extend_from_slice(secret.as_bytes());
        let enc = utils::encoding::base64_encode(&bytes);
        let start = (8 * k).div_ceil(6);
        let end = 8 * bytes.len() / 6;
        if end >= start + MIN_BASE64_FRAGMENT_CHARS
            && let Some(mid) = enc.get(start..end)
        {
            out.push(mid.replace('+', "-").replace('/', "_"));
            out.push(mid.to_owned());
        }
    }
}

#[derive(Default)]
struct Matchers {
    literals: Vec<String>,
    percent: Vec<Vec<char>>,
}

impl Matchers {
    fn add(&mut self, secret: &str) {
        self.literals.push(secret.to_owned());
        json_variants(secret, &mut self.literals);
        base64_variants(secret, &mut self.literals);
        self.percent.push(secret.chars().collect());
    }

    fn finish(&mut self) {
        self.literals.retain(|v| !v.is_empty());
        self.literals
            .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        self.literals.dedup();
        self.percent.sort();
        self.percent.dedup();
    }

    fn redact(&self, text: &str) -> String {
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for v in &self.literals {
            let mut from = 0;
            while let Some(i) = text.get(from..).and_then(|rest| rest.find(v.as_str())) {
                let start = from + i;
                spans.push((start, start + v.len()));
                from = start
                    + text
                        .get(start..)
                        .and_then(|rest| rest.chars().next())
                        .map_or(1, char::len_utf8);
            }
        }
        for chars in &self.percent {
            for (start, _) in text.char_indices() {
                if let Some(end) = percent_match(text.as_bytes(), start, chars) {
                    spans.push((start, end));
                }
            }
        }
        merge_spans(text, spans)
    }
}

fn hex_digit(b: Option<&u8>) -> Option<u8> {
    b.and_then(|&b| char::from(b).to_digit(16))
        .and_then(|d| u8::try_from(d).ok())
}

fn percent_match(text: &[u8], start: usize, chars: &[char]) -> Option<usize> {
    let mut i = start;
    for &c in chars {
        let mut buf = [0u8; 4];
        let raw = c.encode_utf8(&mut buf).as_bytes();
        if c != '%' && text.get(i..).is_some_and(|rest| rest.starts_with(raw)) {
            i += raw.len();
            continue;
        }
        if c == ' ' && text.get(i) == Some(&b'+') {
            i += 1;
            continue;
        }
        for &byte in raw {
            if text.get(i) != Some(&b'%') {
                return None;
            }
            let v = hex_digit(text.get(i + 1))? * 16 + hex_digit(text.get(i + 2))?;
            if v != byte {
                return None;
            }
            i += 3;
        }
    }
    Some(i)
}

fn merge_spans(text: &str, mut spans: Vec<(usize, usize)>) -> String {
    spans.sort_unstable();
    let Some((&(mut cur_start, mut cur_end), rest)) = spans.split_first() else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for &(start, end) in rest {
        if start <= cur_end {
            cur_end = cur_end.max(end);
        } else {
            out.push_str(text.get(cursor..cur_start).unwrap_or_default());
            out.push_str(REDACTED);
            cursor = cur_end;
            (cur_start, cur_end) = (start, end);
        }
    }
    out.push_str(text.get(cursor..cur_start).unwrap_or_default());
    out.push_str(REDACTED);
    out.push_str(text.get(cur_end..).unwrap_or_default());
    out
}

pub const EXCERPT_CHARS: usize = 256;

const EXCERPT_INPUT_BYTES: usize = 64 * 1024;

const MAX_LEARNED: usize = 256;

fn is_scrubbable(value: &str) -> bool {
    value.chars().count() >= MIN_SECRET_CHARS && !value.chars().all(|c| c == '*')
}

struct Learned {
    values: std::collections::VecDeque<String>,
    matchers: Matchers,
}

pub struct Scrubber {
    secrets: Vec<String>,
    schemes: SchemeSet,
    learned: std::sync::RwLock<Learned>,
}

impl Scrubber {
    pub fn new(secrets: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let secrets: Vec<String> = secrets
            .into_iter()
            .map(Into::into)
            .filter(|s| is_scrubbable(s))
            .collect();
        let matchers = Self::build(&secrets, std::iter::empty());
        Self {
            secrets,
            schemes: SchemeSet::default(),
            learned: std::sync::RwLock::new(Learned {
                values: std::collections::VecDeque::new(),
                matchers,
            }),
        }
    }

    #[must_use]
    pub fn with_secret_schemes(mut self, schemes: SchemeSet) -> Self {
        self.schemes = schemes;
        self
    }

    fn build<'a>(secrets: &'a [String], learned: impl Iterator<Item = &'a String>) -> Matchers {
        let mut matchers = Matchers::default();
        for s in secrets.iter().chain(learned) {
            matchers.add(s);
        }
        matchers.finish();
        matchers
    }

    pub fn learn(&self, value: impl Into<String>) {
        let value = value.into();
        if !is_scrubbable(&value) {
            return;
        }
        let mut guard = self
            .learned
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let learned = &mut *guard;
        if learned.values.contains(&value) || self.secrets.contains(&value) {
            return;
        }
        if learned.values.len() >= MAX_LEARNED {
            learned.values.pop_front();
            learned.values.push_back(value);
            learned.matchers = Self::build(&self.secrets, learned.values.iter());
        } else {
            learned.matchers.add(&value);
            learned.matchers.finish();
            learned.values.push_back(value);
        }
        drop(guard);
    }

    pub fn scrub(&self, text: &str) -> String {
        let out = self
            .learned
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .matchers
            .redact(text);
        secret_refs(&scrub_line(&out), &self.schemes)
    }
}

impl std::fmt::Debug for Scrubber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let learned = self.learned.read().map_or(0, |l| l.values.len());
        f.debug_struct("Scrubber")
            .field("secrets", &self.secrets.len())
            .field("learned", &learned)
            .field("schemes", &self.schemes)
            .finish()
    }
}

pub fn excerpt(body: &str, scrubber: &Scrubber) -> String {
    let mut cap = body.len().min(EXCERPT_INPUT_BYTES);
    while !body.is_char_boundary(cap) {
        cap -= 1;
    }
    let text = scrubber.scrub(body.get(..cap).unwrap_or_default().trim());
    match text.char_indices().nth(EXCERPT_CHARS) {
        Some((i, _)) => text.get(..i).unwrap_or_default().to_owned(),
        None => text,
    }
}

mod text {
    use super::{Cow, REDACTED, SECRET_URL_HOSTS, is_sensitive_key, may_name_sensitive_key};
    use regex_lite::{Captures, Regex};
    use std::sync::LazyLock;

    struct Rule {
        re: Regex,
        gate: fn(&str) -> bool,
        guard: Option<fn(&Captures<'_>) -> bool>,
    }

    const UNICODE_WHITESPACE: &str = r"\t\n\x0B\x0C\r \x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}";

    const UNICODE_FOLDS: [(char, char, &str); 2] =
        [('k', 'K', r"\x{212A}"), ('s', 'S', r"\x{17F}")];

    const fn class_literal(escaped: char) -> char {
        match escaped {
            't' => '\t',
            'n' => '\n',
            'r' => '\r',
            other => other,
        }
    }

    fn translate_class(
        chars: &mut std::str::Chars<'_>,
        case_insensitive: bool,
    ) -> Result<String, String> {
        let mut body = String::new();
        let mut members: Vec<(char, char)> = Vec::new();
        let mut pending_range = false;
        if chars.as_str().starts_with('^') {
            chars.next();
            body.push('^');
        }
        loop {
            let literal = match chars.next() {
                None => return Err("unterminated class".to_owned()),
                Some(']') => break,
                Some('\\') => match chars.next() {
                    Some('s') => {
                        body.push_str(UNICODE_WHITESPACE);
                        continue;
                    }
                    Some(e) if e.is_ascii_punctuation() || matches!(e, 't' | 'n' | 'r') => {
                        body.push('\\');
                        body.push(e);
                        class_literal(e)
                    }
                    other => return Err(format!("unsupported class escape \\{other:?}")),
                },
                Some('-') if !members.is_empty() && !chars.as_str().starts_with(']') => {
                    body.push('-');
                    pending_range = true;
                    continue;
                }
                Some(c) => {
                    body.push(c);
                    c
                }
            };
            match (pending_range, members.last_mut()) {
                (true, Some(range)) => range.1 = literal,
                _ => members.push((literal, literal)),
            }
            pending_range = false;
        }
        if case_insensitive {
            for (lower, upper, fold) in UNICODE_FOLDS {
                if members
                    .iter()
                    .any(|&(lo, hi)| (lo..=hi).contains(&lower) || (lo..=hi).contains(&upper))
                {
                    body.push_str(fold);
                }
            }
        }
        Ok(body)
    }

    fn compile(pattern: &str) -> Result<Regex, String> {
        let case_insensitive = pattern.starts_with("(?i)");
        if pattern.match_indices("(?i").any(|(at, _)| at > 0) {
            return Err("(?i) is only supported as a leading flag".to_owned());
        }
        let mut out = String::with_capacity(pattern.len());
        let mut chars = pattern.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('s') => {
                        out.push('[');
                        out.push_str(UNICODE_WHITESPACE);
                        out.push(']');
                    }
                    Some('S') => {
                        out.push_str("[^");
                        out.push_str(UNICODE_WHITESPACE);
                        out.push(']');
                    }
                    Some(e) if e.is_ascii_punctuation() || matches!(e, 'b' | 't' | 'n' | 'r') => {
                        out.push('\\');
                        out.push(e);
                    }
                    other => return Err(format!("unsupported escape \\{other:?}")),
                },
                '[' => {
                    out.push('[');
                    out.push_str(&translate_class(&mut chars, case_insensitive)?);
                    out.push(']');
                }
                '(' if chars.as_str().starts_with("?P<") => {
                    out.push('(');
                    out.extend(chars.by_ref().take_while(|&named| named != '>'));
                    out.push('>');
                }
                _ => match UNICODE_FOLDS
                    .iter()
                    .find(|&&(lower, upper, _)| case_insensitive && (c == lower || c == upper))
                {
                    Some((lower, upper, fold)) => {
                        out.push('[');
                        out.push(*lower);
                        out.push(*upper);
                        out.push_str(fold);
                        out.push(']');
                    }
                    None => out.push(c),
                },
            }
        }
        Regex::new(&out).map_err(|e| e.to_string())
    }

    struct Spec {
        pattern: String,
        gate: fn(&str) -> bool,
        guard: Option<fn(&Captures<'_>) -> bool>,
    }

    fn rule(gate: fn(&str) -> bool, pattern: &str) -> Spec {
        Spec {
            pattern: pattern.to_owned(),
            gate,
            guard: None,
        }
    }

    fn contains_ignore_ascii_case(text: &str, needle: &str) -> bool {
        text.as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
    }

    fn sensitive_key(caps: &Captures<'_>) -> bool {
        caps.name("key")
            .is_some_and(|key| is_sensitive_key(key.as_str()))
    }

    fn keyed(gate: fn(&str) -> bool, pattern: &str) -> Spec {
        Spec {
            pattern: pattern.to_owned(),
            gate,
            guard: Some(sensitive_key),
        }
    }

    const PEM_OPEN_PATTERN: &str = r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY[A-Z0-9 ]*-----";

    #[expect(
        clippy::expect_used,
        reason = "patterns are constants; a rule that fails to compile must not be silently dropped"
    )]
    static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
        specs()
            .into_iter()
            .map(|spec| Rule {
                re: compile(&spec.pattern).expect("scrub rule must compile"),
                gate: spec.gate,
                guard: spec.guard,
            })
            .collect()
    });

    fn specs() -> Vec<Spec> {
        let hosts = SECRET_URL_HOSTS
            .iter()
            .map(|h| regex_lite::escape(h))
            .collect::<Vec<_>>()
            .join("|");
        vec![
            rule(
                |t| t.contains("-----BEGIN"),
                r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY[A-Z0-9 ]*-----(?:.*?-----END [A-Z0-9 ]*PRIVATE KEY[A-Z0-9 ]*-----|.*)",
            ),
            rule(
                |t| t.contains("PVEAPIToken="),
                r#"(?P<pre>PVEAPIToken=)(?P<sec>[^\s"']+)"#,
            ),
            rule(
                |t| contains_ignore_ascii_case(t, "authorization"),
                r#"(?i)(?P<pre>authorization\s*[:=]\s*"?)(?P<sec>(?:[A-Za-z]+\s+)?[A-Za-z0-9._\-+/=]+)"#,
            ),
            rule(
                |t| contains_ignore_ascii_case(t, "x-"),
                r#"(?i)(?P<pre>x-(?:api|auth)-(?:key|token)\s*[:=]\s*"?)(?P<sec>[A-Za-z0-9._\-]+)"#,
            ),
            rule(
                |t| {
                    ["gh", "sk-", "AKIA", "ASIA", "xox", "eyJ"]
                        .iter()
                        .any(|needle| t.contains(needle))
                },
                r"\b(?P<sec>gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_\-]{20,}|(?:AKIA|ASIA)[0-9A-Z]{16}|xox[abprs]-[A-Za-z0-9\-]{10,}|eyJ[A-Za-z0-9_\-]{4,}\.[A-Za-z0-9_\-]{4,}\.[A-Za-z0-9_\-]*)",
            ),
            rule(
                |t| t.contains("://") && t.contains('@'),
                r#"(?P<pre>://)(?P<sec>[^\s/?#@"'<>]+)(?P<post>@)"#,
            ),
            rule(
                |t| t.contains('@') && t.contains(':'),
                r#"(?m)(?P<pre>^|[\s"'=(\[,;])(?P<sec>[A-Za-z0-9._\-]+:[^\s:/@"'<>]+)(?P<post>@[A-Za-z0-9])"#,
            ),
            rule(
                |t| t.contains("http"),
                &format!(
                    r#"(?P<pre>https?://(?:[A-Za-z0-9\-]+\.)*(?:{hosts})/)(?P<sec>[^\s"'<>]+)"#
                ),
            ),
            rule(
                |t| t.contains("/webhooks/"),
                r#"(?P<pre>/webhooks/)(?P<sec>[^\s"'<>?#]+)"#,
            ),
            keyed(
                |t| t.contains('=') && (t.contains('?') || t.contains('&')),
                r#"(?P<pre>[?&](?P<key>[A-Za-z0-9_.\-]+)=)(?P<sec>[^\s"'&#<>]+)"#,
            ),
            keyed(
                |t| t.contains('"') && t.contains(':'),
                r#"(?P<pre>"(?P<key>[A-Za-z0-9_.\-]+)"\s*:\s*")(?P<sec>(?:[^"\\]|\\.)*)(?P<post>")"#,
            ),
            keyed(
                |t| t.contains('='),
                r#"(?P<pre>(?P<key>[A-Za-z_][A-Za-z0-9_.\-]*)[ \t]*=[ \t]*)(?P<sec>"[^"]*"|'[^']*'|(?:[^\s"',;&%]|%(?:[^2]|2[^6]))+)"#,
            ),
            keyed(
                |t| t.contains('-'),
                r#"(?m)(?P<pre>(?:^|[\s"'])--?(?P<key>[A-Za-z][A-Za-z0-9_.\-]*)[ \t]+)(?P<sec>"[^"]*"|'[^']*'|[^\s"',;\-][^\s"',;]*)"#,
            ),
            keyed(
                |t| t.contains(':'),
                r#"(?P<pre>(?P<key>[A-Za-z_][A-Za-z0-9_.\-]*)[ \t]*:[ \t]+)(?P<sec>"[^"]*"|'[^']*'|[^\s"',;]+)"#,
            ),
        ]
    }

    #[expect(
        clippy::expect_used,
        reason = "pattern is a constant; without it PEM bodies would go unredacted"
    )]
    static PEM_OPEN: LazyLock<Regex> =
        LazyLock::new(|| compile(PEM_OPEN_PATTERN).expect("PEM_OPEN must compile"));

    fn apply<'a>(rule: &Rule, text: Cow<'a, str>) -> Cow<'a, str> {
        let source: &str = &text;
        if !(rule.gate)(source) {
            return text;
        }
        let mut out: Option<String> = None;
        let mut last = 0;
        for caps in rule.re.captures_iter(source) {
            let Some(span) = caps.name("sec").or_else(|| caps.get(0)) else {
                continue;
            };
            if span.as_str() == REDACTED || rule.guard.is_some_and(|guard| !guard(&caps)) {
                continue;
            }
            let buf = out.get_or_insert_with(|| String::with_capacity(source.len()));
            buf.push_str(source.get(last..span.start()).unwrap_or_default());
            buf.push_str(REDACTED);
            last = span.end();
        }
        let Some(mut buf) = out else {
            return text;
        };
        buf.push_str(source.get(last..).unwrap_or_default());
        Cow::Owned(buf)
    }

    pub fn scrub_line(line: &str) -> Cow<'_, str> {
        let keyed = may_name_sensitive_key(line);
        RULES
            .iter()
            .filter(|rule| keyed || rule.guard.is_none())
            .fold(Cow::Borrowed(line), |text, rule| apply(rule, text))
    }

    fn opens_pem_block(line: &str) -> bool {
        line.contains("-----BEGIN")
            && PEM_OPEN.find_iter(line).last().is_some_and(|open| {
                line.get(open.end()..)
                    .is_some_and(|rest| !rest.contains("-----END"))
            })
    }

    #[must_use]
    pub fn redact_text(text: &str) -> String {
        redacted(text).into_owned()
    }

    #[must_use]
    pub fn redacted(text: &str) -> Cow<'_, str> {
        let mut out: Option<String> = None;
        let mut untouched = 0;
        let mut in_pem = false;
        for line in text.split_inclusive('\n') {
            let body = line.trim_end_matches(['\r', '\n']);
            let ending = line.get(body.len()..).unwrap_or_default();
            let cleaned = if in_pem {
                in_pem = !body.contains("-----END");
                Cow::Owned(REDACTED.to_owned())
            } else {
                in_pem = opens_pem_block(body);
                scrub_line(body)
            };
            if out.is_none() && matches!(cleaned, Cow::Borrowed(_)) {
                untouched += line.len();
                continue;
            }
            let buf = out.get_or_insert_with(|| {
                let mut buf = String::with_capacity(text.len());
                buf.push_str(text.get(..untouched).unwrap_or_default());
                buf
            });
            buf.push_str(&cleaned);
            buf.push_str(ending);
        }
        out.map_or(Cow::Borrowed(text), Cow::Owned)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn every_rule_compiles() {
            for spec in specs() {
                assert!(compile(&spec.pattern).is_ok(), "{}", spec.pattern);
            }
            LazyLock::force(&RULES);
            LazyLock::force(&PEM_OPEN);
        }

        #[test]
        fn unsupported_escapes_are_rejected() {
            for pattern in [r"\w+", r"\d", r"\p{L}", r"[\w]", r"[^\S]", r"a(?i)b"] {
                assert!(compile(pattern).is_err(), "{pattern}");
            }
        }

        #[test]
        fn non_whitespace_excludes_unicode_whitespace() {
            let re = compile(r"a\Sb");
            assert_eq!(
                re.map(|re| (re.is_match("axb"), re.is_match("a\u{3000}b"))),
                Ok((true, false))
            );
        }
    }
}

pub use text::{redact_text, redacted, scrub_line};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scrubber_redacts_references_of_its_registered_schemes() {
        let scrubber =
            Scrubber::new(Vec::<String>::new()).with_secret_schemes(SchemeSet::new(["test"]));
        assert_eq!(
            scrubber.scrub("ref test://v/i/f other://v/i/f"),
            format!("ref {REDACTED} other://v/i/f")
        );
        assert_eq!(
            Scrubber::new(Vec::<String>::new()).scrub("ref test://v/i/f"),
            "ref test://v/i/f"
        );
    }

    #[test]
    fn scrub_json_redacts_a_typed_value_and_keeps_its_shape() {
        let endpoint: std::collections::BTreeMap<String, String> = [
            ("url", "postgres://app:hunter2@db/app"),
            ("api_token", "tok-123456"),
            ("name", "primary"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let clean = scrub_json(&endpoint).unwrap();
        assert_eq!(clean["url"], REDACTED);
        assert_eq!(clean["api_token"], REDACTED);
        assert_eq!(clean["name"], "primary");
    }

    #[test]
    fn redact_json_redacts_credential_urls() {
        assert_eq!(
            redact_json(json!({"url": "postgres://app:hunter2@db/app"})),
            json!({"url": REDACTED})
        );
        assert_eq!(
            redact_json(json!({"webhook": "https://hooks.slack.com/services/T/B/X"})),
            json!({"webhook": REDACTED})
        );
    }

    #[test]
    fn redact_json_inspects_embedded_json() {
        let out = redact_json(json!({"env": "{\"API_TOKEN\":\"x\"}"}));
        assert_eq!(out["env"], json!({"API_TOKEN": REDACTED}).to_string());
    }

    #[test]
    fn connection_and_key_names_are_sensitive() {
        for k in [
            "dsn",
            "connection_string",
            "connstr",
            "database_url",
            "DATABASE_URL",
            "privkey",
            "priv_key",
            "cookies",
        ] {
            assert!(is_sensitive_key(k), "{k}");
        }
    }

    #[test]
    fn redact_values_contained_secret_leaves_no_suffix() {
        assert_eq!(
            redact_values("k=abc123def", &["abc123", "abc123def"]),
            format!("k={REDACTED}")
        );
    }

    mod scrubber {
        use super::*;

        fn s(secrets: &[&str]) -> Scrubber {
            Scrubber::new(secrets.iter().copied())
        }

        #[test]
        fn redacts_exact_secret() {
            assert_eq!(
                s(&["hunter2pass"]).scrub("bad hunter2pass x"),
                format!("bad {REDACTED} x")
            );
        }

        #[test]
        fn replaces_longest_first() {
            assert_eq!(
                s(&["abc123", "abc123def"]).scrub("k=abc123def"),
                format!("k={REDACTED}")
            );
        }

        #[test]
        fn overlapping_secrets_merge_into_one_span() {
            assert_eq!(s(&["ABCDE", "DEFG"]).scrub("ABCDEFG"), REDACTED);
        }

        #[test]
        fn self_overlapping_occurrences_merge() {
            assert_eq!(redact_values("aaa", &["aa"]), REDACTED);
        }

        #[test]
        fn every_occurrence_redacted() {
            assert_eq!(
                s(&["tok3n!"]).scrub("tok3n! and tok3n!"),
                format!("{REDACTED} and {REDACTED}")
            );
        }

        #[test]
        fn redacts_percent_component_form() {
            assert_eq!(
                s(&["p@ss w/rd"]).scrub("x=p%40ss%20w%2Frd"),
                format!("x={REDACTED}")
            );
        }

        #[test]
        fn redacts_percent_form_style() {
            assert_eq!(
                s(&["p@ss w/rd"]).scrub("x=p%40ss+w%2Frd"),
                format!("x={REDACTED}")
            );
        }

        #[test]
        fn redacts_json_escaped() {
            assert_eq!(
                s(&["a\"b\\cd"]).scrub(r#"v a\"b\\cd"#),
                format!("v {REDACTED}")
            );
        }

        #[test]
        fn redacts_json_escaped_slash() {
            assert_eq!(s(&["ab/cd"]).scrub(r"v ab\/cd"), format!("v {REDACTED}"));
        }

        #[test]
        fn redacts_json_unicode_escape() {
            let bs = '\\';
            let sc = s(&["pässwd", "smile😀pw"]);
            for text in [
                format!("v p{bs}u00e4sswd"),
                format!("v p{bs}u00E4sswd"),
                format!("v smile{bs}ud83d{bs}ude00pw"),
                format!("v smile{bs}uD83D{bs}uDE00pw"),
            ] {
                assert_eq!(sc.scrub(&text), format!("v {REDACTED}"), "{text}");
            }
        }

        #[test]
        fn redacts_lower_case_percent_hex() {
            assert_eq!(
                s(&["a+b+cdef"]).scrub("x=a%2bb%2Bcdef"),
                format!("x={REDACTED}")
            );
        }

        #[test]
        fn redacts_mixed_raw_and_percent_encoded() {
            assert_eq!(
                s(&["p@ss!word"]).scrub("x=p%40ss!word&y"),
                format!("x={REDACTED}&y")
            );
        }

        #[test]
        fn redacts_fully_raw_through_percent_matcher() {
            let mut m = Matchers::default();
            m.percent.push("rawsecret".chars().collect());
            assert_eq!(m.redact("a rawsecret b"), format!("a {REDACTED} b"));
        }

        #[test]
        fn redacts_percent_encoded_multibyte() {
            let sc = s(&["päss"]);
            assert_eq!(sc.scrub("x=p%C3%A4ss"), format!("x={REDACTED}"));
            assert_eq!(sc.scrub("x=p%c3%a4ss"), format!("x={REDACTED}"));
        }

        #[test]
        fn redacts_basic_credentials_at_every_base64_alignment() {
            let sc = s(&["user:secretpass"]);
            for k in 0..3 {
                let mut bytes = b"xyz"[..k].to_vec();
                bytes.extend_from_slice(b"user:secretpass and more payload");
                let std_b64 = utils::encoding::base64_encode(&bytes);
                let out = sc.scrub(&format!("blob {std_b64} end"));
                assert!(
                    out.contains(REDACTED) && !out.contains(std_b64.get(8..20).unwrap()),
                    "{k}: {out}"
                );
                let url_b64 = utils::encoding::base64url_encode(&bytes);
                let out = sc.scrub(&format!("https://h/cb?auth={url_b64}&x=1"));
                assert!(
                    out.contains(REDACTED) && !out.contains(url_b64.get(8..20).unwrap()),
                    "{k}: {out}"
                );
            }
        }

        #[test]
        fn learned_set_is_bounded() {
            let sc = s(&[]);
            for i in 0..=MAX_LEARNED {
                sc.learn(format!("learned-{i:04}"));
            }
            assert_eq!(sc.learned.read().unwrap().values.len(), MAX_LEARNED);
            assert_eq!(sc.scrub("learned-0000"), "learned-0000");
            assert_eq!(sc.scrub("learned-0256"), REDACTED);
        }

        #[test]
        fn separated_spans_keep_gap_text() {
            assert_eq!(
                s(&["AAAA", "BBBB"]).scrub("AAAA-gap-BBBB"),
                format!("{REDACTED}-gap-{REDACTED}")
            );
        }

        #[test]
        fn touching_spans_merge() {
            assert_eq!(s(&["AAAA", "BBBB"]).scrub("AAAABBBB"), REDACTED);
        }

        #[test]
        fn multibyte_adjacent_and_inside_span() {
            assert_eq!(s(&["xéyz"]).scrub("éxéyzé"), format!("é{REDACTED}é"));
        }

        #[test]
        fn redacts_base64_standard_padded() {
            assert_eq!(
                s(&["secret>?"]).scrub("v c2VjcmV0Pj8="),
                format!("v {REDACTED}")
            );
        }

        #[test]
        fn redacts_base64_standard_unpadded() {
            assert_eq!(
                s(&["secret>?"]).scrub("v c2VjcmV0Pj8 "),
                format!("v {REDACTED} ")
            );
        }

        #[test]
        fn redacts_base64_url_safe_unpadded() {
            assert_eq!(
                s(&["secret>?"]).scrub("v c2VjcmV0Pj8,"),
                format!("v {REDACTED},")
            );
            assert_eq!(s(&["ab?>"]).scrub("v YWI_Pg "), format!("v {REDACTED} "));
        }

        #[test]
        fn redacts_base64_url_safe_padded() {
            assert_eq!(s(&["ab?>"]).scrub("v YWI_Pg=="), format!("v {REDACTED}"));
        }

        #[test]
        fn redacts_learned_secret() {
            let sc = s(&[]);
            sc.learn("serverpw99");
            assert_eq!(sc.scrub("pw serverpw99"), format!("pw {REDACTED}"));
        }

        #[test]
        fn skips_short_and_masked_values() {
            let sc = s(&["xyz", "*****"]);
            sc.learn("abc");
            sc.learn("********");
            assert_eq!(sc.scrub("abc xyz ***** ********"), "abc xyz ***** ********");
        }

        #[test]
        fn poisoned_lock_still_redacts() {
            let sc = std::sync::Arc::new(s(&["poisonpw1"]));
            let c = std::sync::Arc::clone(&sc);
            assert!(
                std::thread::spawn(move || {
                    let _g = c.learned.write().unwrap();
                    panic!("poison");
                })
                .join()
                .is_err()
            );
            assert!(sc.learned.is_poisoned());
            sc.learn("learnedpw2");
            assert_eq!(
                sc.scrub("poisonpw1 learnedpw2"),
                format!("{REDACTED} {REDACTED}")
            );
        }

        #[test]
        fn excerpt_secret_straddling_cut_leaves_no_fragment() {
            let secret = "ZQXJVKWPLMNBTRGH";
            let body = format!("{}{secret}tail", "é".repeat(EXCERPT_CHARS - 5));
            let out = excerpt(&body, &s(&[secret]));
            assert_eq!(out.chars().count(), EXCERPT_CHARS);
            for w in secret.as_bytes().windows(3) {
                assert!(!out.contains(std::str::from_utf8(w).unwrap()), "{out}");
            }
        }

        #[test]
        fn excerpt_trims_short_multibyte_body() {
            assert_eq!(excerpt("  \n ééé ü \t", &s(&[])), "ééé ü");
        }

        #[test]
        fn excerpt_caps_multi_megabyte_body() {
            let body = "é".repeat(3 * 1024 * 1024);
            let out = excerpt(&body, &s(&["notpresent"]));
            assert_eq!(out.chars().count(), EXCERPT_CHARS);
        }

        #[test]
        fn applies_pattern_scrub() {
            let out = s(&[]).scrub(r#"{"password":"opensesame42"}"#);
            assert!(!out.contains("opensesame42"), "{out}");
        }

        #[test]
        fn debug_hides_secrets() {
            let sc = s(&["topsecretvalue"]);
            sc.learn("learnedsecret");
            let dbg = format!("{sc:?}");
            assert!(
                !dbg.contains("topsecretvalue") && !dbg.contains("learnedsecret"),
                "{dbg}"
            );
        }
    }

    #[test]
    fn redact_values_replaces_every_occurrence_and_skips_empty() {
        assert_eq!(
            redact_values("bad hunter2 then hunter2", &["hunter2", ""]),
            format!("bad {REDACTED} then {REDACTED}")
        );
        assert_eq!(redact_values("clean", &[]), "clean");
    }

    #[test]
    fn sensitive_keys_ignore_case_and_separators() {
        for k in [
            "value",
            "token",
            "api_key",
            "apiKey",
            "API-KEY",
            "password",
            "db_password",
            "clientSecret",
            "refresh_token",
            "passphrase",
            "private_key",
            "credential",
            "credValue",
            "key",
            "PLEX_CLAIM",
            "plex_claim_token",
            "DBPASS",
            "requirepass",
            "MYSQL_ROOT_PASSWORD",
            "x-auth",
            "AUTH",
            "auth",
            "authorization",
        ] {
            assert!(is_sensitive_key(k), "{k} must be treated as sensitive");
        }
    }

    #[test]
    fn identifier_names_are_not_redacted() {
        for k in [
            "credKey",
            "dataKey",
            "admin_pubkey",
            "keyboard",
            "name",
            "path",
            "backend",
            "dataValue",
            "monkey",
            "hasKey",
            "claims",
            "author",
            "authors",
            "bypass",
            "passed",
            "compass",
            "port",
            "no-auth",
            "disable-auth",
            "disabled_auth",
            "without-password",
            "skip-password",
            "enable-auth",
            "enabled_auth",
            "allow-token",
            "use-api-key",
        ] {
            assert!(!is_sensitive_key(k), "{k} must stay visible");
        }
    }

    #[test]
    fn one_vocabulary_covers_env_style_names() {
        for name in [
            "GITHUB_TOKEN",
            "client_secret",
            "DB_PASSWORD",
            "MYSQL_PASSWD",
            "PGPWD",
            "ADMIN_PW",
            "DB_PASS",
            "api_key",
            "PASS",
            "AWS_CREDS",
            "Passphrase",
            "basicauth.users",
            "JWT",
            "PASSWORD_SALT",
            "cookie",
            "HMAC",
        ] {
            assert!(is_sensitive_key(name), "{name}");
        }
        for name in ["TZ", "PUID", "HOME", "PATH", "hostname", "image"] {
            assert!(!is_sensitive_key(name), "{name}");
        }
    }

    #[test]
    fn redacts_nested_objects_and_arrays_but_keeps_keys() {
        let input = json!({
            "name": "canary.probe",
            "value": "CANARY-VALUE-12345",
            "nested": { "deep": { "apiKey": "CANARY-VALUE-12345" } },
            "list": [
                { "password": "CANARY-VALUE-12345" },
                [ { "refresh_token": "CANARY-VALUE-12345" } ]
            ]
        });
        let out = redact_json(input);
        let text = serde_json::to_string(&out).unwrap();
        assert!(
            !text.contains("CANARY-VALUE-12345"),
            "secret survived redaction: {text}"
        );
        assert_eq!(out["value"], REDACTED);
        assert_eq!(out["nested"]["deep"]["apiKey"], REDACTED);
        assert_eq!(out["list"][0]["password"], REDACTED);
        assert_eq!(out["list"][1][0]["refresh_token"], REDACTED);
        assert_eq!(out["name"], "canary.probe");
    }

    #[test]
    fn non_sensitive_values_of_every_shape_are_untouched() {
        let input = json!({
            "name": "ct/107",
            "count": 42,
            "enabled": true,
            "paths": ["/config", "/data"],
            "detail": null,
        });
        let out = redact_json(input.clone());
        assert_eq!(out, input, "over-redaction destroyed a usable plan");
    }

    #[test]
    fn text_scrub_catches_every_separator_spelling() {
        for key in [
            "api_key",
            "apikey",
            "api-key",
            "apiKey",
            "access_token",
            "refresh_token",
            "token_secret",
            "private_key",
            "client_secret",
        ] {
            let line = format!(r#"{{"{key}":"CANARY"}}"#);
            let out = scrub_line(&line);
            assert!(!out.contains("CANARY"), "{key} not scrubbed: {out}");
            assert!(
                is_sensitive_key(key),
                "{key} scrubbed in text but not structurally"
            );
        }
    }

    #[test]
    fn secret_values_are_uris_with_userinfo_or_token_paths() {
        for v in [
            "/run/secrets/db",
            "/var/run/secrets/kubernetes.io/token",
            "postgres://app:hunter2@db:5432/app",
            "https://u:p@host/path?x=1",
            "https://ghp_abc@github.com/o/r.git",
            "https://discord.com/api/webhooks/1234/abcDEF",
            "https://hooks.slack.com/services/T000/B000/XXXX",
            "https://ntfy.sh/alerts",
            "https://ntfy.example/alerts_9f8e7d6c5b4a3a2b",
            "https://example/hook?token=abc",
        ] {
            assert!(is_secret_value(v), "{v}");
        }
        for v in [
            "https://host/a@b",
            "/home/app",
            "redis://cache:6379",
            "https://example/api/v1/items",
            "plain words with https://u:p@host inside",
            "https://example/hook?page=2",
            "/etc/pam.d/common-password",
            "/usr/share/keyrings/debian-archive-keyring.gpg",
            "/home/u/.ssh/authorized_keys",
        ] {
            assert!(!is_secret_value(v), "{v}");
        }
    }

    #[test]
    fn results_redact_secret_keys_and_values_but_keep_structure() {
        let out = redact_result(json!({
            "name": "plex",
            "apiKey": "CANARY",
            "nested": [{ "url": "https://u:CANARY@h/x" }, { "dbPassword": "CANARY" }],
            "sessionToken": null,
            "count": 3,
        }));
        let text = serde_json::to_string(&out).unwrap();
        assert!(!text.contains("CANARY"), "{text}");
        assert_eq!(out["name"], "plex");
        assert_eq!(out["apiKey"], REDACTED);
        assert_eq!(out["nested"][0]["url"], REDACTED);
        assert!(out["sessionToken"].is_null());
        assert_eq!(out["count"], 3);
    }

    #[test]
    fn results_replace_only_strings_under_secret_keys() {
        let out = redact_result(json!({
            "tokenCount": 3,
            "secretReady": true,
            "passwords": { "primary": "CANARY", "rotations": 4, "flags": [true, "CANARY"] },
            "credentials": ["CANARY", { "id": "CANARY" }],
        }));
        let text = serde_json::to_string(&out).unwrap();
        assert!(!text.contains("CANARY"), "{text}");
        assert_eq!(out["tokenCount"], 3);
        assert_eq!(out["secretReady"], true);
        assert_eq!(out["passwords"]["primary"], REDACTED);
        assert_eq!(out["passwords"]["rotations"], 4);
        assert_eq!(out["passwords"]["flags"][0], true);
        assert_eq!(out["passwords"]["flags"][1], REDACTED);
        assert!(out["credentials"].is_array());
        assert_eq!(out["credentials"][1]["id"], REDACTED);
    }

    #[test]
    fn mesh_topology_shaped_result_round_trips() {
        #[derive::orca_struct(no_schema, no_clone, partial_eq, rename_all = "camelCase")]
        struct Node {
            id: String,
            claims: Vec<String>,
            has_key: bool,
            author: String,
            authors: Vec<String>,
            bypass: String,
            passed: bool,
            peers: u32,
            api_key: String,
        }

        #[derive::orca_struct(no_schema, verbatim, no_clone, partial_eq)]
        struct Topology {
            nodes: Vec<Node>,
        }

        let redacted = redact_result(json!({
            "nodes": [{
                "id": "0a4f6c2e",
                "claims": ["role:admin", "plugin:media"],
                "hasKey": true,
                "author": "scott",
                "authors": ["scott", "orca"],
                "bypass": "none",
                "passed": true,
                "peers": 3,
                "apiKey": "CANARY",
            }]
        }));
        let topology: Topology = serde_json::from_value(redacted).unwrap();
        let node = &topology.nodes[0];
        assert_eq!(node.claims, ["role:admin", "plugin:media"]);
        assert!(node.has_key && node.passed);
        assert_eq!(
            (node.author.as_str(), node.bypass.as_str()),
            ("scott", "none")
        );
        assert_eq!(node.authors, ["scott", "orca"]);
        assert_eq!(node.peers, 3);
        assert_eq!(node.api_key, REDACTED);
    }

    #[test]
    fn multi_line_text_is_scrubbed_but_keeps_its_shape() {
        let text = "ID=debian\nDB_PASSWORD=hunter2 PUID=1000\nconnect to postgres://app:pw@db:5432/x now\nAuthorization: Bearer abc.def\nrun --token tok123 --port 80\n(see \"https://hooks.slack.com/services/T0/B0/XX\")\nVersion: 3.0.15\n";
        let out = redact_text(text);
        for leak in ["hunter2", "pw@", "abc.def", "tok123", "T0/B0"] {
            assert!(!out.contains(leak), "{leak} in {out}");
        }
        for kept in [
            "ID=debian",
            "PUID=1000",
            "--port 80",
            "Version: 3.0.15",
            "connect to",
            "now",
            "@db:5432/x",
        ] {
            assert!(out.contains(kept), "{kept} missing in {out}");
        }
        assert!(out.contains("DB_PASSWORD=***"), "{out}");
        assert!(out.contains("Authorization: ***"), "{out}");
        assert!(out.contains("postgres://***@db"), "{out}");
        assert_eq!(out.lines().count(), text.lines().count());
    }

    #[test]
    fn results_scrub_secrets_inside_strings() {
        let out = redact_result(json!({
            "stdout": "a\nAPI_KEY=k1\nhttps://u:CANARY@h/x\n",
            "plain": "Package: openssl\nVersion: 3.0.15\n",
        }));
        let text = serde_json::to_string(&out).unwrap();
        assert!(!text.contains("k1") && !text.contains("CANARY"), "{text}");
        assert_eq!(out["plain"], "Package: openssl\nVersion: 3.0.15\n");
    }

    #[test]
    fn text_scrub_shares_the_structured_key_list() {
        let line = r#"{"event":"x","clientSecret":"CANARY","dataValue":"keepme"}"#;
        let out = scrub_line(line);
        assert!(!out.contains("CANARY"), "{out}");
        assert!(out.contains("keepme"), "control field was redacted: {out}");
    }

    mod text_rules {
        use super::*;

        fn assert_scrubbed(input: &str, leak: &str) -> String {
            let out = redact_text(input);
            assert!(!out.contains(leak), "{leak} survived in {out}");
            out
        }

        #[test]
        fn quoted_key_json_pairs() {
            let out = assert_scrubbed(r#"{"password": "hunter2","api_key":"x1y2"}"#, "hunter2");
            assert!(!out.contains("x1y2"), "{out}");
            assert_eq!(out, r#"{"password": "***","api_key":"***"}"#);
        }

        #[test]
        fn json_pair_values_with_escaped_quotes() {
            let out = assert_scrubbed(r#"{"token":"ab\"cd","n":1}"#, "cd");
            assert_eq!(out, r#"{"token":"***","n":1}"#);
        }

        #[test]
        fn percent_encoded_ampersand_terminates_the_value() {
            let out = assert_scrubbed("token=ab%2Fcd%3Def%26next=1", "cd");
            assert!(!out.contains("ef"), "{out}");
            assert!(out.contains("%26next=1"), "{out}");
        }

        #[test]
        fn a_bare_percent_that_is_not_an_encoded_ampersand_does_not_truncate_the_value() {
            for (line, leak) in [
                ("password=P@ss%word!", "word!"),
                ("token=50%offcoupon", "offcoupon"),
                ("token=abc%z", "z"),
                ("token=abc%2z", "2z"),
            ] {
                let out = assert_scrubbed(line, leak);
                assert!(!out.contains('%'), "{out}");
            }
        }

        #[test]
        fn key_equals_value_with_spaces() {
            let out = assert_scrubbed("password = hunter2\nname = web", "hunter2");
            assert_eq!(out, "password = ***\nname = web");
        }

        #[test]
        fn exported_quoted_values_with_spaces() {
            let out = assert_scrubbed("export TOKEN='abc def'\nexport HOME=/root", "abc def");
            assert_eq!(out, "export TOKEN=***\nexport HOME=/root");
            let out = assert_scrubbed(r#"DB_SECRET="two words""#, "two words");
            assert_eq!(out, "DB_SECRET=***");
        }

        #[test]
        fn authorization_equals_bearer() {
            let out = assert_scrubbed("Authorization=Bearer abc.def trailing", "abc.def");
            assert!(!out.contains("Bearer"), "{out}");
            assert!(out.ends_with("trailing"), "{out}");
        }

        #[test]
        fn key_colon_value() {
            let out = assert_scrubbed("password: hunter2 next", "hunter2");
            assert_eq!(out, "password: *** next");
        }

        #[test]
        fn pem_blocks_across_lines() {
            let text = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\nabcdef==\n-----END RSA PRIVATE KEY-----\nafter\n";
            let out = assert_scrubbed(text, "MIIEow");
            assert!(!out.contains("abcdef=="), "{out}");
            assert!(
                out.starts_with("before\n") && out.ends_with("\nafter\n"),
                "{out}"
            );
            assert_eq!(out.lines().count(), text.lines().count());
        }

        #[test]
        fn pem_block_on_one_line_and_certificates_untouched() {
            let out = assert_scrubbed(
                r#"{"k":"-----BEGIN PRIVATE KEY-----\nMIIEvQIBADAN\n-----END PRIVATE KEY-----","n":1}"#,
                "MIIEvQ",
            );
            assert!(out.ends_with(r#"","n":1}"#), "{out}");
            let cert = "-----BEGIN CERTIFICATE-----\nMIIDdzCC\n-----END CERTIFICATE-----\n";
            assert_eq!(redact_text(cert), cert);
        }

        #[test]
        fn well_known_token_shapes() {
            for token in [
                "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
                "github_pat_11ABCDEFG0abcdefghijkl_mnopqrstuvwxyz",
                "sk-proj-abcdefghijklmnopqrstuvwx",
                "AKIAABCDEFGHIJKLMNOP",
                "xoxb-1234567890-abcdefghij",
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijk",
            ] {
                let out = assert_scrubbed(&format!("saw {token} in output"), token);
                assert_eq!(out, "saw *** in output");
            }
            assert_eq!(
                redact_text("task-abcdefghijklmnopqrstuvwx"),
                "task-abcdefghijklmnopqrstuvwx"
            );
        }

        #[test]
        fn userinfo_without_scheme() {
            let out = assert_scrubbed("clone user:s3cr3t@git.example.com/repo now", "s3cr3t");
            assert_eq!(out, "clone ***@git.example.com/repo now");
            assert_eq!(redact_text("mail bob@example.com"), "mail bob@example.com");
        }

        #[test]
        fn json_embedded_name_value_pairs() {
            let out = assert_scrubbed(r#"["DB_PASSWORD=hunter2","TZ=UTC"]"#, "hunter2");
            assert_eq!(out, r#"["DB_PASSWORD=***","TZ=UTC"]"#);
        }

        #[test]
        fn redacts_only_the_matched_span_so_json_stays_valid() {
            let out = assert_scrubbed(r#"{"a":"b","url":"https://u:p@h/x"}"#, "u:p");
            #[expect(
                clippy::disallowed_types,
                reason = "redacts arbitrary JSON of any shape"
            )]
            let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(parsed["a"], "b");
            assert_eq!(parsed["url"], "https://***@h/x");
        }

        #[test]
        fn flags_do_not_swallow_the_next_flag() {
            assert_eq!(redact_text("--no-auth --port 80"), "--no-auth --port 80");
            assert_eq!(redact_text("--auth --port 80"), "--auth --port 80");
            assert_eq!(
                redact_text("run --token tok123 --port 80"),
                "run --token *** --port 80"
            );
            assert_eq!(
                redact_text("--api-key=k9 --port 80"),
                "--api-key=*** --port 80"
            );
        }

        #[test]
        fn secret_looking_paths_are_not_redacted_in_text_or_results() {
            for path in [
                "/etc/pam.d/common-password",
                "/usr/share/keyrings/debian-archive-keyring.gpg",
                "/home/u/.ssh/authorized_keys",
            ] {
                assert_eq!(redact_text(path), path);
            }
            let out = redact_result(json!({
                "files": ["/etc/pam.d/common-password", "/home/u/.ssh/authorized_keys"],
                "mount": "/run/secrets/db",
            }));
            assert_eq!(out["files"][0], "/etc/pam.d/common-password");
            assert_eq!(out["files"][1], "/home/u/.ssh/authorized_keys");
            assert_eq!(out["mount"], REDACTED);
        }

        #[test]
        fn clean_lines_stay_borrowed() {
            assert!(matches!(
                scrub_line(r#"{"event":"tick","count":42} a=b version: 3"#),
                Cow::Borrowed(_)
            ));
        }

        #[test]
        fn unicode_whitespace_still_separates_secrets() {
            assert_scrubbed("Authorization:\u{a0}Bearer CANARY123", "CANARY123");
            assert_scrubbed("x\u{3000}API_TOKEN=CANARY123", "CANARY123");
        }

        #[test]
        fn token_after_non_ascii_letter_is_scrubbed() {
            assert_scrubbed(
                "\u{e9}ghp_abcdefghijklmnopqrstuvwxyz0123",
                "abcdefghijklmnop",
            );
        }

        #[test]
        fn unicode_case_folds_still_match_keys() {
            assert_scrubbed("x-api-\u{212A}ey: CANARYK1", "CANARYK1");
            assert_scrubbed("x-auth-to\u{212A}en=CANARYK2", "CANARYK2");
        }

        #[test]
        fn unicode_case_folds_stay_inside_secrets() {
            assert_scrubbed("Authorization: Bearer CANARY\u{17F}TAIL3", "TAIL3");
            assert_scrubbed("x-api-key: CANARY\u{212A}TAIL4", "TAIL4");
        }
    }
}

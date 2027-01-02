use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::ops::{Bound, RangeBounds};
use std::sync::{Mutex, OnceLock};

pub use schemars::Schema;
use serde::Serialize;

#[orca_macros::object(serialize_only, no_schema, eq, verbatim)]
pub struct Invalid {
    pub path: Vec<String>,
    pub message: Cow<'static, str>,
}

impl Invalid {
    #[must_use]
    pub fn new(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            path: Vec::new(),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn at(mut self, field: &str) -> Self {
        self.path.insert(0, field.to_owned());
        self
    }

    #[must_use]
    pub fn field_path(&self) -> String {
        self.path.join(".")
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.field_path(), self.message)
        }
    }
}

impl std::error::Error for Invalid {}

fn fail(ok: bool, message: impl FnOnce() -> String) -> Result<(), Invalid> {
    if ok {
        Ok(())
    } else {
        Err(Invalid::new(message()))
    }
}

pub trait Rule<T: ?Sized> {
    fn check(&self, value: &T) -> Result<(), Invalid>;

    fn schema(&self, _schema: &mut Schema) {}

    fn sql(&self, _column: &str) -> Option<String> {
        None
    }
}

pub trait Chain: Sized {
    fn and<B>(self, other: B) -> And<Self, B> {
        And(self, other)
    }

    fn or<B>(self, other: B) -> Or<Self, B> {
        Or(self, other)
    }

    fn not(self) -> Not<Self> {
        Not(self)
    }

    fn when<P>(self, applies: P) -> When<Self, P> {
        When(self, applies)
    }

    fn message(self, message: &'static str) -> WithMessage<Self> {
        WithMessage(self, message)
    }
}

macro_rules! chains {
    ($($ty:ident $(<$($p:ident),*>)?),* $(,)?) => {
        $(impl $(<$($p),*>)? Chain for $ty $(<$($p),*>)? {})*
    };
}

chains!(
    And<A, B>, Or<A, B>, Not<A>, When<A, P>, WithMessage<A>, Range<B>, Len<B>, NonEmpty, Matches,
    OneOf, NotIn, Email, Url, Host, Cidr, Mac, Duration, Cron, Semver, Port,
);

#[derive(Debug, Clone, Copy)]
pub struct And<A, B>(A, B);
#[derive(Debug, Clone, Copy)]
pub struct Or<A, B>(A, B);
#[derive(Debug, Clone, Copy)]
pub struct Not<A>(A);
#[derive(Debug, Clone, Copy)]
pub struct When<A, P>(A, P);
#[derive(Debug, Clone, Copy)]
pub struct WithMessage<A>(A, &'static str);

impl<T: ?Sized, A: Rule<T>, B: Rule<T>> Rule<T> for And<A, B> {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        self.0.check(value)?;
        self.1.check(value)
    }

    fn schema(&self, schema: &mut Schema) {
        self.0.schema(schema);
        self.1.schema(schema);
    }

    fn sql(&self, column: &str) -> Option<String> {
        match (self.0.sql(column), self.1.sql(column)) {
            (Some(a), Some(b)) => Some(format!("({a}) AND ({b})")),
            (one, None) | (None, one) => one,
        }
    }
}

impl<T: ?Sized, A: Rule<T>, B: Rule<T>> Rule<T> for Or<A, B> {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        self.0.check(value).or_else(|first| {
            self.1
                .check(value)
                .map_err(|second| Invalid::new(format!("{} or {}", first.message, second.message)))
        })
    }

    fn schema(&self, schema: &mut Schema) {
        let mut a = Schema::default();
        let mut b = Schema::default();
        self.0.schema(&mut a);
        self.1.schema(&mut b);
        put(schema, "anyOf", [a, b]);
    }

    fn sql(&self, column: &str) -> Option<String> {
        Some(format!(
            "({}) OR ({})",
            self.0.sql(column)?,
            self.1.sql(column)?
        ))
    }
}

impl<T: ?Sized, A: Rule<T>> Rule<T> for Not<A> {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        let mut probe = Schema::default();
        self.0.schema(&mut probe);
        fail(self.0.check(value).is_err(), || {
            format!("must not match {}", serde_json::json!(probe))
        })
    }

    fn schema(&self, schema: &mut Schema) {
        let mut inner = Schema::default();
        self.0.schema(&mut inner);
        put(schema, "not", inner);
    }

    fn sql(&self, column: &str) -> Option<String> {
        Some(format!("NOT ({})", self.0.sql(column)?))
    }
}

impl<T: ?Sized, A: Rule<T>, P: Fn(&T) -> bool> Rule<T> for When<A, P> {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        if (self.1)(value) {
            self.0.check(value)
        } else {
            Ok(())
        }
    }
}

impl<T: ?Sized, A: Rule<T>> Rule<T> for WithMessage<A> {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        self.0.check(value).map_err(|e| Invalid {
            path: e.path,
            message: Cow::Borrowed(self.1),
        })
    }

    fn schema(&self, schema: &mut Schema) {
        self.0.schema(schema);
    }

    fn sql(&self, column: &str) -> Option<String> {
        self.0.sql(column)
    }
}

pub trait Measured {
    fn measure(&self) -> usize;
}

impl Measured for str {
    fn measure(&self) -> usize {
        self.chars().count()
    }
}

impl Measured for String {
    fn measure(&self) -> usize {
        self.as_str().measure()
    }
}

impl<T> Measured for [T] {
    fn measure(&self) -> usize {
        self.len()
    }
}

impl<T> Measured for Vec<T> {
    fn measure(&self) -> usize {
        self.len()
    }
}

fn bounds<N: Copy>(range: &impl RangeBounds<N>) -> (Option<N>, Option<N>, bool) {
    let low = match range.start_bound() {
        Bound::Included(n) | Bound::Excluded(n) => Some(*n),
        Bound::Unbounded => None,
    };
    let (high, exclusive) = match range.end_bound() {
        Bound::Included(n) => (Some(*n), false),
        Bound::Excluded(n) => (Some(*n), true),
        Bound::Unbounded => (None, false),
    };
    (low, high, exclusive)
}

fn put<N: Serialize>(schema: &mut Schema, key: &str, n: N) {
    schema.insert(key.to_owned(), serde_json::to_value(n).unwrap_or_default());
}

#[derive(Debug, Clone, Copy)]
pub struct Range<B>(pub B);

impl<N, B> Rule<N> for Range<B>
where
    N: PartialOrd + Copy + fmt::Display + Serialize,
    B: RangeBounds<N>,
{
    fn check(&self, value: &N) -> Result<(), Invalid> {
        fail(self.0.contains(value), || {
            let (low, high, exclusive) = bounds(&self.0);
            let low = low.map_or_else(|| "..".to_owned(), |n| n.to_string());
            let high = high.map_or_else(String::new, |n| n.to_string());
            let dots = if exclusive { ".." } else { "..=" };
            format!("must be in {low}{dots}{high}")
        })
    }

    fn schema(&self, schema: &mut Schema) {
        let (low, high, exclusive) = bounds(&self.0);
        if let Some(low) = low {
            put(schema, "minimum", low);
        }
        if let Some(high) = high {
            let key = if exclusive {
                "exclusiveMaximum"
            } else {
                "maximum"
            };
            put(schema, key, high);
        }
    }

    fn sql(&self, column: &str) -> Option<String> {
        let (low, high, exclusive) = bounds(&self.0);
        let mut parts = Vec::new();
        if let Some(low) = low {
            parts.push(format!("{column} >= {low}"));
        }
        if let Some(high) = high {
            let op = if exclusive { "<" } else { "<=" };
            parts.push(format!("{column} {op} {high}"));
        }
        (!parts.is_empty()).then(|| parts.join(" AND "))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Len<B>(pub B);

impl<T, B> Rule<T> for Len<B>
where
    T: Measured + ?Sized,
    B: RangeBounds<usize>,
{
    fn check(&self, value: &T) -> Result<(), Invalid> {
        let n = value.measure();
        fail(self.0.contains(&n), || {
            let (low, high, exclusive) = bounds(&self.0);
            let high = high.map(|h| if exclusive { h.saturating_sub(1) } else { h });
            match (low, high) {
                (Some(l), Some(h)) => format!("length must be {l} to {h}, got {n}"),
                (Some(l), None) => format!("length must be at least {l}, got {n}"),
                (None, Some(h)) => format!("length must be at most {h}, got {n}"),
                (None, None) => format!("length {n} is out of range"),
            }
        })
    }

    fn schema(&self, schema: &mut Schema) {
        let (low, high, exclusive) = bounds(&self.0);
        let high = high.map(|h| if exclusive { h.saturating_sub(1) } else { h });
        let array = schema.get("type").and_then(|v| v.as_str()) == Some("array");
        let (min, max) = if array {
            ("minItems", "maxItems")
        } else {
            ("minLength", "maxLength")
        };
        if let Some(low) = low {
            put(schema, min, low);
        }
        if let Some(high) = high {
            put(schema, max, high);
        }
    }

    fn sql(&self, column: &str) -> Option<String> {
        let (low, high, exclusive) = bounds(&self.0);
        let high = high.map(|h| if exclusive { h.saturating_sub(1) } else { h });
        let mut parts = Vec::new();
        if let Some(low) = low {
            parts.push(format!("length({column}) >= {low}"));
        }
        if let Some(high) = high {
            parts.push(format!("length({column}) <= {high}"));
        }
        (!parts.is_empty()).then(|| parts.join(" AND "))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NonEmpty;

impl<T: Measured + ?Sized> Rule<T> for NonEmpty {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        fail(value.measure() > 0, || "must not be empty".to_owned())
    }

    fn schema(&self, schema: &mut Schema) {
        let array = schema.get("type").and_then(|v| v.as_str()) == Some("array");
        let key = if array { "minItems" } else { "minLength" };
        put(schema, key, 1);
    }

    fn sql(&self, column: &str) -> Option<String> {
        Some(format!("{column} <> ''"))
    }
}

fn compiled(pattern: &'static str) -> Result<regex_lite::Regex, Invalid> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, regex_lite::Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let known = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(pattern)
        .cloned();
    if let Some(re) = known {
        return Ok(re);
    }
    let re = regex_lite::Regex::new(pattern)
        .map_err(|e| Invalid::new(format!("invalid pattern {pattern}: {e}")))?;
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(pattern, re.clone());
    Ok(re)
}

#[derive(Debug, Clone, Copy)]
pub struct Matches(pub &'static str);

impl<T: AsRef<str> + ?Sized> Rule<T> for Matches {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        let re = compiled(self.0)?;
        fail(re.is_match(value.as_ref()), || {
            format!("must match {}", self.0)
        })
    }

    fn schema(&self, schema: &mut Schema) {
        put(schema, "pattern", self.0);
    }
}

fn quoted(values: &[&str]) -> String {
    values
        .iter()
        .map(|v| format!("'{}'", v.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone, Copy)]
pub struct OneOf(pub &'static [&'static str]);

impl<T: AsRef<str> + ?Sized> Rule<T> for OneOf {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        fail(self.0.contains(&value.as_ref()), || {
            format!("must be one of {}", self.0.join(", "))
        })
    }

    fn schema(&self, schema: &mut Schema) {
        put(schema, "enum", self.0);
    }

    fn sql(&self, column: &str) -> Option<String> {
        Some(format!("{column} IN ({})", quoted(self.0)))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NotIn(pub &'static [&'static str]);

impl<T: AsRef<str> + ?Sized> Rule<T> for NotIn {
    fn check(&self, value: &T) -> Result<(), Invalid> {
        let value = value.as_ref();
        fail(!self.0.contains(&value), || {
            format!("`{value}` is reserved")
        })
    }

    fn schema(&self, schema: &mut Schema) {
        let mut reserved = Schema::default();
        put(&mut reserved, "enum", self.0);
        put(schema, "not", reserved);
    }

    fn sql(&self, column: &str) -> Option<String> {
        Some(format!("{column} NOT IN ({})", quoted(self.0)))
    }
}

macro_rules! format_rule {
    ($name:ident, $format:literal, $what:literal, $test:path) => {
        #[derive(Debug, Clone, Copy)]
        pub struct $name;

        impl<T: AsRef<str> + ?Sized> Rule<T> for $name {
            fn check(&self, value: &T) -> Result<(), Invalid> {
                fail($test(value.as_ref()), || {
                    concat!("must be ", $what).to_owned()
                })
            }

            fn schema(&self, schema: &mut Schema) {
                put(schema, "format", $format);
            }
        }
    };
}

format_rule!(Email, "email", "an email address", formats::email);
format_rule!(Url, "uri", "an absolute URL", formats::url);
format_rule!(Host, "hostname", "a host name", formats::host);
format_rule!(Cidr, "cidr", "a CIDR block", formats::cidr);
format_rule!(Mac, "mac", "a MAC address", formats::mac);
format_rule!(
    Duration,
    "duration",
    "a duration such as 90s or 1h30m",
    formats::duration
);
format_rule!(Cron, "cron", "a five-field cron expression", formats::cron);
format_rule!(Semver, "semver", "a semantic version", formats::semver);

#[derive(Debug, Clone, Copy)]
pub struct Port;

impl Rule<u16> for Port {
    fn check(&self, value: &u16) -> Result<(), Invalid> {
        fail(*value != 0, || "must be a port 1..=65535".to_owned())
    }

    fn schema(&self, schema: &mut Schema) {
        put(schema, "minimum", 1);
        put(schema, "maximum", 65_535);
    }

    fn sql(&self, column: &str) -> Option<String> {
        Some(format!("{column} BETWEEN 1 AND 65535"))
    }
}

#[derive(Debug)]
pub struct Before<S: ?Sized, V: ?Sized + 'static> {
    first: FieldRef<S, V>,
    second: FieldRef<S, V>,
}

impl<S: ?Sized, V: ?Sized> Before<S, V> {
    #[must_use]
    pub const fn new(first: FieldRef<S, V>, second: FieldRef<S, V>) -> Self {
        Self { first, second }
    }
}

#[derive(Debug)]
pub struct FieldRef<S: ?Sized, V: ?Sized + 'static> {
    pub name: &'static str,
    pub get: fn(&S) -> &V,
}

impl<S: ?Sized, V: ?Sized> FieldRef<S, V> {
    #[must_use]
    pub const fn new(name: &'static str, get: fn(&S) -> &V) -> Self {
        Self { name, get }
    }
}

impl<S: ?Sized, V: PartialOrd + ?Sized> Rule<S> for Before<S, V> {
    fn check(&self, value: &S) -> Result<(), Invalid> {
        let (a, b) = ((self.first.get)(value), (self.second.get)(value));
        fail(a < b, || {
            format!("{} must be before {}", self.first.name, self.second.name)
        })
        .map_err(|e| e.at(self.first.name))
    }
}

pub trait Validate {
    fn validate(&self) -> Result<(), Invalid>;

    fn rules_schema(_schema: &mut Schema)
    where
        Self: Sized,
    {
    }
}

pub fn field<T: ?Sized>(name: &str, value: &T, rule: &impl Rule<T>) -> Result<(), Invalid> {
    rule.check(value).map_err(|e| e.at(name))
}

pub fn schema_of<T: ?Sized>(rule: &impl Rule<T>) -> Schema {
    let mut schema = Schema::default();
    rule.schema(&mut schema);
    schema
}

pub fn merge_property(root: &mut Schema, field: &str, constraints: &Schema) {
    let Some(extra) = constraints.as_object().filter(|o| !o.is_empty()) else {
        return;
    };
    let Some(slot) = root
        .as_object_mut()
        .and_then(|o| o.get_mut("properties"))
        .and_then(|v| v.as_object_mut())
        .and_then(|p| p.get_mut(field))
        .and_then(|v| v.as_object_mut())
    else {
        return;
    };
    for (k, v) in extra {
        slot.insert(k.clone(), v.clone());
    }
}

pub fn merge_root(root: &mut Schema, constraints: &Schema) {
    if let (Some(slot), Some(extra)) = (root.as_object_mut(), constraints.as_object()) {
        for (k, v) in extra {
            slot.insert(k.clone(), v.clone());
        }
    }
}

#[doc(hidden)]
pub mod probe {
    #[doc(hidden)]
    #[derive(Debug)]
    pub struct ValidateProbe<'a, T: ?Sized>(pub &'a T);

    #[doc(hidden)]
    pub trait ViaValidate {
        fn nested(&self) -> Result<(), super::Invalid>;
    }

    impl<T: super::Validate + ?Sized> ViaValidate for ValidateProbe<'_, T> {
        fn nested(&self) -> Result<(), super::Invalid> {
            super::Validate::validate(self.0)
        }
    }

    #[doc(hidden)]
    pub trait ViaNothing {
        fn nested(&self) -> Result<(), super::Invalid> {
            Ok(())
        }
    }

    impl<T: ?Sized> ViaNothing for &ValidateProbe<'_, T> {}
}

mod formats {
    use std::net::IpAddr;

    pub(super) fn email(s: &str) -> bool {
        let Some((local, domain)) = s.rsplit_once('@') else {
            return false;
        };
        !local.is_empty()
            && local.len() <= 64
            && !local.chars().any(|c| c.is_whitespace() || c == '@')
            && domain.contains('.')
            && host(domain)
    }

    pub(super) fn url(s: &str) -> bool {
        let Some((scheme, rest)) = s.split_once("://") else {
            return false;
        };
        let mut chars = scheme.chars();
        let scheme_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let hostpart = authority.strip_prefix('[').map_or_else(
            || authority.split(':').next(),
            |v6| v6.split_once(']').map(|(ip, _)| ip),
        );
        scheme_ok
            && !s.chars().any(char::is_whitespace)
            && hostpart.is_some_and(|h| host(h) || h.parse::<IpAddr>().is_ok())
    }

    pub(super) fn host(s: &str) -> bool {
        let s = s.strip_suffix('.').unwrap_or(s);
        !s.is_empty()
            && s.len() <= 253
            && s.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
    }

    pub(super) fn cidr(s: &str) -> bool {
        let Some((ip, bits)) = s.split_once('/') else {
            return false;
        };
        let Ok(bits) = bits.parse::<u8>() else {
            return false;
        };
        match ip.parse::<IpAddr>() {
            Ok(IpAddr::V4(_)) => bits <= 32,
            Ok(IpAddr::V6(_)) => bits <= 128,
            Err(_) => false,
        }
    }

    pub(super) fn mac(s: &str) -> bool {
        let parts: Vec<&str> = s.split([':', '-']).collect();
        parts.len() == 6
            && parts
                .iter()
                .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
    }

    pub(super) fn duration(s: &str) -> bool {
        let mut digits = false;
        let mut any = false;
        for c in s.chars() {
            if c.is_ascii_digit() {
                digits = true;
            } else if digits && matches!(c, 'd' | 'h' | 'm' | 's') {
                digits = false;
                any = true;
            } else if c == 's' && any {
                digits = false;
            } else {
                return false;
            }
        }
        any && !digits
    }

    fn cron_field(field: &str, low: u32, high: u32) -> bool {
        field.split(',').all(|item| {
            let (range, step) = item.split_once('/').unwrap_or((item, "1"));
            let step_ok = step.parse::<u32>().is_ok_and(|n| n > 0);
            let in_range = |v: &str| v.parse::<u32>().is_ok_and(|n| (low..=high).contains(&n));
            let range_ok = range == "*"
                || range
                    .split_once('-')
                    .map_or_else(|| in_range(range), |(a, b)| in_range(a) && in_range(b));
            step_ok && range_ok
        })
    }

    pub(super) fn cron(s: &str) -> bool {
        let fields: Vec<&str> = s.split_whitespace().collect();
        let limits = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
        fields.len() == 5
            && fields
                .iter()
                .zip(limits)
                .all(|(f, (low, high))| cron_field(f, low, high))
    }

    fn numeric(part: &str) -> bool {
        !part.is_empty()
            && part.chars().all(|c| c.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    }

    pub(super) fn semver(s: &str) -> bool {
        let (core, tail) = s
            .find(['-', '+'])
            .map_or((s, None), |at| (s.get(..at).unwrap_or(s), s.get(at + 1..)));
        let tail_ok = tail.is_none_or(|tail| {
            tail.split(['.', '+', '-'])
                .all(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
        });
        let parts: Vec<&str> = core.split('.').collect();
        parts.len() == 3 && parts.iter().all(|p| numeric(p)) && tail_ok
    }
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;

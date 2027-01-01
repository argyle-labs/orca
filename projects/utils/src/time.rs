use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ::time::format_description::well_known::{Iso8601, Rfc3339};
use ::time::{Date, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

mod backoff;
#[cfg(feature = "reactor")]
mod bounded;
#[cfg(feature = "reactor")]
mod poll;
mod throttle;
pub use backoff::{Backoff, BackoffMap};
#[cfg(feature = "reactor")]
pub use bounded::{TimedOut, bounded};
#[cfg(feature = "reactor")]
pub use poll::{Deadline, Polled, Probe, poll_until};
pub use throttle::{RepeatThrottle, SharedRepeatThrottle};

#[must_use]
pub fn now_secs_since_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[must_use]
pub fn now_millis_since_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[must_use]
pub fn now_rfc3339() -> String {
    Timestamp::now().to_rfc3339()
}

#[must_use]
pub fn now() -> Timestamp {
    Timestamp::now()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct Timestamp(OffsetDateTime);

impl Default for Timestamp {
    fn default() -> Self {
        Self(OffsetDateTime::UNIX_EPOCH)
    }
}

impl Timestamp {
    #[must_use]
    pub fn now() -> Self {
        Self(OffsetDateTime::now_utc())
    }

    #[must_use]
    pub fn from_unix_nanos(nanos: i128) -> Option<Self> {
        OffsetDateTime::from_unix_timestamp_nanos(nanos)
            .ok()
            .map(Self)
    }

    #[must_use]
    pub fn to_rfc3339(&self) -> String {
        let year = year_string(self.0.year());
        format!(
            "{year}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            u8::from(self.0.month()),
            self.0.day(),
            self.0.hour(),
            self.0.minute(),
            self.0.second()
        )
    }

    pub fn parse_rfc3339(s: &str) -> Result<Self, ParseError> {
        let mut normalized = s.to_owned();
        if let Some(sep) = normalized.find(['T', 't', ' ']) {
            normalized.replace_range(sep..=sep, "T");
        }
        let seconds = seconds_field(&normalized);
        let leap_second = seconds
            .clone()
            .is_some_and(|r| normalized.get(r) == Some("60"));
        if leap_second && let Some(r) = seconds {
            normalized.replace_range(r, "59");
        }
        let parsed = parse_offset_date_time(&normalized)?.to_offset(UtcOffset::UTC);
        if leap_second {
            return parsed
                .replace_nanosecond(999_999_999)
                .map(Self)
                .map_err(|e| ParseError(e.to_string()));
        }
        Ok(Self(parsed))
    }

    pub fn parse_stored(s: &str) -> Result<Self, ParseError> {
        Self::parse_rfc3339(s).or_else(|e| Self::parse_rfc3339(&format!("{s}Z")).map_err(|_| e))
    }

    #[must_use]
    pub const fn unix_seconds(&self) -> i64 {
        self.0.unix_timestamp()
    }

    #[must_use]
    pub const fn subsec_nanos(&self) -> u32 {
        self.0.nanosecond()
    }

    #[must_use]
    pub fn unix_millis(&self) -> i64 {
        self.0.unix_timestamp() * 1_000 + i64::from(self.0.millisecond())
    }

    #[must_use]
    pub fn from_unix_seconds(secs: i64) -> Option<Self> {
        OffsetDateTime::from_unix_timestamp(secs).ok().map(Self)
    }

    #[must_use]
    pub fn at_unix_seconds(secs: i64) -> Self {
        Self::from_unix_seconds(secs).unwrap_or_else(|| {
            Self(if secs < 0 {
                min_instant()
            } else {
                max_instant()
            })
        })
    }

    #[must_use]
    pub fn from_unix_millis(millis: i64) -> Option<Self> {
        Self::from_unix_nanos(i128::from(millis) * 1_000_000)
    }

    #[must_use]
    pub fn from_unix_micros(micros: u64) -> Option<Self> {
        Self::from_unix_nanos(i128::from(micros) * 1_000)
    }

    #[must_use]
    pub fn at_unix_millis(millis: i64) -> Self {
        Self::from_unix_millis(millis)
            .unwrap_or_else(|| Self::at_unix_seconds(millis.div_euclid(1_000)))
    }

    #[must_use]
    pub fn hour_bucket(&self) -> String {
        format!("{}-{:02}", self.date(), self.0.hour())
    }

    #[must_use]
    pub fn month_bucket(&self) -> String {
        format!(
            "{}-{:02}",
            year_string(self.0.year()),
            u8::from(self.0.month())
        )
    }

    #[must_use]
    pub fn iso_week_bucket(&self) -> String {
        let (year, week, _) = self.0.to_iso_week_date();
        format!("{}-W{week:02}", year_string(year))
    }

    #[must_use]
    pub fn year_bucket(&self) -> String {
        year_string(self.0.year())
    }

    #[must_use]
    pub fn compact(&self) -> String {
        format!(
            "{}{:02}{:02}-{:02}{:02}{:02}",
            year_string(self.0.year()),
            u8::from(self.0.month()),
            self.0.day(),
            self.0.hour(),
            self.0.minute(),
            self.0.second()
        )
    }

    #[must_use]
    pub fn date(&self) -> String {
        format!(
            "{}-{:02}-{:02}",
            year_string(self.0.year()),
            u8::from(self.0.month()),
            self.0.day()
        )
    }

    #[must_use]
    pub fn plus(&self, dur: Duration) -> Self {
        Self(self.0.checked_add(signed(dur)).unwrap_or_else(max_instant))
    }

    #[must_use]
    pub fn minus(&self, dur: Duration) -> Self {
        Self(self.0.checked_sub(signed(dur)).unwrap_or_else(min_instant))
    }

    #[must_use]
    pub fn elapsed(&self) -> Duration {
        (OffsetDateTime::now_utc() - self.0)
            .try_into()
            .unwrap_or(Duration::ZERO)
    }

    #[must_use]
    pub fn elapsed_seconds(&self) -> i64 {
        (OffsetDateTime::now_utc() - self.0).whole_seconds().max(0)
    }
}

fn year_string(year: i32) -> String {
    if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+07}")
    }
}

fn seconds_field(s: &str) -> Option<std::ops::Range<usize>> {
    let time = s.find('T')? + 1;
    let bytes = s.as_bytes();
    (bytes.get(time + 2) == Some(&b':') && bytes.get(time + 5) == Some(&b':'))
        .then_some(time + 6..time + 8)
}

fn parse_offset_date_time(s: &str) -> Result<OffsetDateTime, ParseError> {
    OffsetDateTime::parse(s, &Rfc3339)
        .or_else(|e| match s.as_bytes().first() {
            Some(b'+' | b'-') if is_signed_year_rfc3339(s) => {
                OffsetDateTime::parse(s, &Iso8601::PARSING)
            }
            _ => Err(e),
        })
        .map_err(|e| ParseError(e.to_string()))
}

fn is_signed_year_rfc3339(s: &str) -> bool {
    let unsigned = s.trim_start_matches(['+', '-']);
    let rest = unsigned.trim_start_matches(|c: char| c.is_ascii_digit());
    s.len() - unsigned.len() == 1
        && unsigned.len() - rest.len() == 6
        && rest.starts_with('-')
        && OffsetDateTime::parse(&format!("2000{rest}"), &Rfc3339).is_ok()
}

pub mod whole_secs {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::Duration;

    pub fn serialize<S: Serializer>(duration: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(duration.as_secs())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        u32::deserialize(d).map(|secs| Duration::from_secs(u64::from(secs)))
    }
}

fn signed(dur: Duration) -> ::time::Duration {
    ::time::Duration::try_from(dur).unwrap_or(::time::Duration::MAX)
}

const fn max_instant() -> OffsetDateTime {
    PrimitiveDateTime::new(Date::MAX, Time::MAX).assume_utc()
}

const fn min_instant() -> OffsetDateTime {
    PrimitiveDateTime::new(Date::MIN, Time::MIDNIGHT).assume_utc()
}

#[derive(Debug, Clone)]
pub struct ParseError(String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid RFC 3339 timestamp: {}", self.0)
    }
}

impl std::error::Error for ParseError {}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_rfc3339())
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(TimestampVisitor)
    }
}

struct TimestampVisitor;

impl serde::de::Visitor<'_> for TimestampVisitor {
    type Value = Timestamp;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an RFC 3339 timestamp, or unix seconds from a peer that predates it")
    }

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Timestamp, E> {
        Timestamp::parse_rfc3339(s).map_err(E::custom)
    }

    fn visit_i64<E: serde::de::Error>(self, secs: i64) -> Result<Timestamp, E> {
        Ok(Timestamp::at_unix_seconds(secs))
    }

    fn visit_u64<E: serde::de::Error>(self, secs: u64) -> Result<Timestamp, E> {
        Ok(Timestamp::at_unix_seconds(
            i64::try_from(secs).unwrap_or(i64::MAX),
        ))
    }
}

#[cfg(feature = "sqlite")]
impl rusqlite::types::FromSql for Timestamp {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Self::parse_stored(value.as_str()?)
            .map_err(|e| rusqlite::types::FromSqlError::Other(Box::new(e)))
    }
}

#[cfg(feature = "sqlite")]
impl rusqlite::ToSql for Timestamp {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(rusqlite::types::ToSqlOutput::from(self.to_rfc3339()))
    }
}

impl schemars::JsonSchema for Timestamp {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Timestamp".into()
    }

    fn json_schema(_g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "format": "date-time",
            "description": "UTC instant as an RFC 3339 string.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_secs_since_epoch_is_recent_and_positive() {
        let now = now_secs_since_epoch();
        assert!(now > 1_704_067_200, "got {now}");
        assert!(now < 4_102_444_800, "got {now}");
    }

    #[test]
    fn now_rfc3339_parses_back() {
        let s = now_rfc3339();
        assert!(Timestamp::parse_rfc3339(&s).is_ok(), "round-trips: {s}");
    }

    #[test]
    fn stored_offsetless_value_reads_as_utc() {
        let t = Timestamp::parse_stored("2026-07-09 18:20:05").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-07-09T18:20:05Z");
        assert!(Timestamp::parse_stored("not a time").is_err());
    }

    #[test]
    fn rfc3339_round_trips() {
        let t = Timestamp::parse_rfc3339("2026-07-09T18:20:05Z").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-07-09T18:20:05Z");
        assert_eq!(t.unix_seconds(), 1_783_621_205);
    }

    #[test]
    fn serde_is_rfc3339_string() {
        let t = Timestamp::from_unix_seconds(1_783_621_205).unwrap();
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(json, "\"2026-07-09T18:20:05Z\"");
        assert_eq!(serde_json::from_str::<Timestamp>(&json).unwrap(), t);
    }

    #[test]
    fn arithmetic_and_ordering() {
        let t = Timestamp::from_unix_seconds(1000).unwrap();
        let later = t.plus(Duration::from_mins(1));
        assert_eq!(later.unix_seconds(), 1060);
        assert!(later > t);
        assert_eq!(later.minus(Duration::from_mins(1)), t);
    }

    #[test]
    fn parses_space_separator() {
        let t = Timestamp::parse_rfc3339("2026-07-09 18:20:05Z").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-07-09T18:20:05Z");
        let lower = Timestamp::parse_rfc3339("2026-07-09t18:20:05z").unwrap();
        assert_eq!(lower, t);
    }

    #[test]
    fn parses_leap_second() {
        let t = Timestamp::parse_rfc3339("2016-12-31T23:59:60Z").unwrap();
        assert_eq!(t.to_rfc3339(), "2016-12-31T23:59:59Z");
        assert!(t > Timestamp::parse_rfc3339("2016-12-31T23:59:59Z").unwrap());
    }

    #[test]
    fn leap_second_with_signed_year() {
        let t = Timestamp::parse_rfc3339("+002016-12-31T23:59:60Z").unwrap();
        assert_eq!(t, Timestamp::parse_rfc3339("2016-12-31T23:59:60Z").unwrap());
        assert_eq!(t.0.nanosecond(), 999_999_999);
    }

    #[test]
    fn fractional_leap_second_clamps_to_last_representable_nanosecond() {
        let t = Timestamp::parse_rfc3339("2016-12-31T23:59:60.5Z").unwrap();
        assert_eq!(t.to_rfc3339(), "2016-12-31T23:59:59Z");
        assert_eq!(t.0.nanosecond(), 999_999_999);
    }

    #[test]
    fn signed_fallback_rejects_non_rfc3339_iso_forms() {
        assert!(Timestamp::parse_rfc3339("+002026-W28-4T18:20:05Z").is_err());
        assert!(Timestamp::parse_rfc3339("+0020260709T182005Z").is_err());
    }

    #[test]
    fn calendar_keys_sign_out_of_range_years() {
        let t = Timestamp::parse_rfc3339("-000044-03-15T12:00:00Z").unwrap();
        assert_eq!(t.to_rfc3339(), "-000044-03-15T12:00:00Z");
        assert_eq!(t.date(), "-000044-03-15");
        assert_eq!(t.month_bucket(), "-000044-03");
        assert_eq!(t.year_bucket(), "-000044");
        assert_eq!(t.compact(), "-0000440315-120000");
        assert!(
            t.iso_week_bucket().starts_with("-000044-W"),
            "{}",
            t.iso_week_bucket()
        );
    }

    #[test]
    fn out_of_range_years_round_trip() {
        for s in ["-000044-03-15T12:00:00Z", "+010000-01-01T00:00:00Z"] {
            let t = Timestamp::parse_rfc3339(s).unwrap();
            assert_eq!(t.to_rfc3339(), s);
            assert_eq!(Timestamp::parse_rfc3339(&t.to_rfc3339()).unwrap(), t);
        }
    }

    #[test]
    fn signed_year_accepts_lowercase_and_space_separators() {
        let upper = Timestamp::parse_rfc3339("+002016-12-31T23:59:60Z").unwrap();
        assert_eq!(
            Timestamp::parse_rfc3339("+002016-12-31t23:59:60Z").unwrap(),
            upper
        );
        assert_eq!(
            Timestamp::parse_rfc3339("+002016-12-31 23:59:60Z").unwrap(),
            upper
        );
    }

    #[test]
    fn covers_chrono_range() {
        let max = 8_210_266_876_799;
        let min = -8_334_601_228_800;
        let hi = Timestamp::from_unix_seconds(max).unwrap();
        let lo = Timestamp::from_unix_seconds(min).unwrap();
        assert_eq!(hi.to_rfc3339(), "+262142-12-31T23:59:59Z");
        assert_eq!(Timestamp::parse_rfc3339(&hi.to_rfc3339()).unwrap(), hi);
        assert_eq!(lo.to_rfc3339(), "-262143-01-01T00:00:00Z");
        assert_eq!(Timestamp::parse_rfc3339(&lo.to_rfc3339()).unwrap(), lo);
    }

    #[test]
    fn plus_and_minus_saturate() {
        let t = Timestamp::from_unix_seconds(0).unwrap();
        assert!(t.plus(Duration::MAX) > t.plus(Duration::from_secs(1 << 40)));
        assert!(t.minus(Duration::MAX) < t.minus(Duration::from_secs(1 << 40)));
    }

    #[test]
    fn at_unix_seconds_saturates_out_of_range() {
        assert_eq!(Timestamp::at_unix_seconds(5).unix_seconds(), 5);
        assert!(Timestamp::at_unix_seconds(i64::MAX) > Timestamp::at_unix_seconds(1 << 40));
        assert!(Timestamp::at_unix_seconds(i64::MIN) < Timestamp::at_unix_seconds(-(1 << 40)));
        assert_eq!(Timestamp::at_unix_millis(5_000).unix_seconds(), 5);
        assert_eq!(
            Timestamp::from_unix_micros(5_000_000).map(|t| t.unix_seconds()),
            Some(5)
        );
        assert!(Timestamp::at_unix_millis(i64::MAX) > Timestamp::at_unix_millis(1 << 50));
    }

    #[test]
    fn decodes_rfc3339_and_legacy_unix_seconds() {
        let at: Timestamp = serde_json::from_str("\"2023-11-14T22:13:20Z\"").unwrap();
        let legacy: Timestamp = serde_json::from_str("1700000000").unwrap();
        assert_eq!(at, legacy);
        assert_eq!(
            serde_json::to_string(&legacy).unwrap(),
            "\"2023-11-14T22:13:20Z\""
        );
    }

    #[test]
    fn compact_is_sortable() {
        let t = Timestamp::parse_rfc3339("2026-07-09T18:20:05Z").unwrap();
        assert_eq!(t.compact(), "20260709-182005");
    }

    #[test]
    fn from_unix_millis_round_trips() {
        let ms = 1_783_621_205_123;
        let t = Timestamp::from_unix_millis(ms).unwrap();
        assert_eq!(t.unix_millis(), ms);
    }

    #[test]
    fn calendar_buckets() {
        let t = Timestamp::parse_rfc3339("2026-07-09T18:20:05Z").unwrap();
        assert_eq!(t.date(), "2026-07-09");
        assert_eq!(t.hour_bucket(), "2026-07-09-18");
        assert_eq!(t.month_bucket(), "2026-07");
        assert_eq!(t.year_bucket(), "2026");
        assert_eq!(t.iso_week_bucket(), "2026-W28");

        let u = Timestamp::parse_rfc3339("2026-07-09T09:00:00Z").unwrap();
        assert_eq!(t.date(), u.date());
        assert_ne!(t.hour_bucket(), u.hour_bucket());
    }
}

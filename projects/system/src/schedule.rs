use anyhow::{Context, Result};
use croner::Cron;
use croner::parser::{CronParser, Seconds};
use utils::time::Timestamp;

/// A parsed cron schedule. Accepts both 5-field Unix cron (`"0 3 * * *"`) and
/// the 6-field seconds form (`"0 0 3 * * *"`); a 5-field expression is treated
/// as having a `0` seconds column.
#[derive(Debug)]
pub struct Schedule(Cron);

impl Schedule {
    /// Parse a cron expression. Errors carry the offending expression's parse
    /// failure.
    pub fn parse(expr: &str) -> Result<Self> {
        CronParser::builder()
            .seconds(Seconds::Optional)
            .build()
            .parse(expr)
            .map(Schedule)
            .with_context(|| format!("invalid cron expression '{expr}'"))
    }

    /// The next firing strictly after `after`, or `None` if the schedule has no
    /// further occurrences.
    #[must_use]
    pub fn next_after(&self, after: Timestamp) -> Option<Timestamp> {
        let after = chrono::DateTime::from_timestamp(after.unix_seconds(), after.subsec_nanos())?;
        let next = self.0.find_next_occurrence(&after, false).ok()?;
        Timestamp::from_unix_nanos(
            i128::from(next.timestamp()) * 1_000_000_000
                + i128::from(next.timestamp_subsec_nanos()),
        )
    }

    /// The next firing strictly after the current instant.
    #[must_use]
    pub fn next_from_now(&self) -> Option<Timestamp> {
        self.next_after(Timestamp::now())
    }

    /// Should this schedule have fired at least once in the window
    /// `(baseline, now]`? True when the next firing after `baseline` is at or
    /// before `now`. This is the reusable "is it due?" decision — the caller
    /// supplies the baseline (typically the later of a job's last run and some
    /// cutoff) and the current instant; it owns no I/O.
    #[must_use]
    pub fn is_due(&self, baseline: Timestamp, now: Timestamp) -> bool {
        self.next_after(baseline).is_some_and(|next| next <= now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_five_field_unix_cron() {
        let s = Schedule::parse("0 * * * *").expect("5-field cron");
        assert!(s.next_from_now().is_some());
    }

    #[test]
    fn parses_six_field_seconds_cron() {
        let s = Schedule::parse("0 0 * * * *").expect("6-field cron");
        assert!(s.next_from_now().is_some());
    }

    #[test]
    fn next_after_is_strictly_in_the_future() {
        // @hourly fires at the top of each hour; the next firing after `now`
        // is strictly after `now`.
        let s = Schedule::parse("@hourly").unwrap();
        let now = Timestamp::now();
        let next = s.next_after(now).unwrap();
        assert!(next > now);
    }

    fn at(s: &str) -> Timestamp {
        Timestamp::parse_rfc3339(s).unwrap()
    }

    #[test]
    fn day_of_week_zero_is_sunday() {
        let s = Schedule::parse("0 4 * * 0").unwrap();
        assert_eq!(
            s.next_after(at("2026-12-14T00:00:00Z")),
            Some(at("2026-12-20T04:00:00Z"))
        );
    }

    #[test]
    fn day_of_week_seven_is_sunday() {
        let s = Schedule::parse("0 4 * * 7").unwrap();
        assert_eq!(
            s.next_after(at("2026-12-14T00:00:00Z")),
            Some(at("2026-12-20T04:00:00Z"))
        );
    }

    #[test]
    fn day_of_week_one_to_five_is_monday_to_friday() {
        let s = Schedule::parse("0 4 * * 1-5").unwrap();
        assert_eq!(
            s.next_after(at("2026-12-18T05:00:00Z")),
            Some(at("2026-12-21T04:00:00Z"))
        );
    }

    #[test]
    fn day_of_month_and_day_of_week_match_either() {
        let s = Schedule::parse("0 4 13 * 5").unwrap();
        assert_eq!(
            s.next_after(at("2026-12-01T00:00:00Z")),
            Some(at("2026-12-04T04:00:00Z"))
        );
        assert_eq!(
            s.next_after(at("2026-12-11T05:00:00Z")),
            Some(at("2026-12-13T04:00:00Z"))
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(Schedule::parse("not a cron").is_err());
    }

    #[test]
    fn is_due_true_when_firing_falls_in_window() {
        // Fires every minute. A baseline two minutes before `now` means at
        // least one firing lies in (baseline, now].
        let s = Schedule::parse("* * * * *").unwrap();
        let now = Timestamp::now();
        let baseline = now.minus(std::time::Duration::from_mins(2));
        assert!(s.is_due(baseline, now));
    }

    #[test]
    fn is_due_false_when_next_firing_is_future() {
        // @hourly with baseline = now: the next firing is the top of the next
        // hour, strictly after `now`, so it is not yet due.
        let s = Schedule::parse("@hourly").unwrap();
        let now = Timestamp::now();
        assert!(!s.is_due(now, now));
    }
}

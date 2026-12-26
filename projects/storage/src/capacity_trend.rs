#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub ts: i64,
    pub used: f64,
    pub total: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trend {
    Unknown,
    Stable,
    Filling,
    FillingFast,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Projection {
    pub trend: Trend,
    pub used_fraction: f64,
    pub per_day: f64,
    pub seconds_to_full: Option<f64>,
}

impl Projection {
    #[must_use]
    pub fn days_to_full(&self) -> Option<f64> {
        self.seconds_to_full.map(|s| s / 86_400.0)
    }
}

const NOISE_FLOOR_FRACTION_PER_DAY: f64 = 0.001;

fn secs_f64(secs: i64) -> f64 {
    f64::from(i32::try_from(secs).unwrap_or(if secs < 0 { i32::MIN } else { i32::MAX }))
}

#[must_use]
pub fn project(samples: &[Sample], horizon_days: f64) -> Projection {
    let unknown = |used_fraction: f64| Projection {
        trend: Trend::Unknown,
        used_fraction,
        per_day: 0.0,
        seconds_to_full: None,
    };

    let mut pts: Vec<Sample> = samples
        .iter()
        .copied()
        .filter(|s| s.total > 0.0 && s.used.is_finite() && s.total.is_finite())
        .collect();
    pts.sort_by_key(|s| s.ts);
    let (Some(&first), Some(&last)) = (pts.first(), pts.last()) else {
        return unknown(0.0);
    };
    let used_fraction = last.used / last.total;

    if pts.len() < 2 {
        return unknown(used_fraction);
    }
    let span = secs_f64(last.ts - first.ts);
    if span <= 0.0 {
        return unknown(used_fraction);
    }

    let n = f64::from(u32::try_from(pts.len()).unwrap_or(u32::MAX));
    let xs: Vec<f64> = pts.iter().map(|s| secs_f64(s.ts - first.ts)).collect();
    let mean_x = xs.iter().sum::<f64>() / n;
    let mean_y = pts.iter().map(|s| s.used).sum::<f64>() / n;
    let mut sxy = 0.0;
    let mut sxx = 0.0;
    for (x, s) in xs.iter().zip(pts.iter()) {
        sxy += (x - mean_x) * (s.used - mean_y);
        sxx += (x - mean_x) * (x - mean_x);
    }
    if sxx <= 0.0 {
        return unknown(used_fraction);
    }
    let per_second = sxy / sxx;
    let per_day = per_second * 86_400.0;

    if per_day <= last.total * NOISE_FLOOR_FRACTION_PER_DAY {
        return Projection {
            trend: Trend::Stable,
            used_fraction,
            per_day,
            seconds_to_full: None,
        };
    }

    let remaining = (last.total - last.used).max(0.0);
    let seconds_to_full = remaining / per_second;
    let trend = if seconds_to_full <= horizon_days * 86_400.0 {
        Trend::FillingFast
    } else {
        Trend::Filling
    };
    Projection {
        trend,
        used_fraction,
        per_day,
        seconds_to_full: Some(seconds_to_full),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    fn series(total: f64, used: &[f64]) -> Vec<Sample> {
        used.iter()
            .enumerate()
            .map(|(i, &u)| Sample {
                ts: i64::try_from(i).unwrap() * DAY,
                used: u,
                total,
            })
            .collect()
    }

    #[test]
    fn steady_growth_projects_a_correct_time_to_full() {
        let s = series(100.0, &[60.0, 65.0, 70.0, 75.0, 80.0]);
        let p = project(&s, 7.0);
        assert_eq!(p.trend, Trend::FillingFast);
        assert!((p.per_day - 5.0).abs() < 1e-9, "per_day was {}", p.per_day);
        let days = p.days_to_full().expect("filling => projection");
        assert!((days - 4.0).abs() < 1e-9, "days was {days}");
    }

    #[test]
    fn a_high_but_flat_filesystem_is_stable_not_an_alert() {
        let s = series(100.0, &[86.0, 86.1, 86.0, 85.9, 86.0]);
        let p = project(&s, 7.0);
        assert_eq!(p.trend, Trend::Stable);
        assert!(p.used_fraction > 0.85, "still reports the high level");
        assert_eq!(p.seconds_to_full, None, "not filling => no projection");
    }

    #[test]
    fn a_low_but_fast_filling_filesystem_is_caught() {
        let s = series(100.0, &[20.0, 30.0, 40.0, 50.0, 60.0]);
        let p = project(&s, 7.0);
        assert_eq!(p.trend, Trend::FillingFast, "40 left at 10/day = 4 days");
        assert!(
            p.used_fraction < 0.65,
            "a level check would have missed this"
        );
    }

    #[test]
    fn slow_growth_beyond_the_horizon_is_filling_not_fast() {
        let s = series(100.0, &[36.0, 37.0, 38.0, 39.0, 40.0]);
        let p = project(&s, 7.0);
        assert_eq!(p.trend, Trend::Filling);
        assert!(p.days_to_full().expect("projection") > 55.0);
    }

    #[test]
    fn draining_is_stable_and_never_projects_a_full_date() {
        let s = series(100.0, &[90.0, 80.0, 70.0, 60.0]);
        let p = project(&s, 7.0);
        assert_eq!(p.trend, Trend::Stable);
        assert!(p.per_day < 0.0, "slope must show the drain");
        assert_eq!(p.seconds_to_full, None);
    }

    #[test]
    fn a_single_reclaim_dip_does_not_flip_a_real_upward_trend() {
        let s = series(100.0, &[50.0, 55.0, 60.0, 20.0, 70.0, 75.0, 80.0]);
        let p = project(&s, 30.0);
        assert!(
            matches!(p.trend, Trend::Filling | Trend::FillingFast),
            "trend was {:?}; the dip won",
            p.trend
        );
        assert!(p.per_day > 0.0);
    }

    #[test]
    fn a_reclaim_on_the_newest_sample_does_not_erase_the_trend() {
        let mut used: Vec<f64> = (0..19).map(|i| 50.0 + f64::from(i)).collect();
        used.push(30.0);
        let s = series(100.0, &used);

        let naive_per_day = (used[19] - used[0]) / 19.0;
        assert!(naive_per_day < 0.0, "premise: the naive slope is negative");

        let p = project(&s, 7.0);
        assert!(
            p.per_day > 0.0,
            "OLS must still see the climb; got {:+.3}/day",
            p.per_day
        );
        assert_eq!(p.trend, Trend::Filling, "must not report Stable");
        assert!(p.days_to_full().is_some(), "a projection must survive");
    }

    #[test]
    fn noise_below_the_floor_is_stable() {
        let s = series(100.0, &[50.0, 50.01, 50.02, 50.03, 50.04]);
        assert_eq!(project(&s, 7.0).trend, Trend::Stable);
    }

    #[test]
    fn too_little_signal_is_unknown_not_stable() {
        assert_eq!(project(&[], 7.0).trend, Trend::Unknown);
        assert_eq!(project(&series(100.0, &[50.0]), 7.0).trend, Trend::Unknown);
        let dup = vec![
            Sample {
                ts: 5,
                used: 10.0,
                total: 100.0,
            },
            Sample {
                ts: 5,
                used: 90.0,
                total: 100.0,
            },
        ];
        assert_eq!(project(&dup, 7.0).trend, Trend::Unknown);
    }

    #[test]
    fn a_single_sample_still_reports_its_level() {
        let p = project(&series(200.0, &[150.0]), 7.0);
        assert_eq!(p.trend, Trend::Unknown);
        assert!(
            (p.used_fraction - 0.75).abs() < 1e-9,
            "level is still useful"
        );
    }

    #[test]
    fn zero_and_nonfinite_totals_are_dropped_not_propagated_as_nan() {
        let s = vec![
            Sample {
                ts: 0,
                used: 10.0,
                total: 0.0,
            },
            Sample {
                ts: DAY,
                used: 20.0,
                total: f64::NAN,
            },
            Sample {
                ts: 2 * DAY,
                used: 30.0,
                total: 100.0,
            },
            Sample {
                ts: 3 * DAY,
                used: 40.0,
                total: 100.0,
            },
        ];
        let p = project(&s, 7.0);
        assert!(p.used_fraction.is_finite(), "NaN leaked into the verdict");
        assert!(p.per_day.is_finite());
        assert_eq!(
            p.trend,
            Trend::FillingFast,
            "the two valid points still fit"
        );
    }

    #[test]
    fn samples_may_arrive_newest_first() {
        let mut s = series(100.0, &[60.0, 65.0, 70.0, 75.0, 80.0]);
        s.reverse();
        let p = project(&s, 7.0);
        assert!(
            (p.per_day - 5.0).abs() < 1e-9,
            "sign flipped on reversed input"
        );
        assert!((p.days_to_full().expect("filling") - 4.0).abs() < 1e-9);
    }

    #[test]
    fn over_full_is_reported_rather_than_clamped() {
        let s = series(100.0, &[95.0, 100.0, 105.0]);
        let p = project(&s, 7.0);
        assert!(p.used_fraction > 1.0, "got {}", p.used_fraction);
        assert_eq!(
            p.seconds_to_full,
            Some(0.0),
            "already past capacity = no time left"
        );
        assert_eq!(p.trend, Trend::FillingFast);
    }
}

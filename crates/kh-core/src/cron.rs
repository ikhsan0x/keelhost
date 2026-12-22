//! Five-field cron schedules, always in UTC.
//!
//! `minute hour day-of-month month day-of-week`, each a list of `*`, `a`,
//! `a-b`, and either of `*` and `a-b` with a `/step`. Sunday is 0 or 7. As in classic
//! cron, when both day fields are restricted a day matching either counts.

use crate::CoreError;

const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;
/// 29 February comes back after at most 8 years (around 2100).
const HORIZON_DAYS: i64 = 8 * 366;

/// Allowed values as a bit set, and whether the field began with `*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Field {
    bits: u64,
    any: bool,
}

impl Field {
    fn has(self, value: i64) -> bool {
        (0..64).contains(&value) && self.bits >> value & 1 == 1
    }

    fn parse(raw: &str, what: &str, min: u32, max: u32) -> Result<Self, CoreError> {
        let bad = || {
            CoreError::InvalidSchedule(format!(
                "{raw:?} is not a valid {what}: use *, numbers from {min} to {max}, ranges and steps"
            ))
        };
        let number = |s: &str| -> Result<u32, CoreError> {
            let ok = (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
            let n: u32 = s.parse().map_err(|_| bad())?;
            if ok && (min..=max).contains(&n) {
                Ok(n)
            } else {
                Err(bad())
            }
        };
        let mut bits = 0u64;
        for part in raw.split(',') {
            let (range, step) = match part.split_once('/') {
                Some((r, s)) => (r, Some(s)),
                None => (part, None),
            };
            let (from, to) = match (range, range.split_once('-')) {
                ("*", _) => (min, max),
                (_, Some((a, b))) => (number(a)?, number(b)?),
                // A step on a single value means nothing obvious.
                _ if step.is_some() => return Err(bad()),
                _ => (number(range)?, number(range)?),
            };
            let step = match step {
                Some(s) if s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit()) => {
                    s.parse::<usize>().map_err(|_| bad())?
                }
                Some(_) => return Err(bad()),
                None => 1,
            };
            if from > to || step == 0 {
                return Err(bad());
            }
            for n in (from..=to).step_by(step) {
                bits |= 1 << n;
            }
        }
        Ok(Self {
            bits,
            any: raw.starts_with('*'),
        })
    }
}

/// A parsed schedule. Every value of this type fires at some point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cron {
    minute: Field,
    hour: Field,
    day: Field,
    month: Field,
    weekday: Field,
}

/// `(month, day)` of a day counted from 1970-01-01 (Howard Hinnant's
/// `civil_from_days`).
fn month_and_day(days: i64) -> (i64, i64) {
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (month, day)
}

impl Cron {
    pub const MAX_LEN: usize = 128;

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        let fields: Vec<&str> = raw.split_ascii_whitespace().collect();
        let &[minute, hour, day, month, weekday] = fields.as_slice() else {
            return Err(CoreError::InvalidSchedule(
                "a schedule has five fields: minute, hour, day of month, month, day of week".into(),
            ));
        };
        if raw.len() > Self::MAX_LEN {
            return Err(CoreError::InvalidSchedule(
                "the schedule is too long".into(),
            ));
        }
        let mut weekday = Field::parse(weekday, "day of week", 0, 7)?;
        // 7 is Sunday too.
        weekday.bits |= weekday.bits >> 7 & 1;
        let cron = Self {
            minute: Field::parse(minute, "minute", 0, 59)?,
            hour: Field::parse(hour, "hour", 0, 23)?,
            day: Field::parse(day, "day of month", 1, 31)?,
            month: Field::parse(month, "month", 1, 12)?,
            weekday,
        };
        if cron.next_after(0).is_none() {
            return Err(CoreError::InvalidSchedule(
                "this date never comes, such as 30 February".into(),
            ));
        }
        Ok(cron)
    }

    fn on_day(&self, days: i64) -> bool {
        let (month, day) = month_and_day(days);
        // 1970-01-01 was a Thursday.
        let weekday = self.weekday.has((days + 4).rem_euclid(7));
        let day = self.day.has(day);
        self.month.has(month)
            && if self.day.any || self.weekday.any {
                day && weekday
            } else {
                day || weekday
            }
    }

    /// The first time after `now` (Unix seconds) that the schedule fires.
    pub fn next_after(&self, now: i64) -> Option<i64> {
        let start = now.div_euclid(MINUTE) * MINUTE + MINUTE;
        let first = start.div_euclid(DAY);
        for days in first..=first + HORIZON_DAYS {
            if !self.on_day(days) {
                continue;
            }
            let from = if days == first {
                start.rem_euclid(DAY) / MINUTE
            } else {
                0
            };
            let hit = (from..24 * 60).find(|m| self.hour.has(m / 60) && self.minute.has(m % 60));
            if let Some(m) = hit {
                return Some(days * DAY + m * MINUTE);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-21 10:07:30 UTC, a Monday.
    const NOW: i64 = 1_797_847_650;

    fn next(cron: &str) -> i64 {
        Cron::parse(cron).unwrap().next_after(NOW).unwrap()
    }

    fn at(days: i64, hour: i64, minute: i64) -> i64 {
        NOW.div_euclid(DAY) * DAY + days * DAY + hour * 3600 + minute * 60
    }

    #[test]
    fn finds_the_next_time() {
        assert_eq!(next("* * * * *"), at(0, 10, 8));
        assert_eq!(next("*/5 * * * *"), at(0, 10, 10));
        assert_eq!(next("7 10 * * *"), at(1, 10, 7), "this minute has begun");
        assert_eq!(next("0 3 * * *"), at(1, 3, 0));
        assert_eq!(next("30 9-17/4 * * *"), at(0, 13, 30));
        assert_eq!(next("0 0 1 * *"), at(11, 0, 0), "1 January");
        assert_eq!(next("0 0 * * 0"), at(6, 0, 0));
        assert_eq!(next("0 0 * * 7"), at(6, 0, 0));
        assert_eq!(next("0 0 * * 1-5"), at(1, 0, 0));
        assert_eq!(next("0 0 29 2 *"), at(435, 0, 0), "29 February 2028");
        // Exactly on time counts as done.
        let c = Cron::parse("*/5 * * * *").unwrap();
        assert_eq!(c.next_after(at(0, 10, 10)), Some(at(0, 10, 15)));
    }

    #[test]
    fn either_day_field_counts_when_both_are_set() {
        // Friday the 25th comes before the 28th.
        assert_eq!(next("0 0 28 * 5"), at(4, 0, 0));
        assert_eq!(next("0 0 24 * 0"), at(3, 0, 0));
        // `*/2` is still "any": both must match.
        assert_eq!(next("0 0 */2 * 5"), at(4, 0, 0), "Friday the 25th is odd");
    }

    #[test]
    fn refuses_what_is_not_a_schedule() {
        for bad in [
            "",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "5-1 * * * *",
            "*/0 * * * *",
            "5/10 * * * *",
            "1,,2 * * * *",
            "+5 * * * *",
            "-5 * * * *",
            "001 * * * *",
            "@daily",
            "0 0 * JAN *",
            "0 0 30 2 *",
            "0 0 31 4,6,9,11 *",
        ] {
            assert!(Cron::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Cron::parse(&format!("{} * * * *", "1,".repeat(80) + "1")).is_err());
    }

    #[test]
    fn dates() {
        assert_eq!(month_and_day(0), (1, 1));
        assert_eq!(month_and_day(59), (3, 1));
        assert_eq!(month_and_day(NOW.div_euclid(DAY)), (12, 21));
        assert_eq!(month_and_day(11_016), (2, 29), "2000-02-29");
    }
}

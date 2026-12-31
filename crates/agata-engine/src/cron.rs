//! Cron as Camunda 7.24.0 reads it (ADR-0077 point 6): six fields that begin with the
//! seconds, by the rules of Spring 5.3. Both the day of the month and the day of the week
//! have to fit.
//!
//! What the library of Camunda 7 accepts and then computes wrongly is an error here:
//! `L` or `W` in a list of days, and ranges that go down, except for days of the week.

use std::str::FromStr;

use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp};

/// A schedule that never comes in so many years is an error.
pub(crate) const HORIZON_YEARS: i16 = 50;

const MONTHS: &[&str] = &[
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const WEEKDAYS: &[&str] = &["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

/// Why a text is no cron expression. The messages have nothing of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CronError {
    #[error("cron has six fields, of which the first is for the seconds, but this has {0}")]
    Fields(usize),
    #[error("the seventh field of cron, for the year, can only be *")]
    Year,
    #[error("only @yearly, @annually, @monthly, @weekly, @daily, @midnight and @hourly are known")]
    Name,
    #[error("the {field} of cron {problem}")]
    Field {
        field: &'static str,
        problem: &'static str,
    },
    #[error("only one of the day of the month and the day of the week can be ?")]
    NoDay,
}

/// A valid cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cron {
    /// One bit for each number, as in all masks.
    seconds: u64,
    minutes: u64,
    hours: u64,
    days: Days,
    months: u64,
    weekdays: Weekdays,
    /// Whether a name has a step, which had no effect up to Camunda 7.23.
    has_step_of_name: bool,
}

/// The days of a month.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Days {
    In(u64),
    /// So many days before the last one.
    Last(i8),
    /// The last one from Monday to Friday.
    LastWorkday,
    /// The one from Monday to Friday that is nearest to this one, in the same month. A
    /// month without this day has none.
    Workday(i8),
}

/// The days of the week, with Sunday as 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Weekdays {
    every: u64,
    /// The first to the fifth one of a month.
    nth: [u64; 5],
    /// The last one of a month.
    last: u64,
    /// Whether one was written as a number, which had another meaning up to Camunda 7.23.
    has_number: bool,
    /// Whether there is an `L` alone, which was Saturday up to Camunda 7.23.
    has_last: bool,
}

impl FromStr for Cron {
    type Err = CronError;

    fn from_str(text: &str) -> Result<Self, CronError> {
        let text = match text.trim() {
            "@yearly" | "@annually" => "0 0 0 1 1 *",
            "@monthly" => "0 0 0 1 * *",
            "@weekly" => "0 0 0 * * SUN",
            "@daily" | "@midnight" => "0 0 0 * * *",
            "@hourly" => "0 0 * * * *",
            text if text.starts_with('@') => return Err(CronError::Name),
            text => text,
        };
        let fields: Vec<&str> = text.split_whitespace().collect();
        let (seconds, minutes, hours, days, months, weekdays) = match fields[..] {
            [s, m, h, d, month, w] | [s, m, h, d, month, w, "*"] => (s, m, h, d, month, w),
            [_, _, _, _, _, _, _] => return Err(CronError::Year),
            _ => return Err(CronError::Fields(fields.len())),
        };
        if days == "?" && weekdays == "?" {
            return Err(CronError::NoDay);
        }
        let of = |field| move |problem| CronError::Field { field, problem };
        Ok(Self {
            seconds: SIXTY.read(seconds).map_err(of("seconds"))?,
            minutes: SIXTY.read(minutes).map_err(of("minutes"))?,
            hours: HOURS.read(hours).map_err(of("hours"))?,
            days: Days::read(days).map_err(of("day of the month"))?,
            months: MONTH.read(months).map_err(of("month"))?,
            weekdays: Weekdays::read(weekdays).map_err(of("day of the week"))?,
            has_step_of_name: [months, weekdays]
                .iter()
                .any(|field| has_step_of_name(field)),
        })
    }
}

/// The numbers of a field.
struct Numbers {
    least: u32,
    most: u32,
    /// Names for the numbers from `least` on.
    names: &'static [&'static str],
    /// What is written instead of a wrong number.
    problem: &'static str,
}

const SIXTY: Numbers = Numbers {
    least: 0,
    most: 59,
    names: &[],
    problem: "must have numbers from 0 to 59, such as 0, */5, 10-20 or 0,30",
};
const HOURS: Numbers = Numbers {
    least: 0,
    most: 23,
    names: &[],
    problem: "must have numbers from 0 to 23, such as 9, */2, 8-18 or 8,12",
};
const DAY: Numbers = Numbers {
    least: 1,
    most: 31,
    names: &[],
    problem: "must have numbers from 1 to 31, or be L, L-3, LW, 15W or ?",
};
const MONTH: Numbers = Numbers {
    least: 1,
    most: 12,
    names: MONTHS,
    problem: "must have numbers from 1 to 12, or names such as JAN",
};
const WEEKDAY: Numbers = Numbers {
    least: 0,
    most: 7,
    names: WEEKDAYS,
    problem: "must have names such as MON or numbers from 0 to 7, also as FRIL or MON#1, or be ?",
};

const DOWN: &str = "has a range that goes down";
const ALONE: &str = "can have L and W only alone, not in a list";

impl Numbers {
    fn read(&self, text: &str) -> Result<u64, &'static str> {
        text.split(',').try_fold(0, |all, part| {
            let (from, to, step) = self.range(part)?;
            if from > to {
                return Err(DOWN);
            }
            Ok(all | mask(from, to, step))
        })
    }

    /// The first and last number of a part, and the step. A range can go down.
    fn range(&self, part: &str) -> Result<(u32, u32, u32), &'static str> {
        let (base, step) = match part.split_once('/') {
            Some((base, step)) => {
                let step = number(step).filter(|step| (1..=self.most).contains(step));
                (base, Some(step.ok_or("has a step that does not fit")?))
            }
            None => (part, None),
        };
        let one = |text| self.one(text).ok_or(self.problem);
        let (from, to) = match (base, step) {
            ("*", _) | ("", Some(_)) => (self.least, self.most),
            _ => match base.split_once('-') {
                Some((from, to)) => (one(from)?, one(to)?),
                None => {
                    let from = one(base)?;
                    (from, if step.is_some() { self.most } else { from })
                }
            },
        };
        Ok((from, to, step.unwrap_or(1)))
    }

    /// A number or a name.
    fn one(&self, text: &str) -> Option<u32> {
        let mut names = (self.least..).zip(self.names);
        let of_name = names.find(|(_, name)| name.eq_ignore_ascii_case(text));
        let number = of_name.map(|(number, _)| number).or_else(|| number(text))?;
        (self.least..=self.most).contains(&number).then_some(number)
    }
}

fn has_step_of_name(field: &str) -> bool {
    let bases = field.split(',').filter_map(|part| part.split_once('/'));
    let mut bases = bases.map(|(base, _)| base);
    bases.any(|base| base.contains(|c: char| c.is_ascii_alphabetic()))
}

/// At most three digits.
fn number(text: &str) -> Option<u32> {
    let is_number = (1..=3).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    is_number.then(|| text.parse().ok())?
}

fn mask(from: u32, to: u32, step: u32) -> u64 {
    let numbers = (from..=to).step_by(step as usize);
    numbers.fold(0, |mask, number| mask | bit(number))
}

fn bit(number: u32) -> u64 {
    1_u64.checked_shl(number).unwrap_or(0)
}

fn has(mask: u64, number: i8) -> bool {
    u32::try_from(number).is_ok_and(|number| mask & bit(number) != 0)
}

/// The first number of the mask from `from` on.
fn first(mask: u64, from: i8) -> Option<i8> {
    (from..64).find(|number| has(mask, *number))
}

impl Days {
    fn read(text: &str) -> Result<Self, &'static str> {
        let upper = text.to_ascii_uppercase();
        let day = |text| DAY.one(text).and_then(|day| i8::try_from(day).ok());
        Ok(match upper.as_str() {
            "?" => Self::In(DAY.read("*")?),
            "L" => Self::Last(0),
            "LW" => Self::LastWorkday,
            other => {
                if let Some(before) = other.strip_prefix("L-") {
                    let before = day(before).filter(|before| *before < 31);
                    Self::Last(before.ok_or(DAY.problem)?)
                } else if let Some(near) = other.strip_suffix('W').and_then(day) {
                    Self::Workday(near)
                } else if other.contains(',') && other.contains(['L', 'W']) {
                    return Err(ALONE);
                } else {
                    Self::In(DAY.read(other)?)
                }
            }
        })
    }

    fn has(self, date: Date) -> bool {
        let (day, last) = (date.day(), date.days_in_month());
        match self {
            Self::In(days) => has(days, day),
            Self::Last(before) => day == last - before,
            Self::LastWorkday => day == workday(date, last),
            Self::Workday(near) => near <= last && day == workday(date, near),
        }
    }
}

/// The day from Monday to Friday that is nearest to `near`, in the month of `date`.
fn workday(date: Date, near: i8) -> i8 {
    let last = date.days_in_month();
    // The weekday of `near`, with Sunday as 0.
    let weekday = (sunday_zero(date) + near - date.day()).rem_euclid(7);
    match weekday {
        6 if near == 1 => near + 2,
        6 => near - 1,
        0 if near == last => near - 2,
        0 => near + 1,
        _ => near,
    }
}

fn sunday_zero(date: Date) -> i8 {
    date.weekday().since(Weekday::Sunday)
}

impl Weekdays {
    fn read(text: &str) -> Result<Self, &'static str> {
        let mut all = Self::default();
        if text == "?" {
            all.every = mask(0, 6, 1);
            return Ok(all);
        }
        for part in text.split(',') {
            let part = part.to_ascii_uppercase();
            let is_numbered = |text: &str| text.starts_with(|c: char| c.is_ascii_digit());
            // The number of a step is no day.
            let base = part.split(['/', '#']).next().unwrap_or_default();
            all.has_number |= base.split('-').any(is_numbered);
            let one = |text| WEEKDAY.one(text).map(|day| bit(day % 7));
            if part == "L" {
                // A Saturday would be usual elsewhere, but Camunda 7 takes the 7.
                all.every |= bit(0);
                all.has_last = true;
            } else if let Some((day, nth)) = part.split_once('#') {
                let nth = number(nth).and_then(|nth| nth.checked_sub(1));
                let nth = nth.and_then(|nth| all.nth.get_mut(nth as usize));
                *nth.ok_or("can have only #1 to #5")? |= one(day).ok_or(WEEKDAY.problem)?;
            } else if let Some(day) = part.strip_suffix('L') {
                all.last |= one(day).ok_or(WEEKDAY.problem)?;
            } else {
                let (from, to, step) = WEEKDAY.range(&part)?;
                // Before its steps, Camunda 7 takes a 7 alone for the 0.
                let is_seven = from == 7 && part.contains('/') && !part.contains('-');
                let from = if is_seven { 0 } else { from };
                // A range can end with a Sunday.
                let to = if to == 0 && from > 0 { 7 } else { to };
                all.every |= if from <= to {
                    mask(from, to, step)
                } else if step == 1 {
                    mask(from, 7, 1) | mask(0, to, 1)
                } else {
                    return Err("has a step in a range that goes over Sunday");
                };
            }
        }
        // Sunday is 0 and 7.
        if all.every & bit(7) != 0 {
            all.every |= bit(0);
        }
        Ok(all)
    }

    fn has(self, date: Date) -> bool {
        let weekday = sunday_zero(date);
        let nth = usize::try_from((date.day() - 1) / 7).ok();
        let of_nth = nth.and_then(|nth| self.nth.get(nth)).copied();
        has(self.every, weekday)
            || has(of_nth.unwrap_or(0), weekday)
            || (has(self.last, weekday) && date.day() + 7 > date.days_in_month())
    }
}

impl Cron {
    /// Whether a day of the week is written as a number.
    pub fn has_numbered_weekday(&self) -> bool {
        self.weekdays.has_number
    }

    /// Whether a day of the week is an `L` alone.
    pub fn has_last_weekday(&self) -> bool {
        self.weekdays.has_last
    }

    /// Whether a day of the week or a month is a name with a step.
    pub fn has_step_of_name(&self) -> bool {
        self.has_step_of_name
    }

    /// The first time after `after`. `None` if there is none in [`HORIZON_YEARS`].
    ///
    /// A time that the zone skips moves forward by what is skipped. If a time comes twice,
    /// it fires both times only if the expression has every hour.
    pub fn next(&self, after: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        let second = SignedDuration::from_secs(1);
        // For a time before 1970, `as_second` rounds up.
        let whole = after.as_second() - i64::from(after.subsec_nanosecond() < 0);
        let mut from = Timestamp::from_second(whole + 1).ok()?;
        let years = Span::new().try_years(HORIZON_YEARS).ok()?;
        let last = zone.to_offset(from).to_datetime(from).date();
        let last = last.saturating_add(years);
        // Each round ends behind a change of the offset, or next to a day that fits.
        loop {
            let offset = zone.to_offset(from);
            let mut local = offset.to_datetime(from);
            let mut skipped = None;
            let change = zone.preceding(from.checked_add(second).ok()?).next();
            if let Some(change) = change.map(|change| change.timestamp()) {
                let before = zone.to_offset(change.checked_sub(second).ok()?);
                let (end, begin) = (before.to_datetime(change), offset.to_datetime(change));
                if end < begin {
                    let time = self.next_local(before.to_datetime(from), last);
                    let time = time.filter(|time| *time < begin);
                    skipped = time.and_then(|time| before.to_timestamp(time).ok());
                } else if self.hours != mask(0, 23, 1) {
                    local = local.max(end);
                }
            }
            let found = self.next_local(local, last);
            let at = found.and_then(|time| offset.to_timestamp(time).ok());
            let change = zone.following(from).next().map(|change| change.timestamp());
            match (at, change) {
                (Some(at), Some(change)) if at >= change => {
                    if skipped.is_some() {
                        return skipped;
                    }
                    // Nothing fits before that day, whatever the offset is then.
                    let near = at.checked_sub(SignedDuration::from_hours(48)).ok()?;
                    from = near.max(change);
                }
                _ => return at.into_iter().chain(skipped).min(),
            }
        }
    }

    /// The first time from `from` to the end of `last`, on a calendar without a zone.
    fn next_local(&self, from: DateTime, last: Date) -> Option<DateTime> {
        let mut date = from.date();
        let time = from.time();
        let mut least = (time.hour(), time.minute(), time.second());
        while date <= last {
            if !has(self.months, date.month()) {
                date = date.last_of_month().tomorrow().ok()?;
                least = (0, 0, 0);
                continue;
            }
            if self.days.has(date)
                && self.weekdays.has(date)
                && let Some((hour, minute, second)) = self.time(least)
            {
                return Some(date.at(hour, minute, second, 0));
            }
            date = date.tomorrow().ok()?;
            least = (0, 0, 0);
        }
        None
    }

    /// The first time of a day from this hour, minute and second on.
    fn time(&self, (hour, minute, second): (i8, i8, i8)) -> Option<(i8, i8, i8)> {
        let (minutes, seconds) = (first(self.minutes, 0)?, first(self.seconds, 0)?);
        if has(self.hours, hour) {
            if has(self.minutes, minute)
                && let Some(second) = first(self.seconds, second)
            {
                return Some((hour, minute, second));
            }
            if let Some(minute) = first(self.minutes, minute + 1) {
                return Some((hour, minute, seconds));
            }
        }
        Some((first(self.hours, hour + 1)?, minutes, seconds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How it was made is in its first lines.
    const TABLE: &str = include_str!("../tests/fixtures/cron-camunda-7.24.0.txt");

    fn cron(text: &str) -> Cron {
        text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn zone(name: &str) -> TimeZone {
        TimeZone::get(name).expect("a zone")
    }

    /// `text` is an instant, or a local time in the zone.
    fn instant(text: &str, zone: &TimeZone) -> Timestamp {
        text.parse().unwrap_or_else(|_| {
            let local: DateTime = text.parse().expect("a time");
            zone.to_timestamp(local).expect("in range")
        })
    }

    fn times(text: &str, start: &str, name: &str, count: usize) -> Vec<String> {
        let (cron, zone) = (cron(text), zone(name));
        let first = cron.next(instant(start, &zone), &zone);
        let next = |at: &Timestamp| cron.next(*at, &zone);
        let times = std::iter::successors(first, next).take(count);
        times
            .map(|at| zone.to_datetime(at).strftime("%d %H:%M").to_string())
            .collect()
    }

    #[test]
    fn it_has_the_times_of_camunda_7() {
        let (mut valid, mut refused) = (0, 0);
        for line in TABLE.lines().filter(|line| !line.starts_with('#')) {
            let parts: Vec<&str> = line.split(" | ").collect();
            let [name, start, text, expected] = parts[..] else {
                panic!("{line}");
            };
            if expected == "refused" {
                assert!(text.parse::<Cron>().is_err(), "{line}");
                refused += 1;
                continue;
            }
            let (cron, zone) = (cron(text), zone(name));
            let mut at = instant(start, &zone);
            for expected in expected.split(' ') {
                at = cron.next(at, &zone).unwrap_or_else(|| panic!("{line}"));
                let expected: Timestamp = expected.parse().expect("an instant");
                assert_eq!(at, expected, "{line}");
            }
            valid += 1;
        }
        assert!(valid > 100 && refused > 30, "{valid} {refused}");
    }

    /// Camunda 7 leaves out the day; a nightly job would be missing without a word.
    #[test]
    fn a_time_that_the_zone_skips_moves_forward() {
        let berlin = |text, count| times(text, "2026-03-29T00:30:00", "Europe/Berlin", count);
        assert_eq!(berlin("0 30 2 * * *", 2), ["29 03:30", "30 02:30"]);
        assert_eq!(berlin("0 0 2 * * *", 2), ["29 03:00", "30 02:00"]);
        // Two times that become one fire once.
        assert_eq!(berlin("0 30 2,3 * * *", 2), ["29 03:30", "30 02:30"]);
        // In their new order.
        assert_eq!(berlin("0 45 2 * * *", 2), ["29 03:45", "30 02:45"]);
        assert_eq!(
            berlin("0 0/20 1-3 * * *", 7),
            [
                "29 01:00", "29 01:20", "29 01:40", "29 03:00", "29 03:20", "29 03:40", "30 01:00"
            ]
        );
        // Midnight, on the only day that fits, and half an hour.
        assert_eq!(
            times("0 0 0 29 3 *", "2026-03-28T12:00:00", "Asia/Beirut", 2),
            ["29 01:00", "29 00:00"]
        );
        assert_eq!(
            times(
                "0 15 2 * * *",
                "2026-10-04T00:00:00",
                "Australia/Lord_Howe",
                2
            ),
            ["04 02:45", "05 02:15"]
        );
        // Right behind the change, the skipped time is still to come.
        let after = times("0 30 2 * * *", "2026-03-29T03:10:00", "Europe/Berlin", 1);
        assert_eq!(after, ["29 03:30"]);
    }

    /// Camunda 7 repeats those with several minutes or hours.
    #[test]
    fn a_time_that_comes_twice_fires_once_unless_every_hour_does() {
        let berlin = |text, count| times(text, "2026-10-25T01:30:00", "Europe/Berlin", count);
        assert_eq!(berlin("0 30 2 * * *", 2), ["25 02:30", "26 02:30"]);
        assert_eq!(
            berlin("0 0/30 2 * * *", 3),
            ["25 02:00", "25 02:30", "26 02:00"]
        );
        assert_eq!(
            berlin("0 30 2,3 * * *", 3),
            ["25 02:30", "25 03:30", "26 02:30"]
        );
        assert_eq!(
            berlin("0 0 * * * *", 3),
            ["25 02:00", "25 02:00", "25 03:00"]
        );
        // Also if the search begins between the two.
        let between = times("0 30 2 * * *", "2026-10-25T00:45:00Z", "Europe/Berlin", 1);
        assert_eq!(between, ["26 02:30"]);
    }

    #[test]
    fn a_star_can_stand_for_the_year() {
        assert_eq!(cron("0 0 9 * * MON *"), cron("0 0 9 * * MON"));
        for year in ["?", "2027", "2026-2030", "*/2"] {
            let text = format!("0 0 9 * * MON {year}");
            assert_eq!(text.parse::<Cron>(), Err(CronError::Year));
        }
    }

    /// Camunda 7 takes these and then has other times than they say, or none.
    #[test]
    fn what_camunda_7_computes_wrongly_is_refused() {
        for text in [
            "0 0 9 1,L * *",
            "0 0 9 15W,L * *",
            "0 0 9 LW,15 * *",
            "0 0 9 10-5 * *",
            "0 0 9 1 11-2 *",
            "0 0 9 5L * *",
            "0 0 9 L-31 * *",
            "0 0 9 * * 5#6",
            "0 0 9 * * 5#0",
            "0 0 9 ? * ?",
            "0 +5 * * * *",
        ] {
            assert!(text.parse::<Cron>().is_err(), "{text}");
        }
    }

    /// Camunda 7 fails in a month without the day, and takes a Sunday at the end of one.
    #[test]
    fn the_nearest_workday_exists() {
        let days = times("0 0 9 31W * *", "2026-01-15T12:00:00", "UTC", 4);
        assert_eq!(days, ["30 09:00", "31 09:00", "29 09:00", "31 09:00"]);
    }

    #[test]
    fn a_time_that_never_comes_ends_the_search() {
        for text in ["0 0 9 30 2 *", "0 0 9 31 4,6 *", "0 0 9 30 2 MON#5"] {
            for name in ["UTC", "Europe/Berlin"] {
                let zone = zone(name);
                let start = instant("2026-01-15T12:00:00", &zone);
                assert_eq!(cron(text).next(start, &zone), None, "{text}");
            }
        }
        let zone = zone("Europe/Berlin");
        let start = instant("2026-01-15T12:00:00", &zone);
        let rare = cron("0 0 9 29 2 MON").next(start, &zone);
        assert_eq!(rare, Some(instant("2044-02-29T09:00:00", &zone)));
        assert_eq!(cron("* * * * * *").next(Timestamp::MAX, &zone), None);
        assert!(cron("0 0 9 * * *").next(Timestamp::MIN, &zone).is_some());
    }

    /// Compared with a search that tries every minute, around all changes of two years.
    #[test]
    fn it_finds_the_same_times_as_a_simple_search() {
        for (name, starts) in [
            (
                "Europe/Berlin",
                ["2026-03-28T22:00:00Z", "2026-10-24T22:00:00Z"],
            ),
            (
                "Australia/Lord_Howe",
                ["2026-04-04T10:00:00Z", "2026-10-03T10:00:00Z"],
            ),
            (
                "America/New_York",
                ["2026-03-08T04:00:00Z", "2026-11-01T03:00:00Z"],
            ),
        ] {
            let zone = zone(name);
            for text in ["0 */7 * * * *", "0 5/10 * * * *", "0 0 * * * *"] {
                let cron = cron(text);
                for start in starts {
                    let start = instant(start, &zone);
                    let minutes = (1..=12 * 60).map(|m| start + SignedDuration::from_mins(m));
                    let fits = |at: &Timestamp| {
                        // The hours are all, so a skipped minute counts only if it is
                        // not one that the hour behind it has anyway.
                        has(cron.minutes, zone.to_datetime(*at).minute())
                    };
                    let expected: Vec<_> = minutes.filter(fits).collect();
                    let next = |at: &Timestamp| cron.next(*at, &zone);
                    let end = start + SignedDuration::from_hours(12);
                    let found = std::iter::successors(next(&start), next);
                    let mut found: Vec<_> = found.take_while(|at| *at <= end).collect();
                    if name == "Australia/Lord_Howe" {
                        // Half an hour that is skipped adds its times to the next one.
                        found.retain(|at| fits(at));
                    }
                    assert_eq!(found, expected, "{name} {text}");
                }
            }
        }
    }

    #[test]
    fn numbers_as_weekdays_are_noticed() {
        for (text, expected) in [
            ("0 0 9 * * 1", true),
            ("0 0 9 * * MON,5", true),
            ("0 0 9 * * 2-FRI", true),
            ("0 0 9 * * 5L", true),
            ("0 0 9 * * 5#2", true),
            ("0 0 9 * * MON-FRI", false),
            ("0 0 9 * * MON#2", false),
            ("0 0 9 * * */2", false),
            ("0 0 9 1 1 ?", false),
        ] {
            assert_eq!(cron(text).has_numbered_weekday(), expected, "{text}");
        }
    }
}

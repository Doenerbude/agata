//! The repetitions of a timer (ENG-20, ADR-0077 points 4 to 6): a cycle of ISO 8601 with
//! the times of Camunda 7.24.0 (`DurationHelper.getDateAfterRepeat`), or cron.
//!
//! A cycle is its text, the time from which it counts and a zone. They decide all of its
//! times, so a job can go on with it without anything else.

use agata_feel::{DateTime, DefaultZone, Now, TemporalError};
use jiff::tz::Offset;
use jiff::{SignedDuration, Timestamp, TimestampRound, Unit};

use crate::cron::{Cron, CronError, HORIZON_YEARS};
use crate::due_date::{self, MAX_LEN, Period};

/// A repetition comes after this at the earliest.
pub(crate) const LEAST_PAUSE: SignedDuration = SignedDuration::from_secs(1);

/// A shorter duration is refused: Camunda 7 counts in milliseconds, too.
const LEAST_DURATION: SignedDuration = SignedDuration::from_millis(1);

/// Why a text is no cycle. The messages have nothing of the text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CycleError {
    #[error("a cycle has at most {MAX_LEN} bytes")]
    TooLong,
    #[error(
        "after R and /, a cycle has a duration, a start and a duration, a duration and an end, or a start and an end"
    )]
    Form,
    #[error(
        "the number of repetitions behind the R must be from 0 to {}",
        i32::MAX
    )]
    Count,
    #[error("the duration of the cycle is {0}")]
    Duration(TemporalError),
    #[error("the duration of the cycle must be longer than zero")]
    NoPause,
    #[error("the duration of the cycle must be at least a millisecond")]
    TooShort,
    #[error("the start or end of the cycle is {0}")]
    Time(TemporalError),
    #[error(transparent)]
    Cron(#[from] CronError),
    #[error("cron has no time in the next {HORIZON_YEARS} years")]
    Never,
}

/// When a timer fires, again and again.
#[derive(Debug)]
pub(crate) struct Cycle {
    zone: DefaultZone,
    form: Form,
}

#[derive(Debug)]
enum Form {
    Cron(Box<Cron>),
    /// The start and so many steps each.
    Forward(Steps),
    /// The end minus so many steps each.
    Backward(Steps),
}

#[derive(Debug)]
struct Steps {
    from: Now,
    months: i64,
    days: i64,
    nanoseconds: i128,
    /// The numbers of the steps with a time. `None`: without an end.
    least: i64,
    most: Option<i64>,
}

#[cfg(test)]
thread_local! {
    /// How often this thread has looked for the first time of a cycle.
    pub(crate) static SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Cycle {
    /// Reads the `text`. One without a start begins at `from`. Times without an offset are
    /// in `zone`.
    pub fn read(text: &str, from: Timestamp, zone: &DefaultZone) -> Result<Self, CycleError> {
        let text = text.trim();
        if text.len() > MAX_LEN {
            return Err(CycleError::TooLong);
        }
        let form = match text.strip_prefix('R') {
            Some(cycle) => iso(cycle, stored(from), zone)?,
            None => Form::Cron(Box::new(text.parse()?)),
        };
        let zone = zone.clone();
        Ok(Self { zone, form })
    }

    /// What a model should say in another way.
    pub fn warnings(&self) -> impl Iterator<Item = &'static str> {
        let warnings = match &self.form {
            Form::Cron(cron) => [
                cron.has_numbered_weekday().then_some(
                    "numbers as days of the week have another meaning than up to Camunda 7.23: Sunday is 0 or 7 and Monday is 1. Names such as MON are clear",
                ),
                cron.has_last_weekday().then_some(
                    "L alone as the day of the week is Sunday, but was Saturday up to Camunda 7.23. SUN or SAT is clear",
                ),
                cron.has_step_of_name().then_some(
                    "a step behind a name, such as MON/2, had no effect up to Camunda 7.23. Now it counts: MON/2 is every second day from Monday to Sunday",
                ),
            ],
            Form::Forward(steps) | Form::Backward(steps) => [
                steps
                    .is_too_fast()
                    .then_some("a repetition comes after one second at the earliest"),
                None,
                None,
            ],
        };
        warnings.into_iter().flatten()
    }

    /// The first time after `now`. `None` if a cycle of ISO 8601 is over.
    pub fn first(&self, now: Timestamp) -> Result<Option<Timestamp>, CycleError> {
        #[cfg(test)]
        SEARCHES.with(|count| count.set(count.get() + 1));
        match (self.after(now), &self.form) {
            (None, Form::Cron(_)) => Err(CycleError::Never),
            (time, _) => Ok(time),
        }
    }

    /// The next time after the one that was `planned`. Those that are over `now` are
    /// missed (ADR-0077 point 5).
    pub fn next(&self, planned: Timestamp, now: Timestamp) -> Option<Timestamp> {
        let least = planned.checked_add(LEAST_PAUSE).ok()?;
        let before = least.checked_sub(SignedDuration::from_nanos(1)).ok()?;
        self.after(before.max(now))
    }

    fn after(&self, after: Timestamp) -> Option<Timestamp> {
        match &self.form {
            Form::Cron(cron) => cron.next(after, &self.zone.to_time_zone()),
            Form::Forward(steps) => {
                let is_after = |k| steps.time(k, &self.zone).is_none_or(|time| time > after);
                let first = first_where(steps.least, is_after)?;
                let is_there = steps.most.is_none_or(|most| first <= most);
                is_there.then(|| steps.time(first, &self.zone))?
            }
            Form::Backward(steps) => {
                // Before the calendar, there is nothing to look for.
                let is_over = |k: i64| steps.time(-k, &self.zone).is_none_or(|time| time <= after);
                let last = first_where(steps.least, is_over)?.checked_sub(1)?;
                let last = steps.most.map_or(last, |most| last.min(most));
                (last >= steps.least).then(|| steps.time(-last, &self.zone))?
            }
        }
    }
}

/// The first number from `least` on that has a property which all later ones have, too.
/// The distance doubles, and is then halved, so it takes about two times 60 looks at most.
fn first_where(least: i64, has: impl Fn(i64) -> bool) -> Option<i64> {
    if has(least) {
        return Some(least);
    }
    let (mut without, mut distance) = (least, 1_i64);
    let mut with = loop {
        let number = least.checked_add(distance)?;
        if has(number) {
            break number;
        }
        without = number;
        distance = distance.checked_mul(2)?;
    };
    while with - without > 1 {
        let middle = without + (with - without) / 2;
        if has(middle) {
            with = middle;
        } else {
            without = middle;
        }
    }
    Some(with)
}

impl Steps {
    /// `None` if it is beyond the calendar.
    fn time(&self, step: i64, zone: &DefaultZone) -> Option<Timestamp> {
        let months = self.months.checked_mul(step)?;
        let days = self.days.checked_mul(step)?;
        let nanoseconds = self.nanoseconds.checked_mul(step.into())?;
        let time = self.from.shifted(months, days, nanoseconds)?;
        instant(&time, zone).map(stored)
    }

    fn is_too_fast(&self) -> bool {
        self.months == 0 && self.days == 0 && self.nanoseconds < LEAST_PAUSE.as_nanos()
    }
}

/// The time as the database keeps it, in microseconds and rounded down. So a time that
/// was stored is the same as the one that is computed again.
fn stored(time: Timestamp) -> Timestamp {
    let round = TimestampRound::new()
        .smallest(Unit::Microsecond)
        .mode(jiff::RoundMode::Floor);
    time.round(round).unwrap_or(time)
}

fn instant(time: &DateTime, zone: &DefaultZone) -> Option<Timestamp> {
    let (seconds, nanoseconds) = time.unix_time(zone)?;
    Timestamp::new(seconds, nanoseconds).ok()
}

/// What follows the `R`.
fn iso(text: &str, now: Timestamp, zone: &DefaultZone) -> Result<Form, CycleError> {
    let parts: Vec<&str> = text.split('/').collect();
    let (count, first, second) = match parts[..] {
        [count, first] => (count, first, None),
        [count, first, second] => (count, first, Some(second)),
        _ => return Err(CycleError::Form),
    };
    let count = match count {
        "" => None,
        digits if digits.bytes().all(|b| b.is_ascii_digit()) => {
            let count: i32 = digits.parse().map_err(|_| CycleError::Count)?;
            Some(i64::from(count))
        }
        _ => return Err(CycleError::Count),
    };
    let steps = |from: Timestamp, period: Period, least| -> Result<Steps, CycleError> {
        let now = Now::new(from.as_second(), from.subsec_nanosecond(), zone);
        Ok(Steps {
            from: now.map_err(CycleError::Time)?,
            months: period.months,
            days: period.days,
            nanoseconds: period.elapsed.as_nanos(),
            least,
            most: count,
        })
    };
    let is_duration = |text: &str| text.starts_with('P');
    match second {
        None if is_duration(first) => Ok(Form::Forward(steps(now, period(first)?, 1)?)),
        Some(end) if is_duration(first) && !is_duration(end) => {
            let end = time(end, now, zone)?;
            Ok(Form::Backward(steps(end, period(first)?, 0)?))
        }
        Some(second) if !is_duration(first) => {
            let start = time(first, now, zone)?;
            let period = if is_duration(second) {
                period(second)?
            } else {
                between(start, time(second, now, zone)?)?
            };
            Ok(Form::Forward(steps(start, period, 0)?))
        }
        _ => Err(CycleError::Form),
    }
}

fn period(text: &str) -> Result<Period, CycleError> {
    let invalid = CycleError::Duration(TemporalError::Invalid);
    if text.contains('-') {
        return Err(invalid);
    }
    positive(text.parse().map_err(CycleError::Duration)?)
}

fn positive(period: Period) -> Result<Period, CycleError> {
    if period.months > 0 || period.days > 0 || period.elapsed >= LEAST_DURATION {
        Ok(period)
    } else if period.elapsed.is_positive() {
        Err(CycleError::TooShort)
    } else {
        Err(CycleError::NoPause)
    }
}

/// The months, days and hours from `start` to `end`, split as in Camunda 7: from 1970 on, in
/// UTC (`DurationImpl(long)` of the JDK). So 31 days are a month, and 30 days are 30 days.
fn between(start: Timestamp, end: Timestamp) -> Result<Period, CycleError> {
    let elapsed = end.duration_since(start);
    if !elapsed.is_positive() {
        return Err(CycleError::NoPause);
    }
    let end = Timestamp::UNIX_EPOCH.checked_add(elapsed);
    let end = end.map_err(|_| CycleError::Duration(TemporalError::OutOfRange))?;
    let end = Offset::UTC.to_datetime(end);
    let midnight = end.date().at(0, 0, 0, 0);
    positive(Period {
        months: (i64::from(end.year()) - 1970) * 12 + i64::from(end.month()) - 1,
        days: i64::from(end.day()) - 1,
        elapsed: end.duration_since(midnight),
    })
}

fn time(text: &str, now: Timestamp, zone: &DefaultZone) -> Result<Timestamp, CycleError> {
    let now = Now::new(now.as_second(), now.subsec_nanosecond(), zone);
    let time = now.and_then(|now| due_date::read(text, &now));
    let time = time.map_err(CycleError::Time)?;
    let out_of_range = CycleError::Time(TemporalError::OutOfRange);
    instant(&time, zone).ok_or(out_of_range).map(stored)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// How it was made is in its first lines.
    const TABLE: &str = include_str!("../tests/fixtures/cycles-camunda-7.24.0.txt");

    fn at(text: &str) -> Timestamp {
        text.parse().expect("an instant")
    }

    fn zone(name: &str) -> DefaultZone {
        name.parse().expect("a zone")
    }

    /// The first times of a cycle that begins at `start`. Each one fires in time.
    fn times(text: &str, start: &str, name: &str) -> Vec<String> {
        let start = at(start);
        let cycle = Cycle::read(text, start, &zone(name)).unwrap_or_else(|e| panic!("{text}: {e}"));
        let first = cycle.first(start).expect("a cycle");
        let next = |at: &Timestamp| cycle.next(*at, *at);
        let times = std::iter::successors(first, next);
        times.take(7).map(|at| at.to_string()).collect()
    }

    #[test]
    fn it_has_the_times_of_camunda_7() {
        let mut count = 0;
        for line in TABLE.lines().filter(|line| !line.starts_with('#')) {
            let parts: Vec<&str> = line.split(" | ").collect();
            let [name, start, text, expected] = parts[..] else {
                panic!("{line}");
            };
            count += 1;
            let zone = zone(name);
            let start: jiff::civil::DateTime = start.parse().expect("a time");
            let start = zone.to_time_zone().to_timestamp(start).expect("in range");
            if expected == "refused" {
                assert!(Cycle::read(text, start, &zone).is_err(), "{line}");
                continue;
            }
            let mut found = times(text, &start.to_string(), name);
            if found.len() < 7 {
                found.push("end".into());
            }
            assert_eq!(found.join(" "), expected, "{line}");
        }
        assert!(count > 30, "{count}");
    }

    /// Each repetition counts from the start, so nothing is lost in a short month.
    #[test]
    fn the_end_of_the_month_comes_back() {
        let from = |text| times(text, "2026-01-15T12:00:00Z", "Z");
        assert_eq!(
            from("R3/2026-01-31T09:00:00/P1M"),
            [
                "2026-01-31T09:00:00Z",
                "2026-02-28T09:00:00Z",
                "2026-03-31T09:00:00Z",
                "2026-04-30T09:00:00Z"
            ]
        );
        assert_eq!(
            from("R2/P1M/2026-05-31T09:00:00"),
            [
                "2026-03-31T09:00:00Z",
                "2026-04-30T09:00:00Z",
                "2026-05-31T09:00:00Z"
            ]
        );
    }

    #[test]
    fn days_are_those_of_the_zone_and_hours_are_elapsed() {
        let from = |text| times(text, "2026-03-28T11:00:00Z", "Europe/Berlin")[..2].join(" ");
        assert_eq!(from("R/P1D"), "2026-03-29T10:00:00Z 2026-03-30T10:00:00Z");
        assert_eq!(from("R/PT24H"), "2026-03-29T11:00:00Z 2026-03-30T11:00:00Z");
    }

    /// Camunda 7 does so, and not all hours of a day have passed when the clocks change.
    #[test]
    fn the_time_from_a_start_to_an_end_has_months_and_days() {
        for (span, duration) in [
            ("2026-01-01T06:00:00Z/2026-02-01T06:00:00Z", "P1M"),
            ("2026-01-01T06:00:00Z/2027-01-01T06:00:00Z", "P1Y"),
            ("2026-01-01T06:00:00Z/2026-01-31T06:00:00Z", "P30D"),
            ("2026-01-01T06:00:00Z/2026-01-02T05:59:59Z", "PT23H59M59S"),
        ] {
            let start = "2026-01-01T06:00:00Z";
            assert_eq!(
                times(&format!("R/{span}"), start, "Europe/Berlin"),
                times(&format!("R/{start}/{duration}"), start, "Europe/Berlin"),
                "{span}"
            );
        }
    }

    /// The missed ones count, so the last one stays where it is.
    #[test]
    fn missed_repetitions_are_over() {
        let start = at("2026-01-15T12:00:00Z");
        let cycle = |text| Cycle::read(text, start, &zone("Z")).expect("a cycle");
        let planned = at("2026-01-15T12:05:00Z");
        let next = |text, now| cycle(text).next(planned, at(now)).map(|t| t.to_string());
        let after_five = "2026-01-15T12:32:00Z";
        assert_eq!(
            next("R/PT5M", after_five).as_deref(),
            Some("2026-01-15T12:35:00Z")
        );
        assert_eq!(
            next("R7/PT5M", after_five).as_deref(),
            Some("2026-01-15T12:35:00Z")
        );
        assert_eq!(next("R6/PT5M", after_five), None);
        assert_eq!(
            next("0 0/5 * * * *", after_five).as_deref(),
            Some("2026-01-15T12:35:00Z")
        );
        // The clock of the node can be behind that of the database.
        assert_eq!(
            next("R/PT5M", "2026-01-15T12:04:58Z").as_deref(),
            Some("2026-01-15T12:10:00Z")
        );
        assert_eq!(
            next("0 0/5 * * * *", "2026-01-15T12:04:58Z").as_deref(),
            Some("2026-01-15T12:10:00Z")
        );
    }

    #[test]
    fn a_repetition_comes_after_a_second_at_the_earliest() {
        let start = at("2026-01-15T12:00:00Z");
        let cycle = Cycle::read("R/PT0.3S", start, &zone("Z")).expect("a cycle");
        assert_eq!(cycle.warnings().count(), 1);
        let first = cycle.first(start).expect("a cycle").expect("a time");
        assert_eq!(first, at("2026-01-15T12:00:00.3Z"));
        let second = cycle.next(first, first).expect("a time");
        assert_eq!(second, at("2026-01-15T12:00:01.5Z"));
        for text in ["R/PT1S", "R/P1D", "R/P1M", "* * * * * *"] {
            let cycle = Cycle::read(text, start, &zone("Z")).expect("a cycle");
            assert_eq!(cycle.warnings().count(), 0, "{text}");
        }
        let numbers = Cycle::read("0 0 9 * * 1", start, &zone("Z")).expect("a cycle");
        assert!(numbers.warnings().all(|w| w.contains("MON")));
        assert_eq!(numbers.warnings().count(), 1);
        for (text, warning) in [
            ("0 0 9 * * L", "SAT"),
            ("0 0 9 * * MON/2", "a step behind a name"),
            ("0 0 9 * * MON-FRI/2", "a step behind a name"),
            ("0 0 9 1 JAN/3 *", "a step behind a name"),
        ] {
            let cycle = Cycle::read(text, start, &zone("Z")).expect("a cycle");
            let found: Vec<_> = cycle.warnings().collect();
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            assert!(found[0].contains(warning), "{text}: {found:?}");
        }
        for text in [
            "0 0 9 L * *",
            "0 0 9 * * FRIL",
            "0 0 9 * * */2",
            "0 0 9 1 */3 *",
        ] {
            let cycle = Cycle::read(text, start, &zone("Z")).expect("a cycle");
            assert_eq!(cycle.warnings().count(), 0, "{text}");
        }
    }

    /// 63 billion repetitions are over, or all that the calendar has.
    #[test]
    fn a_start_long_ago_is_no_work() {
        let now = at("2026-01-15T12:00:00.2Z");
        let begin = Instant::now();
        for (text, expected) in [
            ("R/0001-01-02T00:00:00/PT1S", Some("2026-01-15T12:00:01Z")),
            ("R/0001-01-02T00:00:00/P1D", Some("2026-01-16T00:00:00Z")),
            (
                "R/0001-01-02T00:00:00/PT0.001S",
                Some("2026-01-15T12:00:00.201Z"),
            ),
            ("R/PT1S/9998-01-01T00:00:00", Some("2026-01-15T12:00:01Z")),
            ("R9/0001-01-02T00:00:00/PT1S", None),
            ("R/P9999Y", None),
            ("R/P2147483647Y", None),
            ("R/P2147483647W", None),
        ] {
            let cycle = Cycle::read(text, now, &zone("Europe/Berlin"));
            let first = cycle.expect(text).first(now).expect(text);
            // The first days had an offset of local mean time.
            let zone = zone("Z");
            let of_utc = Cycle::read(text, now, &zone).expect(text).first(now);
            assert_eq!(of_utc, Ok(expected.map(at)), "{text}");
            assert_eq!(first.is_some(), expected.is_some(), "{text}");
        }
        assert!(begin.elapsed().as_secs() < 1, "{:?}", begin.elapsed());
    }

    #[test]
    fn what_is_no_cycle_is_refused() {
        let start = at("2026-01-15T12:00:00Z");
        let error = |text: &str| Cycle::read(text, start, &zone("Z")).expect_err(text);
        for text in ["", "PT5M", "2026-01-15T12:00:00Z", "r/PT5M", "0 0 9 * *"] {
            assert!(matches!(error(text), CycleError::Cron(_)), "{text}");
        }
        for text in ["R", "R3", "R/2026-02-01", "R/PT5M/PT5M", "R/PT5M/PT5M/PT5M"] {
            assert_eq!(error(text), CycleError::Form, "{text}");
        }
        for text in ["R-1/PT5M", "Rx/PT5M", "R+3/PT5M", "R2147483648/PT5M"] {
            assert_eq!(error(text), CycleError::Count, "{text}");
        }
        for text in [
            "R/PT0S",
            "R/P0D",
            "R/2026-02-01/2026-02-01",
            "R/2026-02-02/2026-02-01",
        ] {
            assert_eq!(error(text), CycleError::NoPause, "{text}");
        }
        for text in [
            "R/PT0.0009S",
            "R/PT0.000000001S",
            "R/2026-02-01T00:00:00/2026-02-01T00:00:00.0005",
        ] {
            assert_eq!(error(text), CycleError::TooShort, "{text}");
        }
        for text in ["R/P", "R/P-1D", "R/P1M-3D", "R/P5"] {
            assert!(matches!(error(text), CycleError::Duration(_)), "{text}");
        }
        for text in [
            "R/soon",
            "R/tomorrow/PT5M",
            "R/2026-02-30/PT5M",
            "R/PT5M/soon",
        ] {
            let found = error(text);
            assert!(
                matches!(found, CycleError::Time(_) | CycleError::Form),
                "{text}"
            );
        }
        let long = format!("R/PT{}1S", "0".repeat(MAX_LEN));
        assert_eq!(error(&long), CycleError::TooLong);
        let never = Cycle::read("0 0 9 30 2 *", start, &zone("Z")).expect("cron");
        assert_eq!(never.first(start), Err(CycleError::Never));
    }
}

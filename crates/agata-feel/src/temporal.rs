//! FEEL dates and times (ENG-12, ADR-0035, ADR-0042).

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use jiff::civil::{self, Weekday};
use jiff::tz::{AmbiguousOffset, Offset, TimeZone, TimeZoneDatabase};
use jiff::{SignedDuration, Span, Timestamp};

use crate::ast::ArithmeticOp;
use crate::number::Number;
use crate::value::Value;

/// The bundled database, so that the host's zone files do not matter.
static ZONES: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);

/// The largest offset from UTC that FEEL can write, in seconds.
const MAX_OFFSET: i32 = 14 * 60 * 60;

/// The start of 1970 in UTC, from which instants count.
const EPOCH: civil::DateTime = civil::DateTime::constant(1970, 1, 1, 0, 0, 0, 0);

/// Why a text or a number is not a temporal value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TemporalError {
    /// The text is not written as FEEL requires, or names no real value.
    #[error("not a valid date, time or duration")]
    Invalid,
    /// The value is well formed, but Agata cannot represent it.
    #[error("the date, time or duration is out of range")]
    OutOfRange,
}

/// A duration of either kind: days and time if the text has a `D` or a `T`.
pub(crate) fn duration(text: &str) -> Result<Value, TemporalError> {
    Ok(if text.contains(['D', 'T']) {
        text.parse::<DaysTimeDuration>()?.into()
    } else {
        text.parse::<YearsMonthsDuration>()?.into()
    })
}

/// What to do if two values of the same type cannot be compared.
const ADD_ZONE: &str = "add an offset or zone";
const SAME_ZONE: &str = "use a time with the same zone name";

/// The property `key` of a temporal value, or why there is none; `None` for a
/// value of another type.
pub(crate) fn property(value: &Value, key: &str) -> Option<Result<Value, NoProperty>> {
    let property = match value {
        Value::Date(date) => date_property(date.0, key),
        Value::Time(time) => time_property(time, key),
        Value::DateTime(value) => date_property(value.local.date(), key)
            .or_else(|_| clock_property(value.local.time(), key))
            .or_else(|_| zone_property(&value.zone, value.offset, key)),
        Value::DaysTimeDuration(duration) => {
            // Division truncates toward zero, so no part of a negative
            // duration is positive.
            let seconds = duration.0.as_secs();
            match key {
                "days" => Ok(number(seconds / 86_400)),
                "hours" => Ok(number(seconds / 3600 % 24)),
                "minutes" => Ok(number(seconds / 60 % 60)),
                "seconds" => Ok(number(seconds % 60)),
                _ => Err(NoProperty::Key),
            }
        }
        Value::YearsMonthsDuration(duration) => match key {
            "years" => Ok(number(duration.0 / 12)),
            "months" => Ok(number(duration.0 % 12)),
            _ => Err(NoProperty::Key),
        },
        _ => return None,
    };
    Some(property)
}

/// Why a temporal value has no property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoProperty {
    /// Its type has no property of this name.
    Key,
    /// The offset of a time in a zone depends on the date.
    Offset,
}

fn number(n: impl Into<i64>) -> Value {
    Number::from(n.into()).into()
}

fn date_property(date: civil::Date, key: &str) -> Result<Value, NoProperty> {
    Ok(match key {
        "year" => number(date.year()),
        "month" => number(date.month()),
        "day" => number(date.day()),
        "weekday" => number(date.weekday().to_monday_one_offset()),
        _ => return Err(NoProperty::Key),
    })
}

fn clock_property(time: civil::Time, key: &str) -> Result<Value, NoProperty> {
    Ok(match key {
        "hour" => number(time.hour()),
        "minute" => number(time.minute()),
        "second" => number(time.second()),
        _ => return Err(NoProperty::Key),
    })
}

/// `offset` is the one in force, if it is known. A value without one, or
/// without a zone name, has `null` there.
fn zone_property(zone: &Zone, offset: Option<Offset>, key: &str) -> Result<Value, NoProperty> {
    Ok(match key {
        "time offset" => offset.map_or(Value::Null, |offset| {
            let seconds = SignedDuration::from_secs(offset.seconds().into());
            DaysTimeDuration(seconds).into()
        }),
        "timezone" => match zone {
            Zone::Named { zone, .. } => zone.iana_name().map_or(Value::Null, Value::from),
            Zone::Local | Zone::Offset(_) => Value::Null,
        },
        _ => return Err(NoProperty::Key),
    })
}

fn time_property(time: &Time, key: &str) -> Result<Value, NoProperty> {
    let offset = time.zone.fixed_offset();
    if key == "time offset" && offset.is_none() && time.zone.changes_offset() {
        return Err(NoProperty::Offset);
    }
    clock_property(time.time, key).or_else(|_| zone_property(&time.zone, offset, key))
}

/// How two temporal values of the same type are ordered, or what to do if
/// they cannot be (ADR-0042 points 2 to 4). `None` for any other pair.
pub(crate) fn order(a: &Value, b: &Value) -> Option<Result<Ordering, &'static str>> {
    Some(match (a, b) {
        (Value::Date(a), Value::Date(b)) => Ok(a.0.cmp(&b.0)),
        (Value::Time(a), Value::Time(b)) => a.order(b),
        (Value::DateTime(a), Value::DateTime(b)) => a.order(b),
        (Value::DaysTimeDuration(a), Value::DaysTimeDuration(b)) => Ok(a.0.cmp(&b.0)),
        (Value::YearsMonthsDuration(a), Value::YearsMonthsDuration(b)) => Ok(a.0.cmp(&b.0)),
        _ => return None,
    })
}

/// An operation with a temporal operand. `None` if it does not accept these
/// types.
pub(crate) fn arithmetic(op: ArithmeticOp, a: &Value, b: &Value) -> Option<Result<Value, Failure>> {
    let subtract = match op {
        ArithmeticOp::Add => false,
        ArithmeticOp::Sub => true,
        ArithmeticOp::Mul => return multiply(a, b),
        ArithmeticOp::Div => return divide(a, b),
        ArithmeticOp::Pow => return None,
    };
    // Two values of the same kind, or a date and a date and time.
    let combined = if subtract {
        difference(a, b)
    } else {
        sum(a, b)
    };
    if combined.is_some() {
        return combined;
    }
    // A value moved by a duration; only a sum can name the duration first.
    match (a, b) {
        (value, Value::YearsMonthsDuration(months)) => add_months(value, months, subtract),
        (value, Value::DaysTimeDuration(duration)) => add_days_time(value, duration, subtract),
        (Value::YearsMonthsDuration(months), value) if !subtract => {
            add_months(value, months, subtract)
        }
        (Value::DaysTimeDuration(duration), value) if !subtract => {
            add_days_time(value, duration, subtract)
        }
        _ => None,
    }
}

/// A date, a time, or a date and time, moved by days and time.
fn add_days_time(
    value: &Value,
    duration: &DaysTimeDuration,
    subtract: bool,
) -> Option<Result<Value, Failure>> {
    let duration = duration.0;
    let result = match value {
        Value::Date(date) => date.shift(duration, subtract).map(Value::from),
        Value::Time(time) => Some(time.shift(duration, subtract).into()),
        Value::DateTime(value) => value.shift(duration, subtract).map(Value::from),
        _ => return None,
    };
    Some(result.ok_or(Failure::NoResult))
}

/// `a + b` for two durations of one kind.
fn sum(a: &Value, b: &Value) -> Option<Result<Value, Failure>> {
    Some(match (a, b) {
        (Value::DaysTimeDuration(a), Value::DaysTimeDuration(b)) => days_time(a.0.checked_add(b.0)),
        (Value::YearsMonthsDuration(a), Value::YearsMonthsDuration(b)) => {
            years_months(a.0.checked_add(b.0))
        }
        _ => return None,
    })
}

/// A duration times a number, in either order.
fn multiply(a: &Value, b: &Value) -> Option<Result<Value, Failure>> {
    Some(match (a, b) {
        (Value::DaysTimeDuration(d), Value::Number(n))
        | (Value::Number(n), Value::DaysTimeDuration(d)) => {
            nanoseconds(n.mul_trunc(d.0.as_nanos()))
        }
        (Value::YearsMonthsDuration(d), Value::Number(n))
        | (Value::Number(n), Value::YearsMonthsDuration(d)) => months(n.mul_trunc(d.0.into())),
        _ => return None,
    })
}

/// A duration divided by a number or by a duration of the same kind.
fn divide(a: &Value, b: &Value) -> Option<Result<Value, Failure>> {
    let ratio = |a: i128, b: i128| {
        let ratio = Number::from_i128(a)
            .zip(Number::from_i128(b))
            .and_then(|(a, b)| a.checked_div(&b));
        ratio.map(Value::from).ok_or(Failure::NoResult)
    };
    Some(match (a, b) {
        (Value::DaysTimeDuration(a), Value::Number(b)) => {
            nanoseconds(b.div_into_trunc(a.0.as_nanos()))
        }
        (Value::YearsMonthsDuration(a), Value::Number(b)) => months(b.div_into_trunc(a.0.into())),
        (Value::DaysTimeDuration(a), Value::DaysTimeDuration(b)) => {
            ratio(a.0.as_nanos(), b.0.as_nanos())
        }
        (Value::YearsMonthsDuration(a), Value::YearsMonthsDuration(b)) => {
            ratio(a.0.into(), b.0.into())
        }
        _ => return None,
    })
}

/// The days and time duration of so many nanoseconds. `None` also stands for
/// a division by zero.
fn nanoseconds(count: Option<i128>) -> Result<Value, Failure> {
    let duration = count.and_then(SignedDuration::try_from_nanos_i128);
    duration
        .map(|duration| DaysTimeDuration(duration).into())
        .ok_or(Failure::NoResult)
}

/// The years and months duration of so many months, as [`nanoseconds`].
fn months(count: Option<i128>) -> Result<Value, Failure> {
    let months = count.and_then(|count| i64::try_from(count).ok());
    months
        .map(|months| YearsMonthsDuration(months).into())
        .ok_or(Failure::NoResult)
}

/// `-value`. `None` if `value` cannot be negated.
pub(crate) fn negate(value: &Value) -> Option<Result<Value, Failure>> {
    Some(match value {
        Value::DaysTimeDuration(d) => days_time(d.0.checked_neg()),
        Value::YearsMonthsDuration(d) => years_months(d.0.checked_neg()),
        _ => return None,
    })
}

/// `a - b` for two values of one kind, and for a date and a date and time.
fn difference(a: &Value, b: &Value) -> Option<Result<Value, Failure>> {
    let between = |positions: Result<(SignedDuration, SignedDuration), &'static str>| {
        let (a, b) = positions.map_err(Failure::Undecided)?;
        days_time(a.checked_sub(b))
    };
    Some(match (a, b) {
        (Value::Date(a), Value::Date(b)) => days_time(Some(
            a.0.to_datetime(civil::Time::midnight())
                .duration_since(b.0.to_datetime(civil::Time::midnight())),
        )),
        (Value::Time(a), Value::Time(b)) => between(a.positions(b)),
        (Value::DateTime(a), Value::DateTime(b)) => between(a.positions(b)),
        (Value::Date(a), Value::DateTime(b)) => between(DateTime::midnight_utc(a).positions(b)),
        (Value::DateTime(a), Value::Date(b)) => between(a.positions(&DateTime::midnight_utc(b))),
        (Value::DaysTimeDuration(a), Value::DaysTimeDuration(b)) => days_time(a.0.checked_sub(b.0)),
        (Value::YearsMonthsDuration(a), Value::YearsMonthsDuration(b)) => {
            years_months(a.0.checked_sub(b.0))
        }
        _ => return None,
    })
}

fn days_time(duration: Option<SignedDuration>) -> Result<Value, Failure> {
    let duration = duration.ok_or(Failure::NoResult)?;
    Ok(DaysTimeDuration(duration).into())
}

fn years_months(months: Option<i64>) -> Result<Value, Failure> {
    let months = months.ok_or(Failure::NoResult)?;
    Ok(YearsMonthsDuration(months).into())
}

/// A date, or a date and time, moved by calendar months.
fn add_months(
    value: &Value,
    months: &YearsMonthsDuration,
    subtract: bool,
) -> Option<Result<Value, Failure>> {
    let months = if subtract {
        months.0.checked_neg()
    } else {
        Some(months.0)
    };
    let result = match value {
        Value::Date(date) => months
            .and_then(|months| shift_months(date.0, months))
            .map(|date| Date(date).into()),
        Value::DateTime(value) => months
            .and_then(|months| value.shift_months(months))
            .map(Value::from),
        _ => return None,
    };
    Some(result.ok_or(Failure::NoResult))
}

/// Why an operation that accepts its operands has no result.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Failure {
    /// The operands cannot be compared; says what to do about it.
    Undecided(&'static str),
    /// The result does not exist, as after a division by zero, or is beyond
    /// the calendar or the range of a duration.
    NoResult,
}

/// A calendar date, without a time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Date(civil::Date);

impl Date {
    /// `None` if there is no such day, or if it is beyond the calendar.
    pub(crate) fn from_parts(year: i64, month: i64, day: i64) -> Option<Self> {
        let year = i16::try_from(year).ok()?;
        let month = i8::try_from(month).ok()?;
        let day = i8::try_from(day).ok()?;
        civil::Date::new(year, month, day).ok().map(Self)
    }

    /// The day that `duration` after or before the midnight of this one falls on.
    fn shift(&self, duration: SignedDuration, subtract: bool) -> Option<Self> {
        let midnight = self.0.to_datetime(civil::Time::midnight());
        shift_local(midnight, duration, subtract).map(|local| Self(local.date()))
    }

    /// The day after this one, or before it; `None` beyond the calendar.
    pub(crate) fn neighbor(&self, after: bool) -> Option<Self> {
        let day = if after {
            self.0.tomorrow()
        } else {
            self.0.yesterday()
        };
        day.ok().map(Self)
    }

    /// From 1 to 366.
    pub(crate) fn day_of_year(&self) -> i64 {
        self.0.day_of_year().into()
    }

    /// The English name.
    pub(crate) fn day_of_week(&self) -> &'static str {
        match self.0.weekday() {
            Weekday::Monday => "Monday",
            Weekday::Tuesday => "Tuesday",
            Weekday::Wednesday => "Wednesday",
            Weekday::Thursday => "Thursday",
            Weekday::Friday => "Friday",
            Weekday::Saturday => "Saturday",
            Weekday::Sunday => "Sunday",
        }
    }

    /// The English name.
    pub(crate) fn month_of_year(&self) -> &'static str {
        match self.0.month() {
            1 => "January",
            2 => "February",
            3 => "March",
            4 => "April",
            5 => "May",
            6 => "June",
            7 => "July",
            8 => "August",
            9 => "September",
            10 => "October",
            11 => "November",
            _ => "December",
        }
    }

    /// The week of ISO 8601, which may belong to the year before or after.
    pub(crate) fn week_of_year(&self) -> i64 {
        self.0.iso_week_date().week().into()
    }

    pub(crate) fn is_after(&self, other: &Self) -> bool {
        self.0 > other.0
    }

    /// The local date and time that starts this day.
    pub fn midnight(&self) -> DateTime {
        DateTime {
            local: self.0.to_datetime(civil::Time::midnight()),
            zone: Zone::Local,
            offset: None,
        }
    }
}

impl FromStr for Date {
    type Err = TemporalError;

    fn from_str(text: &str) -> Result<Self, TemporalError> {
        let mut scanner = Scanner::new(text);
        let date = scanner.date()?;
        scanner.end()?;
        Ok(Self(date))
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_date(f, self.0)
    }
}

/// A time of day, local or with an offset or a zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Time {
    time: civil::Time,
    zone: Zone,
}

impl Time {
    /// The midnight that starts a day in UTC.
    pub(crate) fn midnight_utc() -> Self {
        Self {
            time: civil::Time::midnight(),
            zone: Zone::Offset(Offset::UTC),
        }
    }

    /// `second` counts in nanoseconds. `None` if there is no such time, or if
    /// the offset has a fraction of a second or is beyond ±14 hours.
    pub(crate) fn from_parts(
        hour: i64,
        minute: i64,
        second: i128,
        offset: Option<&DaysTimeDuration>,
    ) -> Option<Self> {
        let zone = match offset {
            None => Zone::Local,
            Some(offset) => Zone::Offset(offset.as_offset()?),
        };
        let time = civil::Time::new(
            i8::try_from(hour).ok()?,
            i8::try_from(minute).ok()?,
            i8::try_from(second.div_euclid(1_000_000_000)).ok()?,
            i32::try_from(second.rem_euclid(1_000_000_000)).ok()?,
        )
        .ok()?;
        Some(Self { time, zone })
    }

    /// Wraps around midnight and keeps the zone.
    fn shift(&self, duration: SignedDuration, subtract: bool) -> Self {
        const DAY: i128 = 86_400 * 1_000_000_000;
        let duration = duration.as_nanos() % DAY;
        let duration = if subtract { -duration } else { duration };
        let clock = self.time.duration_since(civil::Time::midnight());
        let nanos = (clock.as_nanos() + duration).rem_euclid(DAY);
        // Less than a day of nanoseconds, so it fits and does not wrap.
        let since_midnight = SignedDuration::from_nanos(nanos as i64);
        Self {
            time: civil::Time::midnight().wrapping_add(since_midnight),
            zone: self.zone.clone(),
        }
    }

    /// Where two times stand on a common scale, if they have one: with an
    /// offset, clock time minus offset, not wrapped at midnight; otherwise
    /// the clock time, only for times in the same zone.
    fn positions(&self, other: &Self) -> Result<(SignedDuration, SignedDuration), &'static str> {
        let clock = |time: &Self| time.time.duration_since(civil::Time::midnight());
        let utc = |time: &Self| {
            let offset = time.zone.fixed_offset()?;
            clock(time).checked_sub(SignedDuration::from_secs(offset.seconds().into()))
        };
        if let (Some(a), Some(b)) = (utc(self), utc(other)) {
            return Ok((a, b));
        }
        // jiff's `==` takes aliases for the same zone, but compares all their
        // data, so the names come first.
        let same_zone = self.zone == other.zone
            || match (&self.zone, &other.zone) {
                (Zone::Named { zone: a, .. }, Zone::Named { zone: b, .. }) => a == b,
                _ => false,
            };
        if same_zone {
            Ok((clock(self), clock(other)))
        } else if self.zone.changes_offset() || other.zone.changes_offset() {
            Err(SAME_ZONE)
        } else {
            Err(ADD_ZONE)
        }
    }

    fn order(&self, other: &Self) -> Result<Ordering, &'static str> {
        self.positions(other).map(|(a, b)| a.cmp(&b))
    }
}

impl Time {
    /// The ISO 8601 text: local, or with an offset (ADR-0048). `None` for a
    /// time in a zone whose offset changes, which has none without a date.
    pub fn to_iso8601(&self) -> Option<String> {
        let zone = match self.zone {
            Zone::Local => Zone::Local,
            _ => Zone::Offset(self.zone.fixed_offset()?),
        };
        let time = self.time;
        Some(Self { time, zone }.to_string())
    }
}

impl FromStr for Time {
    type Err = TemporalError;

    fn from_str(text: &str) -> Result<Self, TemporalError> {
        let mut scanner = Scanner::new(text);
        // 24:00:00 is the 00:00 that follows; a time has no day to move to.
        let (time, _next_day) = scanner.time()?;
        let zone = scanner.zone()?;
        scanner.end()?;
        Ok(Self { time, zone })
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_time(f, self.time)?;
        write_zone(f, &self.zone)
    }
}

/// A date and a time of day, local or with an offset or a zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateTime {
    local: civil::DateTime,
    zone: Zone,
    /// The offset from UTC in force; `None` only for a local value.
    offset: Option<Offset>,
}

impl DateTime {
    /// The time since the start of 1970 UTC; `None` for a local value.
    fn instant(&self) -> Option<SignedDuration> {
        let offset = SignedDuration::from_secs(self.offset?.seconds().into());
        self.local.duration_since(EPOCH).checked_sub(offset)
    }

    /// Elapsed time, or the calendar for a local value.
    fn shift(&self, duration: SignedDuration, subtract: bool) -> Option<Self> {
        let Some(instant) = self.instant() else {
            let local = shift_local(self.local, duration, subtract)?;
            return Self::resolve(local, self.zone.clone(), None);
        };
        let instant = if subtract {
            instant.checked_sub(duration)
        } else {
            instant.checked_add(duration)
        };
        Self::at(instant?, self.zone.clone())
    }

    /// Calendar months on the local value, in the same zone.
    fn shift_months(&self, months: i64) -> Option<Self> {
        let date = shift_months(self.local.date(), months)?;
        let local = date.to_datetime(self.local.time());
        Self::resolve(local, self.zone.clone(), self.offset)
    }

    /// Where two values stand on a common scale, if they have one: local
    /// values on the calendar, others by instant.
    fn positions(&self, other: &Self) -> Result<(SignedDuration, SignedDuration), &'static str> {
        match (self.instant(), other.instant()) {
            (Some(a), Some(b)) => Ok((a, b)),
            (None, None) => Ok((
                self.local.duration_since(EPOCH),
                other.local.duration_since(EPOCH),
            )),
            _ => Err(ADD_ZONE),
        }
    }

    fn order(&self, other: &Self) -> Result<Ordering, &'static str> {
        self.positions(other).map(|(a, b)| a.cmp(&b))
    }

    /// The midnight that starts `date` in UTC.
    fn midnight_utc(date: &Date) -> Self {
        Self {
            local: date.0.to_datetime(civil::Time::midnight()),
            zone: Zone::Offset(Offset::UTC),
            offset: Some(Offset::UTC),
        }
    }

    /// The value that `zone` shows `instant` after the start of 1970 UTC.
    /// `None` if that is beyond the calendar, or if `zone` is local.
    fn at(instant: SignedDuration, zone: Zone) -> Option<Self> {
        let offset = match &zone {
            Zone::Local => return None,
            Zone::Offset(offset) => *offset,
            Zone::Named { zone: named, .. } => {
                // jiff's instants end two days before the calendar does, and
                // no zone changes its offset there.
                let (min, max) = (Timestamp::MIN, Timestamp::MAX);
                let clamped = instant.clamp(min.as_duration(), max.as_duration());
                named.to_offset(Timestamp::from_duration(clamped).ok()?)
            }
        };
        let since_epoch =
            instant.checked_add(SignedDuration::from_secs(offset.seconds().into()))?;
        Some(Self {
            local: EPOCH.checked_add(since_epoch).ok()?,
            zone,
            offset: Some(offset),
        })
    }

    /// The value at `local` time in `zone`. A time that a zone skips moves
    /// forward by the length of the gap, and a time that occurs twice is the
    /// one with the offset `prefer`, or else the earlier one (ADR-0035).
    fn resolve(mut local: civil::DateTime, zone: Zone, prefer: Option<Offset>) -> Option<Self> {
        let offset = match &zone {
            Zone::Local => None,
            Zone::Offset(offset) => Some(*offset),
            Zone::Named { zone: named, .. } => {
                Some(match named.to_ambiguous_zoned_datetime(local).offset() {
                    AmbiguousOffset::Unambiguous { offset } => offset,
                    AmbiguousOffset::Fold { before, after } => {
                        if prefer == Some(after) {
                            after
                        } else {
                            before
                        }
                    }
                    AmbiguousOffset::Gap { before, after } => {
                        let gap = i64::from(after.seconds() - before.seconds());
                        local = local.checked_add(SignedDuration::from_secs(gap)).ok()?;
                        after
                    }
                })
            }
        };
        Some(Self {
            local,
            zone,
            offset,
        })
    }
}

impl DateTime {
    /// `date` at the time, and in the zone, of `time`. `None` if that is
    /// beyond the calendar.
    pub(crate) fn on(date: &Date, time: &Time) -> Option<Self> {
        Self::resolve(date.0.to_datetime(time.time), time.zone.clone(), None)
    }

    /// The instant, as seconds and nanoseconds after the start of 1970 UTC;
    /// both have the same sign. A value without an offset or zone is taken to
    /// be in `zone`, where a skipped or repeated time is resolved as ADR-0035
    /// says. `None` if the local time is beyond the calendar.
    pub fn unix_time(&self, zone: &DefaultZone) -> Option<(i64, i32)> {
        let instant = match self.instant() {
            Some(instant) => instant,
            None => Self::resolve(self.local, zone.0.clone(), None)?.instant()?,
        };
        Some((instant.as_secs(), instant.subsec_nanos()))
    }

    /// The local date, whatever the zone.
    pub(crate) fn date(&self) -> Date {
        Date(self.local.date())
    }

    /// The local time of day, with the same offset or zone.
    pub(crate) fn time(&self) -> Time {
        Time {
            time: self.local.time(),
            zone: self.zone.clone(),
        }
    }
}

impl DateTime {
    /// The text that `string` gives: that of `Display`, except for the second
    /// occurrence of a repeated time in a named zone. The zone name alone reads
    /// as the first one (ADR-0035), so this one has its offset instead.
    pub(crate) fn to_feel_text(&self) -> String {
        let read = Self::resolve(self.local, self.zone.clone(), None);
        match read.and_then(|read| read.offset) == self.offset {
            true => self.to_string(),
            false => self.to_iso8601().unwrap_or_else(|| self.to_string()),
        }
    }

    /// The ISO 8601 text. A zone name, which ISO 8601 cannot express, is
    /// replaced by the offset in force at that time; a local value stays
    /// local. `None` for an offset over 14 hours, which this crate does not
    /// read (ADR-0048).
    pub fn to_iso8601(&self) -> Option<String> {
        if self
            .offset
            .is_some_and(|offset| offset.seconds().unsigned_abs() > MAX_OFFSET.unsigned_abs())
        {
            return None;
        }
        let zone = self.offset.map_or(Zone::Local, Zone::Offset);
        let (local, offset) = (self.local, self.offset);
        let text = Self {
            local,
            zone,
            offset,
        };
        Some(text.to_string())
    }
}

impl FromStr for DateTime {
    type Err = TemporalError;

    /// A date without a time is its midnight.
    fn from_str(text: &str) -> Result<Self, TemporalError> {
        let mut scanner = Scanner::new(text);
        let mut date = scanner.date()?;
        let mut time = civil::Time::midnight();
        let mut zone = Zone::Local;
        if scanner.eat('T') {
            let next_day;
            (time, next_day) = scanner.time()?;
            if next_day {
                match date.tomorrow() {
                    Ok(tomorrow) => date = tomorrow,
                    Err(_) => scanner.out_of_range = true,
                }
            }
            zone = scanner.zone()?;
        }
        scanner.end()?;
        Self::resolve(date.to_datetime(time), zone, None).ok_or(TemporalError::OutOfRange)
    }
}

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_date(f, self.local.date())?;
        f.write_str("T")?;
        write_time(f, self.local.time())?;
        write_zone(f, &self.zone)
    }
}

/// The zone in which `now()` and `today()` are expressed: `Z`, an offset such
/// as `+02:00`, or a zone name such as `Europe/Berlin`. It is never local.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultZone(Zone);

impl DefaultZone {
    /// The same zone for calculations on the calendar.
    pub fn to_time_zone(&self) -> TimeZone {
        match &self.0 {
            // `from_str` never makes a local one.
            Zone::Local => TimeZone::UTC,
            Zone::Offset(offset) => offset.to_time_zone(),
            Zone::Named { zone, .. } => zone.clone(),
        }
    }
}

/// The text that [`FromStr`] reads.
impl fmt::Display for DefaultZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            // `from_str` never makes a local one.
            Zone::Local => Ok(()),
            Zone::Offset(offset) => write_offset(f, *offset),
            Zone::Named { zone, .. } => f.write_str(zone.iana_name().unwrap_or_default()),
        }
    }
}

/// UTC (ADR-0035).
impl Default for DefaultZone {
    fn default() -> Self {
        Self(Zone::Offset(Offset::UTC))
    }
}

impl FromStr for DefaultZone {
    type Err = TemporalError;

    fn from_str(text: &str) -> Result<Self, TemporalError> {
        let mut scanner = Scanner::new(text);
        // `Zulu` is a zone name, so only a lone `Z` is the offset.
        let zone = if text == "Z" || text.starts_with(['+', '-']) {
            Zone::Offset(scanner.offset()?)
        } else {
            scanner.zone_name()?
        };
        scanner.end()?;
        Ok(Self(zone))
    }
}

/// The instant and zone of one evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Now(DateTime);

impl Now {
    /// The instant `seconds` and `nanoseconds` after the start of 1970 UTC, as
    /// seen in `zone`.
    ///
    /// # Errors
    ///
    /// [`TemporalError::OutOfRange`] if that is beyond the calendar.
    pub fn new(seconds: i64, nanoseconds: i32, zone: &DefaultZone) -> Result<Self, TemporalError> {
        SignedDuration::from_secs(seconds)
            .checked_add(SignedDuration::from_nanos(nanoseconds.into()))
            .and_then(|instant| DateTime::at(instant, zone.0.clone()))
            .map(Self)
            .ok_or(TemporalError::OutOfRange)
    }

    /// First `months` and `days` later on the calendar of the zone, at the same time
    /// of day, then `nanoseconds` of elapsed time. A day that the month does not have
    /// is its last one, and a time that the zone skips moves forward (ADR-0035). One
    /// that comes twice is that with the offset of now, or else the first. `None` if
    /// that is beyond the calendar.
    pub fn shifted(&self, months: i64, days: i64, nanoseconds: i128) -> Option<DateTime> {
        let Self(now) = self;
        let date = shift_months(now.local.date(), months)?;
        let date = date.checked_add(Span::new().try_days(days).ok()?).ok()?;
        let local = date.to_datetime(now.local.time());
        let shifted = DateTime::resolve(local, now.zone.clone(), now.offset)?;
        shifted.shift(SignedDuration::try_from_nanos_i128(nanoseconds)?, false)
    }

    /// `duration` after now, or `None` if `duration` is none or that is beyond the
    /// calendar. A day has 24 hours, while months follow the calendar (ADR-0042).
    pub fn after(&self, duration: &Value) -> Option<DateTime> {
        match duration {
            Value::DaysTimeDuration(DaysTimeDuration(time)) => self.shifted(0, 0, time.as_nanos()),
            Value::YearsMonthsDuration(YearsMonthsDuration(months)) => self.shifted(*months, 0, 0),
            _ => None,
        }
    }

    /// The instant as its zone shows it.
    pub(crate) fn date_time(&self) -> &DateTime {
        &self.0
    }
}

impl fmt::Display for Now {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A duration of days, hours, minutes and seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaysTimeDuration(pub(crate) SignedDuration);

impl DaysTimeDuration {
    /// This duration as an offset from UTC.
    fn as_offset(&self) -> Option<Offset> {
        if self.0.subsec_nanos() != 0 {
            return None;
        }
        let seconds = i32::try_from(self.0.as_secs()).ok()?;
        if seconds.unsigned_abs() > MAX_OFFSET.unsigned_abs() {
            return None;
        }
        Offset::from_seconds(seconds).ok()
    }
}

impl FromStr for DaysTimeDuration {
    type Err = TemporalError;

    fn from_str(text: &str) -> Result<Self, TemporalError> {
        let mut scanner = Scanner::new(text);
        let sign = scanner.duration_start()?;
        let mut seconds = 0;
        let mut nanoseconds = 0;
        let mut parts = 0;
        if let Some(days) = scanner.part('D')? {
            seconds = scanner.add(seconds, days, 86_400);
            parts += 1;
        }
        if scanner.eat('T') {
            let before = parts;
            for (unit, length) in [('H', 3600), ('M', 60)] {
                if let Some(count) = scanner.part(unit)? {
                    seconds = scanner.add(seconds, count, length);
                    parts += 1;
                }
            }
            if let Some((count, fraction)) = scanner.seconds()? {
                seconds = scanner.add(seconds, count, 1);
                nanoseconds = fraction;
                parts += 1;
            }
            if parts == before {
                return Err(TemporalError::Invalid);
            }
        }
        if parts == 0 {
            return Err(TemporalError::Invalid);
        }
        scanner.end()?;
        let seconds = i64::try_from(sign * seconds).map_err(|_| TemporalError::OutOfRange)?;
        let nanoseconds = if sign < 0 { -nanoseconds } else { nanoseconds };
        // Less than a second of nanoseconds, so nothing is carried over.
        Ok(Self(SignedDuration::new(seconds, nanoseconds)))
    }
}

impl fmt::Display for DaysTimeDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = self.0.as_secs().unsigned_abs();
        let nanoseconds = self.0.subsec_nanos().unsigned_abs();
        if self.0.is_zero() {
            return f.write_str("PT0S");
        }
        if self.0.is_negative() {
            f.write_str("-")?;
        }
        f.write_str("P")?;
        let days = total / 86_400;
        if days != 0 {
            write!(f, "{days}D")?;
        }
        if total.is_multiple_of(86_400) && nanoseconds == 0 {
            return Ok(());
        }
        f.write_str("T")?;
        let (hours, minutes, seconds) = (total / 3600 % 24, total / 60 % 60, total % 60);
        if hours != 0 {
            write!(f, "{hours}H")?;
        }
        if minutes != 0 {
            write!(f, "{minutes}M")?;
        }
        if seconds != 0 || nanoseconds != 0 {
            write!(f, "{seconds}")?;
            write_fraction(f, nanoseconds)?;
            f.write_str("S")?;
        }
        Ok(())
    }
}

/// A duration of years and months, held as a number of months.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YearsMonthsDuration(pub(crate) i64);

impl YearsMonthsDuration {
    /// The whole months from `from` to `to`, negative if `to` is earlier. A
    /// month is complete when the day number is reached again, so January 31
    /// to February 28 is none.
    pub(crate) fn between(from: &Date, to: &Date) -> Self {
        let (from, to) = (from.0, to.0);
        let years = i64::from(to.year()) - i64::from(from.year());
        let months = years * 12 + i64::from(to.month()) - i64::from(from.month());
        let incomplete = match months.signum() {
            1 => to.day() < from.day(),
            -1 => to.day() > from.day(),
            _ => false,
        };
        Self(if incomplete {
            months - months.signum()
        } else {
            months
        })
    }
}

impl FromStr for YearsMonthsDuration {
    type Err = TemporalError;

    fn from_str(text: &str) -> Result<Self, TemporalError> {
        let mut scanner = Scanner::new(text);
        let sign = scanner.duration_start()?;
        let years = scanner.part('Y')?;
        let months = scanner.part('M')?;
        if years.is_none() && months.is_none() {
            return Err(TemporalError::Invalid);
        }
        let total = scanner.add(months.unwrap_or(0), years.unwrap_or(0), 12);
        scanner.end()?;
        i64::try_from(sign * total)
            .map(Self)
            .map_err(|_| TemporalError::OutOfRange)
    }
}

impl fmt::Display for YearsMonthsDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = self.0.unsigned_abs();
        if total == 0 {
            return f.write_str("P0M");
        }
        if self.0 < 0 {
            f.write_str("-")?;
        }
        f.write_str("P")?;
        let (years, months) = (total / 12, total % 12);
        if years != 0 {
            write!(f, "{years}Y")?;
        }
        if months != 0 {
            write!(f, "{months}M")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
enum Zone {
    Local,
    Offset(Offset),
    Named {
        zone: TimeZone,
        /// The offset, if the zone never had a transition. Looking for one is
        /// slow, so it is done once.
        fixed: Option<Offset>,
    },
}

impl Zone {
    fn named(zone: TimeZone) -> Self {
        let changes = zone.preceding(Timestamp::MAX).next().is_some();
        let fixed = (!changes).then(|| zone.to_offset(Timestamp::UNIX_EPOCH));
        Self::Named { zone, fixed }
    }

    /// The offset that is always in force: a written one, or that of a zone
    /// that never had a transition, such as `Etc/UTC`.
    fn fixed_offset(&self) -> Option<Offset> {
        match self {
            Self::Offset(offset) => Some(*offset),
            Self::Named { fixed, .. } => *fixed,
            Self::Local => None,
        }
    }

    fn changes_offset(&self) -> bool {
        matches!(self, Self::Named { fixed: None, .. })
    }
}

/// Zones are equal if they are written the same way. jiff's `==` also takes
/// aliases such as `Asia/Calcutta` and `Asia/Kolkata` for equal.
impl PartialEq for Zone {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local, Self::Local) => true,
            (Self::Offset(left), Self::Offset(right)) => left == right,
            (Self::Named { zone: left, .. }, Self::Named { zone: right, .. }) => {
                left.iana_name() == right.iana_name()
            }
            _ => false,
        }
    }
}

impl Eq for Zone {}

/// The same day `months` later, or the last day of a shorter month.
fn shift_months(date: civil::Date, months: i64) -> Option<civil::Date> {
    let months = Span::new().try_months(months).ok()?;
    date.checked_add(months).ok()
}

/// `local` moved by `duration` on the calendar.
fn shift_local(
    local: civil::DateTime,
    duration: SignedDuration,
    subtract: bool,
) -> Option<civil::DateTime> {
    if subtract {
        local.checked_sub(duration)
    } else {
        local.checked_add(duration)
    }
    .ok()
}

fn write_time(f: &mut fmt::Formatter<'_>, time: civil::Time) -> fmt::Result {
    let (hour, minute, second) = (time.hour(), time.minute(), time.second());
    write!(f, "{hour:02}:{minute:02}:{second:02}")?;
    write_fraction(f, time.subsec_nanosecond().unsigned_abs())
}

/// The decimal point and the nanoseconds without trailing zeros, or nothing.
fn write_fraction(f: &mut fmt::Formatter<'_>, nanoseconds: u32) -> fmt::Result {
    let mut fraction = nanoseconds;
    if fraction == 0 {
        return Ok(());
    }
    let mut width = 9;
    while fraction.is_multiple_of(10) {
        fraction /= 10;
        width -= 1;
    }
    write!(f, ".{fraction:0width$}")
}

fn write_zone(f: &mut fmt::Formatter<'_>, zone: &Zone) -> fmt::Result {
    match zone {
        Zone::Local => Ok(()),
        Zone::Offset(offset) => write_offset(f, *offset),
        // Only zones with an IANA name are accepted.
        Zone::Named { zone, .. } => write!(f, "@{}", zone.iana_name().unwrap_or_default()),
    }
}

fn write_offset(f: &mut fmt::Formatter<'_>, offset: Offset) -> fmt::Result {
    let total = offset.seconds();
    if total == 0 {
        return f.write_str("Z");
    }
    let sign = if total < 0 { '-' } else { '+' };
    let total = total.unsigned_abs();
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    write!(f, "{sign}{hours:02}:{minutes:02}")?;
    if seconds != 0 {
        write!(f, ":{seconds:02}")?;
    }
    Ok(())
}

fn write_date(f: &mut fmt::Formatter<'_>, date: civil::Date) -> fmt::Result {
    let sign = if date.year() < 0 { "-" } else { "" };
    let year = date.year().unsigned_abs();
    write!(f, "{sign}{year:04}-{:02}-{:02}", date.month(), date.day())
}

struct Scanner<'a> {
    /// The text that is still to be read.
    rest: &'a str,
    /// A part was well formed but cannot be represented. This is reported
    /// only if the whole text is well formed.
    out_of_range: bool,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            rest: text,
            out_of_range: false,
        }
    }

    fn eat(&mut self, expected: char) -> bool {
        match self.rest.strip_prefix(expected) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), TemporalError> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(TemporalError::Invalid)
        }
    }

    /// Checks that all the text is read and that its value can be represented.
    fn end(&self) -> Result<(), TemporalError> {
        if !self.rest.is_empty() {
            Err(TemporalError::Invalid)
        } else if self.out_of_range {
            Err(TemporalError::OutOfRange)
        } else {
            Ok(())
        }
    }

    /// The ASCII digits at the start, possibly none.
    fn digits(&mut self) -> &'a str {
        let length = self.rest.bytes().take_while(u8::is_ascii_digit).count();
        // ASCII digits are one byte each, so this is a character boundary.
        let (digits, rest) = self.rest.split_at(length);
        self.rest = rest;
        digits
    }

    /// A field of exactly two digits.
    fn two_digits(&mut self) -> Result<i8, TemporalError> {
        let digits = self.digits();
        match digits.len() {
            2 => digits.parse().map_err(|_| TemporalError::Invalid),
            _ => Err(TemporalError::Invalid),
        }
    }

    fn date(&mut self) -> Result<civil::Date, TemporalError> {
        let negative = self.eat('-');
        let digits = self.digits();
        // FEEL years have four to nine digits, without a leading zero beyond
        // four.
        let length = digits.len();
        if !(4..=9).contains(&length) || (length > 4 && digits.starts_with('0')) {
            return Err(TemporalError::Invalid);
        }
        let year: i32 = digits.parse().map_err(|_| TemporalError::Invalid)?;
        self.expect('-')?;
        let month = self.two_digits()?;
        self.expect('-')?;
        let day = self.two_digits()?;
        let year = if length > 4 {
            self.out_of_range = true;
            // The calendar repeats every 400 years, so this year has the same
            // days and lets the month and day be checked.
            2000 + year % 400
        } else if negative {
            -year
        } else {
            year
        };
        let year = i16::try_from(year).map_err(|_| TemporalError::Invalid)?;
        civil::Date::new(year, month, day).map_err(|_| TemporalError::Invalid)
    }

    /// The time, and whether it was written as `24:00:00` and so belongs to
    /// the next day.
    fn time(&mut self) -> Result<(civil::Time, bool), TemporalError> {
        let hour = self.two_digits()?;
        self.expect(':')?;
        let minute = self.two_digits()?;
        self.expect(':')?;
        let second = self.two_digits()?;
        let fraction = if self.eat('.') { self.fraction()? } else { 0 };
        let next_day = (hour, minute, second, fraction) == (24, 0, 0, 0);
        let hour = if next_day { 0 } else { hour };
        let time =
            civil::Time::new(hour, minute, second, fraction).map_err(|_| TemporalError::Invalid)?;
        Ok((time, next_day))
    }

    /// The digits after the decimal point, as nanoseconds.
    fn fraction(&mut self) -> Result<i32, TemporalError> {
        let digits = self.digits();
        if digits.is_empty() {
            return Err(TemporalError::Invalid);
        }
        let digits = match digits.get(..9) {
            Some(nanoseconds) if digits.len() > 9 => {
                self.out_of_range = true;
                nanoseconds
            }
            _ => digits,
        };
        format!("{digits:0<9}")
            .parse()
            .map_err(|_| TemporalError::Invalid)
    }

    /// The `P` that starts a duration, and the sign before it.
    fn duration_start(&mut self) -> Result<i128, TemporalError> {
        let sign = if self.eat('-') { -1 } else { 1 };
        self.expect('P')?;
        Ok(sign)
    }

    /// The next part of a duration, a count followed by `unit`. `None`, with
    /// nothing read, if the text does not continue so.
    fn part(&mut self, unit: char) -> Result<Option<i128>, TemporalError> {
        let start = self.rest;
        let digits = self.digits();
        if digits.is_empty() || !self.eat(unit) {
            self.rest = start;
            return Ok(None);
        }
        Ok(Some(self.count(digits)))
    }

    /// The last part of a duration, seconds with an optional fraction, as
    /// whole seconds and nanoseconds. `None` if no digit follows.
    fn seconds(&mut self) -> Result<Option<(i128, i32)>, TemporalError> {
        let digits = self.digits();
        if digits.is_empty() {
            return Ok(None);
        }
        // Unlike a time, a duration may have a point without digits.
        let fraction = if self.eat('.') && self.rest.starts_with(|c: char| c.is_ascii_digit()) {
            self.fraction()?
        } else {
            0
        };
        self.expect('S')?;
        Ok(Some((self.count(digits), fraction)))
    }

    /// The value of a count, which is a non-empty run of ASCII digits.
    fn count(&mut self, digits: &str) -> i128 {
        // Parsing such a run fails only if the number is too large.
        digits.parse().unwrap_or_else(|_| {
            self.out_of_range = true;
            0
        })
    }

    /// `total` and `count` units of `length` each.
    fn add(&mut self, total: i128, count: i128, length: i128) -> i128 {
        let sum = count
            .checked_mul(length)
            .and_then(|product| total.checked_add(product));
        sum.unwrap_or_else(|| {
            self.out_of_range = true;
            total
        })
    }

    /// `Z`, an offset, `@` and a zone name, or nothing.
    fn zone(&mut self) -> Result<Zone, TemporalError> {
        if self.eat('@') {
            self.zone_name()
        } else if self.rest.starts_with(['Z', '+', '-']) {
            self.offset().map(Zone::Offset)
        } else {
            Ok(Zone::Local)
        }
    }

    fn offset(&mut self) -> Result<Offset, TemporalError> {
        if self.eat('Z') {
            return Ok(Offset::UTC);
        }
        let sign = if self.eat('+') {
            1
        } else {
            self.expect('-')?;
            -1
        };
        let hours = i32::from(self.two_digits()?);
        self.expect(':')?;
        let minutes = i32::from(self.two_digits()?);
        let seconds = if self.eat(':') {
            i32::from(self.two_digits()?)
        } else {
            0
        };
        let total = hours * 3600 + minutes * 60 + seconds;
        if minutes >= 60 || seconds >= 60 || total > MAX_OFFSET {
            return Err(TemporalError::Invalid);
        }
        Offset::from_seconds(sign * total).map_err(|_| TemporalError::Invalid)
    }

    /// The zone named by all the text that is left.
    fn zone_name(&mut self) -> Result<Zone, TemporalError> {
        let name = std::mem::take(&mut self.rest);
        match ZONES.get(name) {
            // `Etc/Unknown` is in the database but has no name.
            Ok(zone) if zone.iana_name().is_some() => Ok(Zone::named(zone)),
            _ => Err(TemporalError::Invalid),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::{Debug, Display};

    use super::*;

    fn prints<T>(input: &str, expected: &str)
    where
        T: FromStr<Err = TemporalError> + Display,
    {
        let parsed = input.parse::<T>().map(|value| value.to_string());
        assert_eq!(parsed.as_deref(), Ok(expected), "{input:?}");
    }

    fn rejects<T>(error: TemporalError, inputs: &[&str])
    where
        T: FromStr<Err = TemporalError> + Debug + PartialEq,
    {
        for input in inputs {
            assert_eq!(input.parse::<T>(), Err(error.clone()), "{input:?}");
        }
    }

    #[test]
    fn dates_parse_and_print() {
        for text in [
            "2012-12-24",
            "-2017-12-31",
            "0000-01-01",
            "2024-02-29",
            "9999-12-31",
            "-9999-01-01",
        ] {
            prints::<Date>(text, text);
        }
        rejects::<Date>(
            TemporalError::Invalid,
            &[
                "",
                "998-01-01",
                "01211-12-31",
                "+2012-12-02",
                "2012-1-01",
                "2012-01-1",
                "2012-13-01",
                "2012-00-01",
                "2012-01-00",
                "2023-02-29",
                "2012-12-24Z",
                "2012-12-24T00:00:00",
                " 2012-12-24",
                "2012-12-24 ",
                "2012/12/24",
                "--2012-12-24",
                "２012-12-24",
                "2012-12-2é",
                "2012é12-24",
            ],
        );
    }

    #[test]
    fn times_parse_and_print() {
        for text in [
            "00:00:00",
            "23:59:59",
            "12:59:01.3",
            "07:20:00.000000001",
            "07:20:00Z",
            "07:20:00+02:00",
            "07:20:00-14:00",
            "07:20:00+01:02:03",
            "07:20:00@Europe/Berlin",
            "07:20:00@Etc/UTC",
            "07:20:00@UTC",
        ] {
            prints::<Time>(text, text);
        }
        for (input, printed) in [
            ("07:20:00.500", "07:20:00.5"),
            ("07:20:00.000", "07:20:00"),
            ("07:20:00+00:00", "07:20:00Z"),
            ("07:20:00-00:00", "07:20:00Z"),
            ("07:20:00+02:00:00", "07:20:00+02:00"),
            ("07:20:00@europe/berlin", "07:20:00@Europe/Berlin"),
            ("24:00:00", "00:00:00"),
            ("24:00:00.000Z", "00:00:00Z"),
        ] {
            prints::<Time>(input, printed);
        }
        rejects::<Time>(
            TemporalError::Invalid,
            &[
                "",
                "7:00:00",
                "07:20",
                "07:20:0",
                "23:59:60",
                "23:60:00",
                "25:00:00",
                "24:00:01",
                "24:01:00",
                "24:00:00.1",
                "07:20:00.",
                "07:20:00z",
                "07:20:00+19:00",
                "07:20:00+14:00:01",
                "07:20:00+5",
                "07:20:00+0100",
                "07:20:00+01:60",
                "07:20:00+01:00:60",
                "07:20:00+02:00@Europe/Paris",
                "07:20:00Z ",
                "07:20:00@",
                "07:20:00@Europe/Nowhere",
                "07:20:00@Etc/Unknown",
                "07:20:00@Europe/Berlin ",
                "07:20:00@Zürich",
                "07:20:00é",
                "07:20:00+é1:00",
            ],
        );
    }

    #[test]
    fn date_times_parse_and_print() {
        for text in [
            "2012-12-24T23:59:00",
            "2012-12-24T23:59:00.25",
            "-2017-12-31T11:22:33Z",
            "2012-12-24T23:59:00+02:00",
            "2012-12-24T23:59:00-00:30:15",
            "2012-12-24T23:59:00@Europe/Berlin",
            "2012-07-24T23:59:00@Asia/Calcutta",
            "2012-12-24T23:59:00@UTC",
        ] {
            prints::<DateTime>(text, text);
        }
        for (input, printed) in [
            ("2012-12-24", "2012-12-24T00:00:00"),
            ("-0001-01-01", "-0001-01-01T00:00:00"),
            ("2012-12-31T24:00:00", "2013-01-01T00:00:00"),
            ("2012-12-31T24:00:00+01:00", "2013-01-01T00:00:00+01:00"),
            ("2012-12-24T12:00:00-00:00", "2012-12-24T12:00:00Z"),
        ] {
            prints::<DateTime>(input, printed);
        }
        rejects::<DateTime>(
            TemporalError::Invalid,
            &[
                "",
                "2012-12-24T",
                "2012-12-24 23:59:00",
                "2012-12-24t23:59:00",
                "2012-12-24Z",
                "2012-12-24+01:00",
                "2012-12-24@Europe/Berlin",
                "2012-12-24T23:59",
                "2023-02-29T00:00:00",
                "2012-12-24T23:59:00+19:00",
                "2012-12-24T23:59:00+02:00@Europe/Paris",
                "2012-12-24T23:59:00@Etc/Unknown",
                "2012-12-24T23:59:00@",
                "23:59:00",
                "2012-12-24é",
            ],
        );
    }

    #[test]
    fn years_out_of_range() {
        let out_of_range = TemporalError::OutOfRange;
        rejects::<Date>(
            out_of_range.clone(),
            &[
                "10000-01-01",
                "99999-12-31",
                "-10000-01-01",
                "100000-02-29",
                "999999999-12-31",
            ],
        );
        rejects::<DateTime>(
            out_of_range.clone(),
            &[
                "99999-12-31",
                "99999-12-31T23:59:59@Europe/Berlin",
                "9999-12-31T24:00:00",
                "9999-12-31T24:00:00Z",
                "2012-12-24T23:59:59.0000000001",
            ],
        );
        rejects::<Time>(out_of_range, &["23:59:59.0000000001Z"]);
        rejects::<Date>(
            TemporalError::Invalid,
            &[
                "1000000000-01-01",
                "-1000000000-01-01",
                "010000-01-01",
                "99999-13-01",
                "99999-02-29",
                "99999-12-31x",
            ],
        );
        rejects::<DateTime>(
            TemporalError::Invalid,
            &[
                "99999-12-31T25:00:00",
                "99999-12-31T00:00:00+19:00",
                "2012-12-24T23:59:59.0000000001x",
                "9999-12-31T24:00:00xyz",
                "9999-12-31T24:00:00@Europe/Nowhere",
            ],
        );
    }

    #[test]
    fn first_and_last_day_work_in_every_zone() {
        for text in [
            "9999-12-31T23:59:59",
            "9999-12-31T23:59:59Z",
            "9999-12-31T23:59:59-14:00",
            "9999-12-31T23:59:59@Europe/Berlin",
            "-9999-01-01T00:00:00+14:00",
            "-9999-01-01T00:00:00@Europe/Berlin",
        ] {
            prints::<DateTime>(text, text);
        }
    }

    /// The printed value and its offset from UTC in seconds.
    fn local_and_offset(text: &str) -> (String, Option<i32>) {
        let value: DateTime = text.parse().expect("a valid date and time");
        (value.to_string(), value.offset.map(Offset::seconds))
    }

    #[test]
    fn berlin_gap_and_overlap() {
        for (input, local, offset) in [
            ("2026-03-29T01:59:59", "2026-03-29T01:59:59", 3600),
            ("2026-03-29T02:30:00", "2026-03-29T03:30:00", 7200),
            ("2026-10-25T02:30:00", "2026-10-25T02:30:00", 7200),
            ("2026-10-25T03:00:00", "2026-10-25T03:00:00", 3600),
        ] {
            assert_eq!(
                local_and_offset(&format!("{input}@Europe/Berlin")),
                (format!("{local}@Europe/Berlin"), Some(offset)),
                "{input}"
            );
        }
    }

    fn differ<T>(left: &str, right: &str)
    where
        T: FromStr<Err = TemporalError> + Debug + PartialEq,
    {
        assert_ne!(
            left.parse::<T>().expect("a valid value"),
            right.parse::<T>().expect("a valid value"),
        );
    }

    #[test]
    fn rust_equality_is_structural() {
        differ::<DateTime>("2012-12-24T12:00:00+01:00", "2012-12-24T11:00:00Z");
        differ::<DateTime>("2012-12-24T12:00:00Z", "2012-12-24T12:00:00@UTC");
        differ::<DateTime>(
            "2012-12-24T12:00:00@Asia/Calcutta",
            "2012-12-24T12:00:00@Asia/Kolkata",
        );
        differ::<Time>("12:00:00+01:00", "11:00:00Z");
        differ::<Time>("12:00:00Z", "12:00:00@UTC");
        differ::<Time>("12:00:00@Asia/Calcutta", "12:00:00@Asia/Kolkata");
        assert_eq!(
            "12:00:00@asia/kolkata".parse::<Time>(),
            "12:00:00@Asia/Kolkata".parse::<Time>()
        );
    }

    #[test]
    fn the_default_zone_is_utc() {
        assert_eq!(DefaultZone::default(), "Z".parse().unwrap());
        // A stored definition has this text (ADR-0063).
        for text in [
            "Z",
            "+05:30",
            "-00:01",
            "+01:02:03",
            "Etc/UTC",
            "Europe/Berlin",
        ] {
            prints::<DefaultZone>(text, text);
        }
        prints::<DefaultZone>("+00:00", "Z");
    }

    fn now(seconds: i64, nanoseconds: i32, zone: &str) -> Result<Now, TemporalError> {
        Now::new(seconds, nanoseconds, &zone.parse()?)
    }

    #[test]
    fn now_from_instant_and_zone() {
        // 2026-12-22T10:00:00Z
        let winter = 1_797_933_600;
        for (zone, text) in [
            ("Z", "2026-12-22T10:00:00.5Z"),
            ("+00:00", "2026-12-22T10:00:00.5Z"),
            ("UTC", "2026-12-22T10:00:00.5@UTC"),
            ("+02:00", "2026-12-22T12:00:00.5+02:00"),
            ("-14:00", "2026-12-21T20:00:00.5-14:00"),
            ("Europe/Berlin", "2026-12-22T11:00:00.5@Europe/Berlin"),
            ("Zulu", "2026-12-22T10:00:00.5@Zulu"),
        ] {
            let value = now(winter, 500_000_000, zone).map(|value| value.to_string());
            assert_eq!(value.as_deref(), Ok(text), "{zone}");
        }

        // 2026-10-25T01:30:00Z, the second time that Berlin shows 02:30.
        let overlap = now(1_792_891_800, 0, "Europe/Berlin").expect("in range");
        assert_eq!(overlap.to_string(), "2026-10-25T02:30:00@Europe/Berlin");
        assert_eq!(overlap.0.offset.map(Offset::seconds), Some(3600));

        rejects::<DefaultZone>(
            TemporalError::Invalid,
            &[
                "",
                "Europe/Nowhere",
                "Etc/Unknown",
                "@Europe/Berlin",
                "+19:00",
                "+02:00@Europe/Paris",
                "Z ",
                "local",
                "Zürich",
            ],
        );

        for zone in ["Z", "+14:00", "-14:00", "Europe/Berlin"] {
            for seconds in [i64::MIN, i64::MAX] {
                for nanoseconds in [i32::MIN, 0, i32::MAX] {
                    assert_eq!(
                        now(seconds, nanoseconds, zone),
                        Err(TemporalError::OutOfRange),
                        "{zone} {seconds} {nanoseconds}"
                    );
                }
            }
        }
    }

    #[test]
    fn days_time_durations_parse_and_normalize() {
        for text in [
            "P1D",
            "PT2H",
            "PT3M",
            "PT4S",
            "P1DT2H3M4S",
            "P1DT4S",
            "PT0S",
            "PT0.000000001S",
            "-P1DT2H3M4.5S",
            "-PT0.5S",
        ] {
            prints::<DaysTimeDuration>(text, text);
        }
        for (input, expected) in [
            ("PT24H", "P1D"),
            ("PT36H", "P1DT12H"),
            ("PT90M", "PT1H30M"),
            ("PT3661S", "PT1H1M1S"),
            ("-PT90000S", "-P1DT1H"),
            ("P0D", "PT0S"),
            ("-P0D", "PT0S"),
            ("PT0H0M0S", "PT0S"),
            ("PT0.S", "PT0S"),
            ("PT1.S", "PT1S"),
            ("PT0.100S", "PT0.1S"),
            ("P001D", "P1D"),
        ] {
            prints::<DaysTimeDuration>(input, expected);
        }
        rejects::<DaysTimeDuration>(
            TemporalError::Invalid,
            &[
                "", "-", "P", "-P", "P0", "PT", "P1DT", "P1H", "1D", "PT1D", "P1Y", "P1M", "P1W",
                "+P1D", "--P1D", "P-1D", "PT-1H", "p1d", "PT1M1H", "P1D1D", "PT.5S", "PT1.5M",
                "PT1", "PT1.5", "PT1..S", " P1D", "P1D ", "P１D",
            ],
        );
        rejects::<DaysTimeDuration>(
            TemporalError::OutOfRange,
            &["PT0.0000000001S", "PT1.1234567890S"],
        );
        assert_eq!("PT24H".parse::<DaysTimeDuration>(), "P1D".parse());
    }

    #[test]
    fn years_months_durations_parse_and_normalize() {
        for text in ["P1Y", "P1M", "P2Y6M", "P0M", "-P1Y2M"] {
            prints::<YearsMonthsDuration>(text, text);
        }
        for (input, expected) in [
            ("P26M", "P2Y2M"),
            ("-P12M", "-P1Y"),
            ("P1Y0M", "P1Y"),
            ("P0Y", "P0M"),
            ("-P0M", "P0M"),
            ("P0Y0M", "P0M"),
        ] {
            prints::<YearsMonthsDuration>(input, expected);
        }
        rejects::<YearsMonthsDuration>(
            TemporalError::Invalid,
            &[
                "", "P", "-P", "P1", "1Y", "P1W", "P1D", "P1Y1D", "PT1M", "P1YT", "P1M1Y", "P1.5Y",
                "P-1Y", "+P1Y", "p1y", "P1Y ",
            ],
        );
        assert_eq!("P12M".parse::<YearsMonthsDuration>(), "P1Y".parse());
    }

    #[test]
    fn duration_overflow_is_out_of_range() {
        let huge = "9".repeat(30);
        // Too long even for the type that a count is read into.
        let longer = "9".repeat(60);
        for count in [&huge, &longer] {
            for text in [
                format!("P{count}D"),
                format!("PT{count}H"),
                format!("PT{count}M"),
                format!("PT{count}S"),
                format!("-P1DT1H1M{count}.5S"),
            ] {
                rejects::<DaysTimeDuration>(TemporalError::OutOfRange, &[&text]);
            }
            for text in [
                format!("P{count}Y"),
                format!("P{count}M"),
                format!("-P1Y{count}M"),
            ] {
                rejects::<YearsMonthsDuration>(TemporalError::OutOfRange, &[&text]);
            }
        }
        // Counts that fit and whose products or sums do not.
        let most = i128::MAX;
        rejects::<DaysTimeDuration>(
            TemporalError::OutOfRange,
            &[
                &format!("P{most}D"),
                &format!("PT{most}H1S"),
                &format!("PT1H{most}S"),
                "P106751991167301D",
                "P106751991167300DT15H30M8S",
                "-P106751991167300DT15H30M9S",
            ],
        );
        rejects::<YearsMonthsDuration>(
            TemporalError::OutOfRange,
            &[
                &format!("P{most}Y"),
                &format!("P1Y{most}M"),
                "P768614336404564650Y8M",
                "-P768614336404564650Y9M",
            ],
        );

        // The extremes, one of which has no positive counterpart.
        for text in [
            "P106751991167300DT15H30M7.999999999S",
            "-P106751991167300DT15H30M8.999999999S",
        ] {
            prints::<DaysTimeDuration>(text, text);
        }
        prints::<DaysTimeDuration>("-PT9223372036854775808S", "-P106751991167300DT15H30M8S");
        for text in ["P768614336404564650Y7M", "-P768614336404564650Y8M"] {
            prints::<YearsMonthsDuration>(text, text);
        }

        // A malformed text is invalid even if a part of it also overflows.
        rejects::<DaysTimeDuration>(
            TemporalError::Invalid,
            &[
                &format!("P{huge}Dx"),
                &format!("PT{longer}H1"),
                &format!("PT{huge}S "),
                &format!("P{huge}DT"),
                &format!("P{huge}"),
                "PT0.0000000001Sx",
            ],
        );
        rejects::<YearsMonthsDuration>(
            TemporalError::Invalid,
            &[&format!("P{huge}Y1D"), &format!("P{longer}Mx")],
        );
    }
}

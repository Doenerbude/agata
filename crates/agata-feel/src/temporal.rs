//! FEEL dates and times (ENG-12, ADR-0035, ADR-0042).

use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use jiff::civil;
use jiff::tz::{AmbiguousOffset, Offset, TimeZone, TimeZoneDatabase};
use jiff::{SignedDuration, Timestamp};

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

/// A calendar date, without a time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Date(civil::Date);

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
    /// The value that `zone` shows `instant` after the start of 1970 UTC.
    /// `None` if that is beyond the calendar, or if `zone` is local.
    fn at(instant: SignedDuration, zone: Zone) -> Option<Self> {
        let offset = match &zone {
            Zone::Local => return None,
            Zone::Offset(offset) => *offset,
            Zone::Named(named) => {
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
    /// earlier one (ADR-0035).
    fn resolve(mut local: civil::DateTime, zone: Zone) -> Option<Self> {
        let offset = match &zone {
            Zone::Local => None,
            Zone::Offset(offset) => Some(*offset),
            Zone::Named(named) => Some(match named.to_ambiguous_zoned_datetime(local).offset() {
                AmbiguousOffset::Unambiguous { offset } => offset,
                AmbiguousOffset::Fold { before, .. } => before,
                AmbiguousOffset::Gap { before, after } => {
                    let gap = i64::from(after.seconds() - before.seconds());
                    local = local.checked_add(SignedDuration::from_secs(gap)).ok()?;
                    after
                }
            }),
        };
        Some(Self {
            local,
            zone,
            offset,
        })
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
                date = date.tomorrow().map_err(|_| TemporalError::OutOfRange)?;
            }
            zone = scanner.zone()?;
        }
        scanner.end()?;
        Self::resolve(date.to_datetime(time), zone).ok_or(TemporalError::OutOfRange)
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
}

impl fmt::Display for Now {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone)]
enum Zone {
    Local,
    Offset(Offset),
    Named(TimeZone),
}

/// Zones are equal if they are written the same way. jiff's `==` also takes
/// aliases such as `Asia/Calcutta` and `Asia/Kolkata` for equal.
impl PartialEq for Zone {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local, Self::Local) => true,
            (Self::Offset(left), Self::Offset(right)) => left == right,
            (Self::Named(left), Self::Named(right)) => left.iana_name() == right.iana_name(),
            _ => false,
        }
    }
}

impl Eq for Zone {}

fn write_time(f: &mut fmt::Formatter<'_>, time: civil::Time) -> fmt::Result {
    let (hour, minute, second) = (time.hour(), time.minute(), time.second());
    write!(f, "{hour:02}:{minute:02}:{second:02}")?;
    let mut fraction = time.subsec_nanosecond();
    if fraction == 0 {
        return Ok(());
    }
    let mut width = 9;
    while fraction % 10 == 0 {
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
        Zone::Named(zone) => write!(f, "@{}", zone.iana_name().unwrap_or_default()),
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
            Ok(zone) if zone.iana_name().is_some() => Ok(Zone::Named(zone)),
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
}

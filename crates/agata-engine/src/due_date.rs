//! The text of a due or follow-up date and of a timer (ADR-0047 points 4 and 6, ADR-0077). It has more forms than
//! a date and time of FEEL: those that Camunda 7.24.0 accepts and its models use.

use std::str::FromStr;

use agata_feel::{DateTime, Now, TemporalError};
use jiff::SignedDuration;

/// Longer than every date and time, also with a zone name.
pub(crate) const MAX_LEN: usize = 256;

/// The date and time that `text` names, seen from `now`.
pub(crate) fn read(text: &str, now: &Now) -> Result<DateTime, TemporalError> {
    let text = text.trim();
    if text.len() > MAX_LEN {
        return Err(TemporalError::Invalid);
    }
    if text.starts_with('P') {
        return shift(text, now);
    }
    text.parse().or_else(|error| match written_out(text) {
        Some(text) => text.parse(),
        None => Err(error),
    })
}

/// The date and time at the end of the duration `text` from `now` on. A date is no
/// duration, and no number has a minus: nobody waits for a time before now.
pub(crate) fn read_duration(text: &str, now: &Now) -> Result<DateTime, TemporalError> {
    let text = text.trim();
    if text.len() > MAX_LEN || text.contains('-') {
        return Err(TemporalError::Invalid);
    }
    shift(text, now)
}

/// `now` and the duration `text`, whose numbers can have signs.
fn shift(text: &str, now: &Now) -> Result<DateTime, TemporalError> {
    let Period {
        months,
        days,
        elapsed,
    } = text.parse()?;
    now.shifted(months, days, elapsed.as_nanos())
        .ok_or(TemporalError::OutOfRange)
}

/// `text` with the seconds of `10:00`, and with the colon and minutes of the offsets
/// `+0100` and `+01`, if one of them is missing. It can still be wrong elsewhere.
fn written_out(text: &str) -> Option<String> {
    let (date, rest) = text.split_once('T')?;
    let (time, zone) = rest.split_at(rest.find(['Z', '+', '-', '@']).unwrap_or(rest.len()));
    let seconds = match time.as_bytes() {
        [_, _, b':', _, _] => ":00",
        _ => "",
    };
    let digits = zone.strip_prefix(['+', '-']).unwrap_or_default();
    let zone = match digits.len() {
        2 => format!("{zone}:00"),
        4 if digits.is_ascii() => {
            let (hours, minutes) = zone.split_at(3);
            format!("{hours}:{minutes}")
        }
        _ if seconds.is_empty() => return None,
        _ => zone.to_owned(),
    };
    Some(format!("{date}T{time}{seconds}{zone}"))
}

/// An ISO 8601 duration as Camunda 7.24.0 reads it. Unlike one of FEEL, it can have all
/// units, and a sign for each number instead of one for the whole.
pub(crate) struct Period {
    pub months: i64,
    pub days: i64,
    pub elapsed: SignedDuration,
}

impl FromStr for Period {
    type Err = TemporalError;

    fn from_str(text: &str) -> Result<Self, TemporalError> {
        let text = text.strip_prefix('P').ok_or(TemporalError::Invalid)?;
        let (date, time) = match text.split_once(['T', 't']) {
            Some((_, "")) => return Err(TemporalError::Invalid),
            Some((date, time)) => (date, time),
            None if text.is_empty() => return Err(TemporalError::Invalid),
            None => (text, ""),
        };
        let mut parts = Parts {
            rest: date,
            out_of_range: false,
        };
        let years = parts.whole('Y')?;
        let months = parts.whole('M')?;
        let weeks = parts.whole('W')?;
        let days = parts.whole('D')?;
        parts.end()?;
        parts.rest = time;
        let hours = parts.whole('H')?;
        let minutes = parts.whole('M')?;
        let (seconds, nanoseconds) = parts.seconds()?;
        parts.end()?;
        if parts.out_of_range {
            return Err(TemporalError::OutOfRange);
        }
        // Each number has 32 bits, so nothing here overflows.
        let elapsed = SignedDuration::from_secs(hours * 3600 + minutes * 60 + seconds)
            .checked_add(SignedDuration::from_nanos(nanoseconds))
            .ok_or(TemporalError::OutOfRange)?;
        Ok(Self {
            months: years * 12 + months,
            days: weeks * 7 + days,
            elapsed,
        })
    }
}

/// Reads the parts of a duration, a number and its unit each.
struct Parts<'a> {
    rest: &'a str,
    /// A number was too large. This is reported only if the whole text is well formed.
    out_of_range: bool,
}

impl<'a> Parts<'a> {
    fn end(&self) -> Result<(), TemporalError> {
        match self.rest {
            "" => Ok(()),
            _ => Err(TemporalError::Invalid),
        }
    }

    /// The text before `unit`, if the next part has this unit. Otherwise nothing is read.
    fn part(&mut self, unit: char) -> Option<&'a str> {
        let end = self.rest.find(|c: char| c.is_ascii_alphabetic())?;
        let (number, rest) = self.rest.split_at(end);
        self.rest = rest.strip_prefix([unit, unit.to_ascii_lowercase()])?;
        Some(number)
    }

    /// The number of a part without a fraction; 0 if there is no such part.
    fn whole(&mut self, unit: char) -> Result<i64, TemporalError> {
        let Some(number) = self.part(unit) else {
            return Ok(0);
        };
        let (is_negative, digits) = sign(number);
        if digits.is_empty() {
            return Err(TemporalError::Invalid);
        }
        self.number(is_negative, digits)
    }

    /// The seconds and their fraction in nanoseconds, of which more digits are cut off.
    fn seconds(&mut self) -> Result<(i64, i64), TemporalError> {
        let Some(number) = self.part('S') else {
            return Ok((0, 0));
        };
        let (is_negative, digits) = sign(number);
        let (digits, fraction) = digits.split_once(['.', ',']).unwrap_or((digits, ""));
        if digits.is_empty() && (is_signed(number) || fraction.is_empty()) {
            return Err(TemporalError::Invalid);
        }
        let seconds = match digits {
            "" => 0,
            digits => self.number(is_negative, digits)?,
        };
        if !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return Err(TemporalError::Invalid);
        }
        let fraction = format!("{fraction:0<9}");
        let nanoseconds = fraction.get(..9).unwrap_or_default();
        Ok((seconds, self.number(is_negative, nanoseconds)?))
    }

    /// A number of 32 bits, as in Camunda 7.
    fn number(&mut self, is_negative: bool, digits: &str) -> Result<i64, TemporalError> {
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(TemporalError::Invalid);
        }
        let number = digits.parse::<i32>().unwrap_or_else(|_| {
            self.out_of_range = true;
            0
        });
        let number = i64::from(number);
        Ok(if is_negative { -number } else { number })
    }
}

fn is_signed(number: &str) -> bool {
    number.starts_with(['+', '-'])
}

/// Whether `number` is negative, and what follows its sign.
fn sign(number: &str) -> (bool, &str) {
    let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
    (number.starts_with('-'), digits)
}

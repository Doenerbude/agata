//! Retry cycles of jobs (JOB-5, ADR-0066 point 5).

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use jiff::{Span, civil};

/// The longest text of a retry cycle.
const MAX_LEN: usize = 1024;
const MAX_ATTEMPTS: u32 = 10_000;
pub(crate) const LEAST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(365 * 24 * 60 * 60);
/// A pause has no date that it starts at, so months and years count from this one: `P1M`
/// is 31 days, and `P2M` 59.
const REFERENCE: civil::Date = civil::date(2026, 1, 1);

/// How often a job is tried, and how long it pauses in between.
///
/// `R3/PT5M` are 3 attempts with 5 minutes in between. `PT1M,PT10M` are pauses, so
/// also 3 attempts. As in Camunda 7 (`ParseUtil.parseRetryIntervals`), also with
/// commas at the end, `R0` for one attempt and empty entries, but without a start or
/// end date. Unlike there, there are at most 10,000 attempts and a pause is at least
/// 1 second; [`changes`](Self::changes) says where that applies.
#[derive(Clone, PartialEq, Eq)]
pub struct RetryCycle {
    /// As it was written, without the space around it.
    text: String,
    attempts: u32,
    /// At least one.
    pauses: Vec<Duration>,
    /// There were more attempts than [`MAX_ATTEMPTS`], or no number.
    capped: bool,
    /// A pause was shorter than [`LEAST_PAUSE`].
    raised: bool,
}

/// Why a text is no [`RetryCycle`]. The messages do not have the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RetryCycleError {
    #[error("it is longer than {MAX_LEN} bytes")]
    TooLong,
    #[error("it is neither like R3/PT5M nor a list of durations like PT1M,PT10M")]
    Invalid,
    #[error("the number of attempts is not a whole number")]
    Attempts,
    #[error("a pause is negative or longer than 365 days")]
    Pause,
}

impl RetryCycle {
    /// The text that it was made of.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// What the text has that is changed, without its values.
    pub fn changes(&self) -> impl Iterator<Item = &'static str> {
        [
            (self.capped, "there are at most 10000 attempts"),
            (self.raised, "a pause shorter than 1 second is 1 second"),
        ]
        .into_iter()
        .filter_map(|(applies, change)| applies.then_some(change))
    }

    /// All attempts, with the first one.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// The pause after a failure that has left so many attempts. After somebody has
    /// set more attempts than the cycle has, it is the first pause, as in Camunda 7
    /// (`DefaultJobRetryCmd`).
    pub fn pause(&self, left: u32) -> Duration {
        let last = self.pauses.len().saturating_sub(1);
        let index = self.pauses.len().saturating_sub(left as usize).min(last);
        self.pauses.get(index).copied().unwrap_or(LEAST_PAUSE)
    }
}

impl Default for RetryCycle {
    /// `PT10S,PT1M`
    fn default() -> Self {
        Self {
            text: "PT10S,PT1M".into(),
            attempts: 3,
            pauses: vec![Duration::from_secs(10), Duration::from_secs(60)],
            capped: false,
            raised: false,
        }
    }
}

/// Without the text, which can come from a variable.
impl fmt::Debug for RetryCycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RetryCycle")
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

impl FromStr for RetryCycle {
    type Err = RetryCycleError;

    fn from_str(text: &str) -> Result<Self, RetryCycleError> {
        let text = text.trim();
        if text.len() > MAX_LEN {
            return Err(RetryCycleError::TooLong);
        }
        // Camunda 7 drops empty entries at the end (`String.split`).
        let entries = text.trim_end_matches(',');
        if entries.is_empty() {
            return Err(RetryCycleError::Invalid);
        }
        let (mut capped, mut raised) = (false, false);
        let mut pause = |text: &str| {
            let (pause, short) = parse_pause(text)?;
            raised |= short;
            Ok::<_, RetryCycleError>(pause)
        };
        let (attempts, pauses) = if let Some(rest) = entries.strip_prefix('R') {
            let (number, rest) = rest.split_once('/').ok_or(RetryCycleError::Invalid)?;
            // `parse` would also take a sign.
            if !number.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(RetryCycleError::Attempts);
            }
            // Without a number, or with one beyond `u32`, there is no end.
            let number = number.parse().ok().filter(|n| *n <= MAX_ATTEMPTS);
            capped = number.is_none();
            // `R0` is one attempt.
            let attempts = number.unwrap_or(MAX_ATTEMPTS).max(1);
            (attempts, vec![pause(rest)?])
        } else {
            // An empty entry is an attempt without a pause in Camunda 7.
            let pauses = entries.split(',').map(|entry| match entry.trim() {
                "" => pause("PT0S"),
                entry => pause(entry),
            });
            let pauses = pauses.collect::<Result<Vec<_>, _>>()?;
            // The length of the text limits it.
            let pauses_len = u32::try_from(pauses.len()).unwrap_or(MAX_ATTEMPTS);
            (pauses_len.saturating_add(1).min(MAX_ATTEMPTS), pauses)
        };
        Ok(Self {
            text: text.to_owned(),
            attempts,
            pauses,
            capped,
            raised,
        })
    }
}

/// The pause, and whether it was shorter than [`LEAST_PAUSE`].
fn parse_pause(text: &str) -> Result<(Duration, bool), RetryCycleError> {
    // `jiff` also reads a sign and forms like `5 minutes`.
    if !text.starts_with('P') {
        return Err(RetryCycleError::Invalid);
    }
    let span: Span = text.parse().map_err(|_| RetryCycleError::Invalid)?;
    let pause = span.to_duration(REFERENCE).ok();
    let pause = pause
        .and_then(|pause| Duration::try_from(pause).ok())
        .filter(|pause| *pause <= LONGEST_PAUSE)
        .ok_or(RetryCycleError::Pause)?;
    Ok((pause.max(LEAST_PAUSE), pause < LEAST_PAUSE))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{RetryCycle, RetryCycleError as E};

    const SHORT_PAUSE: &str = "a pause shorter than 1 second is 1 second";
    const TOO_MANY: &str = "there are at most 10000 attempts";

    fn changes(text: &str) -> Vec<&'static str> {
        let cycle: RetryCycle = text.parse().expect("a cycle");
        cycle.changes().collect()
    }

    /// The attempts, and the pause after each one but the last.
    fn seconds(text: &str) -> (u32, Vec<u64>) {
        let cycle: RetryCycle = text.parse().expect("a cycle");
        let pauses = (1..cycle.attempts()).rev();
        let pauses = pauses.map(|left| cycle.pause(left).as_secs()).collect();
        (cycle.attempts(), pauses)
    }

    #[test]
    fn cycles_mean_the_same_as_in_camunda_7() {
        for (text, attempts, pauses) in [
            ("R3/PT5M", 3, vec![300, 300]),
            ("R1/PT5M", 1, vec![]),
            (" R2/P1D ", 2, vec![86_400]),
            ("PT5M", 2, vec![300]),
            ("PT1M,PT10M", 3, vec![60, 600]),
            ("PT1M, PT10M ,P1M", 4, vec![60, 600, 31 * 86_400]),
        ] {
            assert_eq!(seconds(text), (attempts, pauses), "{text}");
        }
        assert_eq!(seconds("PT10S,PT1M"), (3, vec![10, 60]));
        let default = RetryCycle::default();
        assert_eq!(Ok(default.clone()), default.as_str().parse());
    }

    #[test]
    fn more_attempts_than_the_cycle_has_begin_with_the_first_pause() {
        let cycle: RetryCycle = "PT1M,PT10M".parse().expect("a cycle");
        let pauses = [0, 1, 2, 3, 100].map(|left| cycle.pause(left).as_secs());
        assert_eq!(pauses, [600, 600, 60, 60, 60]);
    }

    #[test]
    fn a_comma_at_the_end_is_no_pause() {
        for (text, attempts, pauses) in [
            ("PT5M,", 2, vec![300]),
            ("PT5M,,,", 2, vec![300]),
            ("PT1M,PT10M,", 3, vec![60, 600]),
            ("R3/PT5M,", 3, vec![300, 300]),
        ] {
            assert_eq!(seconds(text), (attempts, pauses), "{text}");
            assert_eq!(changes(text), [""; 0], "{text}");
        }
    }

    /// Camunda 7 counts each of these as an attempt, with no pause.
    #[test]
    fn empty_entries_before_the_end_are_the_shortest_pause() {
        for (text, attempts, pauses) in [
            (",PT5M", 3, vec![1, 300]),
            (",,PT5M", 4, vec![1, 1, 300]),
            ("PT5M,,PT1M", 4, vec![300, 1, 60]),
            ("PT5M, ,", 3, vec![300, 1]),
        ] {
            assert_eq!(seconds(text), (attempts, pauses), "{text}");
            assert_eq!(changes(text), [SHORT_PAUSE], "{text}");
        }
    }

    #[test]
    fn a_pause_under_a_second_is_a_second() {
        for (text, attempts, pauses) in [
            ("R3/PT0S", 3, vec![1, 1]),
            ("PT0.999S", 2, vec![1]),
            ("P0D,PT1M", 3, vec![1, 60]),
        ] {
            assert_eq!(seconds(text), (attempts, pauses), "{text}");
            assert_eq!(changes(text), [SHORT_PAUSE], "{text}");
        }
        assert_eq!(changes("PT1S"), [""; 0]);
    }

    #[test]
    fn repetitions_without_a_number_or_with_too_large_one_are_the_most() {
        let huge = format!("R{}/PT5M", "9".repeat(1_000));
        for text in [
            "R/PT5M",
            "R10001/PT5M",
            "R4294967296/PT5M",
            "R99999999999999999999999/PT5M",
            huge.as_str(),
        ] {
            let cycle: RetryCycle = text.parse().expect("a cycle");
            assert_eq!(cycle.attempts(), 10_000, "{text}");
            assert_eq!(cycle.pause(1).as_secs(), 300, "{text}");
            assert_eq!(changes(text), [TOO_MANY], "{text}");
        }
        assert_eq!(changes("R10000/PT1S"), [""; 0]);
        assert_eq!(changes("R/PT0S"), [TOO_MANY, SHORT_PAUSE]);
    }

    /// `R0` is one attempt, as in Camunda 7.
    #[test]
    fn no_repetition_is_one_attempt() {
        for text in ["R0/PT5M", "R00/PT5M", "R000000000000000000000/PT5M"] {
            assert_eq!(seconds(text), (1, vec![]), "{text}");
            assert_eq!(changes(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn mistakes_and_limits() {
        for (text, error) in [
            ("", E::Invalid),
            (",", E::Invalid),
            (",,,", E::Invalid),
            ("R3", E::Invalid),
            ("R3/", E::Invalid),
            ("R3/,", E::Invalid),
            ("R3/5M", E::Invalid),
            ("5 minutes", E::Invalid),
            ("-PT5M", E::Invalid),
            (",R3/PT5M", E::Invalid),
            ("PT5M,R3/PT5M", E::Invalid),
            ("R3/PT5M,PT1M", E::Invalid),
            ("R3/PT5M, ,", E::Invalid),
            ("R3/2026-01-01T00:00:00Z/PT5M", E::Invalid),
            ("R3/PT5M/2026-01-01T00:00:00Z", E::Invalid),
            ("2026-01-01T00:00:00Z", E::Invalid),
            ("R-1/PT5M", E::Attempts),
            ("R+1/PT5M", E::Attempts),
            ("R 3/PT5M", E::Attempts),
            ("P366D", E::Pause),
            ("P9999Y", E::Pause),
        ] {
            assert_eq!(text.parse::<RetryCycle>(), Err(error), "{text}");
        }
        let long = vec!["PT1S"; 1_000].join(",");
        assert_eq!(long.parse::<RetryCycle>(), Err(E::TooLong));
        let commas = format!("PT1S{}", ",".repeat(1_021));
        assert_eq!(commas.parse::<RetryCycle>(), Err(E::TooLong));
        let most = format!("{}PT1S", ",".repeat(1_020));
        assert_eq!(seconds(&most).0, 1_022);
        assert_eq!(seconds("R10000/PT1S").0, 10_000);
        assert_eq!(seconds("P365D").1, [365 * 86_400]);
    }

    #[test]
    fn debug_output_leaves_out_the_text() {
        let cycle: RetryCycle = "PT1M,PT1234S".parse().expect("a cycle");
        assert!(!format!("{cycle:?}").contains("1234"));
        assert_eq!(cycle.pause(1), Duration::from_secs(1234));
    }
}

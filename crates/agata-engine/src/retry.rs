//! Retry cycles of jobs (JOB-5, ADR-0066 point 5).

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use jiff::{Span, civil};

/// The longest text of a retry cycle.
const MAX_LEN: usize = 1024;
const MAX_ATTEMPTS: u32 = 10_000;
const LEAST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(365 * 24 * 60 * 60);
/// A pause has no date that it starts at, so months and years count from this one: `P1M`
/// is 31 days, and `P2M` 59.
const REFERENCE: civil::Date = civil::date(2026, 1, 1);

/// How often a job is tried, and how long it pauses in between.
///
/// `R3/PT5M` are 3 attempts with 5 minutes in between. `PT1M,PT10M` are pauses, so
/// also 3 attempts. As in Camunda 7 (`ParseUtil.parseRetryIntervals`), but without
/// repetitions that have no end and without a start or end date.
#[derive(Clone, PartialEq, Eq)]
pub struct RetryCycle {
    /// As it was written, without the space around it.
    text: String,
    attempts: u32,
    /// At least one.
    pauses: Vec<Duration>,
}

/// Why a text is no [`RetryCycle`]. The messages do not have the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RetryCycleError {
    #[error("it is longer than {MAX_LEN} bytes")]
    TooLong,
    #[error("it is neither like R3/PT5M nor a list of durations like PT1M,PT10M")]
    Invalid,
    #[error("the number of attempts is not a whole number from 1 to {MAX_ATTEMPTS}")]
    Attempts,
    #[error("a pause is shorter than 1 second or longer than 365 days")]
    Pause,
}

impl RetryCycle {
    /// The text that it was made of.
    pub fn as_str(&self) -> &str {
        &self.text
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
        let (attempts, pauses) = if let Some(rest) = text.strip_prefix('R') {
            let (attempts, pause) = rest.split_once('/').ok_or(RetryCycleError::Invalid)?;
            // `parse` would also take a sign.
            if !attempts.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(RetryCycleError::Attempts);
            }
            let attempts = attempts.parse().map_err(|_| RetryCycleError::Attempts)?;
            (attempts, vec![parse_pause(pause)?])
        } else {
            let pauses = text.split(',').map(|pause| parse_pause(pause.trim()));
            let pauses = pauses.collect::<Result<Vec<_>, _>>()?;
            // The length of the text limits it.
            let pauses_len = u32::try_from(pauses.len()).unwrap_or(MAX_ATTEMPTS);
            (pauses_len + 1, pauses)
        };
        if !(1..=MAX_ATTEMPTS).contains(&attempts) {
            return Err(RetryCycleError::Attempts);
        }
        Ok(Self {
            text: text.to_owned(),
            attempts,
            pauses,
        })
    }
}

fn parse_pause(text: &str) -> Result<Duration, RetryCycleError> {
    // `jiff` also reads a sign and forms like `5 minutes`.
    if !text.starts_with('P') {
        return Err(RetryCycleError::Invalid);
    }
    let span: Span = text.parse().map_err(|_| RetryCycleError::Invalid)?;
    let pause = span.to_duration(REFERENCE).ok();
    pause
        .and_then(|pause| Duration::try_from(pause).ok())
        .filter(|pause| (LEAST_PAUSE..=LONGEST_PAUSE).contains(pause))
        .ok_or(RetryCycleError::Pause)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{RetryCycle, RetryCycleError as E};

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
    fn mistakes_and_limits() {
        for (text, error) in [
            ("", E::Invalid),
            ("R3", E::Invalid),
            ("R3/", E::Invalid),
            ("R3/5M", E::Invalid),
            ("5 minutes", E::Invalid),
            ("-PT5M", E::Invalid),
            ("PT5M,", E::Invalid),
            ("PT5M,R3/PT5M", E::Invalid),
            ("R3/PT5M,PT1M", E::Invalid),
            ("R3/2026-01-01T00:00:00Z/PT5M", E::Invalid),
            ("R/PT5M", E::Attempts),
            ("R0/PT5M", E::Attempts),
            ("R-1/PT5M", E::Attempts),
            ("R+1/PT5M", E::Attempts),
            ("R10001/PT5M", E::Attempts),
            ("R99999999999/PT5M", E::Attempts),
            ("R3/PT0S", E::Pause),
            ("PT0.999S", E::Pause),
            ("P366D", E::Pause),
            ("P9999Y", E::Pause),
        ] {
            assert_eq!(text.parse::<RetryCycle>(), Err(error), "{text}");
        }
        let long = vec!["PT1S"; 1_000].join(",");
        assert_eq!(long.parse::<RetryCycle>(), Err(E::TooLong));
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

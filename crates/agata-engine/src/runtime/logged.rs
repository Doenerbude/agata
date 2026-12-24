//! What the log has named already.

use std::collections::HashSet;
use std::hash::Hash;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How many things are remembered. Then it starts again.
const REMEMBERED: usize = 10_000;

/// Remembers what was logged, so that many requests with the same problem do not
/// fill the log.
pub(super) struct Logged<T> {
    known: Mutex<(HashSet<T>, Instant)>,
    /// Everything is new again after this time.
    period: Duration,
}

/// Names everything once.
impl<T> Default for Logged<T> {
    fn default() -> Self {
        Self::again_after(Duration::MAX)
    }
}

impl<T> Logged<T> {
    pub(super) fn again_after(period: Duration) -> Self {
        Self {
            known: Mutex::new((HashSet::new(), Instant::now())),
            period,
        }
    }
}

impl<T: Eq + Hash> Logged<T> {
    /// Whether the log has not named it yet.
    pub(super) fn is_new(&self, what: T) -> bool {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let (logged, since) = &mut *known;
        if logged.len() >= REMEMBERED || since.elapsed() >= self.period {
            logged.clear();
            *since = Instant::now();
        }
        logged.insert(what)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Logged, REMEMBERED};

    #[test]
    fn everything_is_new_once_and_the_memory_is_limited() {
        let logged = Logged::default();
        assert!(logged.is_new(0));
        assert!(!logged.is_new(0));
        for number in 1..REMEMBERED {
            assert!(logged.is_new(number));
        }
        assert!(logged.is_new(REMEMBERED));
        assert!(logged.is_new(0), "it has started again");
    }

    #[test]
    fn a_problem_that_lasts_is_named_again() {
        let logged = Logged::again_after(Duration::ZERO);
        assert!(logged.is_new(0));
        assert!(logged.is_new(0));
    }
}

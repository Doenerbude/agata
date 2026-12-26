//! How the connections of a node are divided, so that nobody waits for a connection
//! while others hold more than their part (plan, section 2.7).

use std::sync::Arc;

use tokio::sync::Semaphore;

/// The places for everything besides the commands that have a database slot. Together
/// they are never more than the connections that the slots leave, unless those are none.
/// Then there is one place, and its user waits in the queue of the pool.
///
/// | Connections left | `Cancel` | Reads | Fetches | Lock changes | Messages, looks | Health | Acquiring jobs |
/// |---|---|---|---|---|---|---|---|
/// | 0 or 1 | one for all | | | | | | |
/// | 2 | A | B | B | A | A | A | A |
/// | 3 | 1 | B | B | A | A | A | A |
/// | 4 | 1 | 1 | 1 | A | A | A | A |
/// | 5 | 2 | 1 | 1 | A | A | A | A |
/// | 6 | 2 | 1 | 1 | 1 | A | A | A |
/// | 7 or 8 | 2 | the rest | 1 | 1 | A | 1 | A |
/// | more | 2 | the rest | a quarter of what the others leave | 1 | 1 | 1 | 1 |
///
/// Those with the same letter share one place.
#[derive(Clone)]
pub(crate) struct Places {
    /// How many places `cancels` has.
    pub all_cancels: u32,
    pub cancels: Arc<Semaphore>,
    /// Also for deployments and for loading definitions.
    pub reads: Arc<Semaphore>,
    /// Of external tasks, which can take as long as a read.
    pub fetches: Arc<Semaphore>,
    /// They are short, and a fetch must not hold up a worker that wants to keep its
    /// task.
    pub lock_changes: Arc<Semaphore>,
    /// For the messages of this node to others, and for looking for tasks.
    pub background: Arc<Semaphore>,
    pub health: Arc<Semaphore>,
    /// For acquiring jobs. Running them takes a database slot of the commands.
    pub jobs: Arc<Semaphore>,
}

impl Places {
    /// `left` are the connections that commands do not use.
    pub fn new(left: u32) -> Self {
        let places = |count: u32| Arc::new(Semaphore::new(count as usize));
        let slow = places(1);
        let all_cancels = if left >= 5 { 2 } else { 1 };
        let cancels = if left >= 2 {
            places(all_cancels)
        } else {
            slow.clone()
        };
        let short = if left >= 3 {
            places(1)
        } else {
            cancels.clone()
        };
        // Two for `Cancel` and three or four that are alone.
        let rest = left.saturating_sub(if left >= 9 { 6 } else { 5 }).max(2);
        let for_fetches = (rest / 4).max(1);
        let (reads, fetches) = if left >= 4 {
            (places(rest - for_fetches), places(for_fetches))
        } else {
            (slow.clone(), slow)
        };
        let alone = |least| {
            if left >= least {
                places(1)
            } else {
                short.clone()
            }
        };
        Self {
            all_cancels,
            cancels,
            reads,
            fetches,
            lock_changes: alone(6),
            health: alone(7),
            jobs: alone(9),
            background: short,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::Places;

    /// All places, each shared one only once.
    fn count(places: &Places) -> usize {
        let all = [
            &places.cancels,
            &places.reads,
            &places.fetches,
            &places.lock_changes,
            &places.background,
            &places.health,
            &places.jobs,
        ];
        assert_eq!(
            places.cancels.available_permits(),
            places.all_cancels as usize
        );
        assert!(all.iter().all(|places| places.available_permits() > 0));
        let different: HashMap<_, _> = all
            .into_iter()
            .map(|places| (Arc::as_ptr(places), places.available_permits()))
            .collect();
        different.values().sum()
    }

    #[test]
    fn all_places_together_are_the_connections_that_are_left() {
        assert_eq!(count(&Places::new(0)), 1, "it waits for the pool");
        for left in 1..=1_000 {
            assert_eq!(count(&Places::new(left)), left as usize, "{left}");
        }
    }

    #[test]
    fn by_default_there_is_one_place_for_fetching() {
        // 12 of 20 connections are for commands.
        let places = Places::new(8);
        assert_eq!(places.fetches.available_permits(), 1);
        assert_eq!(places.reads.available_permits(), 2);
        assert_eq!(places.cancels.available_permits(), 2);
    }
}

//! The order of the commands of one node that found their instance locked
//! (ADR-0064 point 3).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use uuid::Uuid;

/// How many commands of one node can wait for the same instance, besides a
/// `Cancel`.
const MAX_WAITING: usize = 100;

/// The same for a `Cancel`: a second one has nothing to do if the first one works.
const MAX_CANCELING: usize = 3;

/// The queues of all instances that commands of this node wait for. In each, only
/// the first command tries to lock the instance, and at most one `Cancel`, which
/// goes before all others.
#[derive(Default)]
pub(super) struct Turns(Mutex<HashMap<Uuid, Queue>>);

struct Queue {
    /// With one place each.
    others: Arc<Semaphore>,
    cancels: Arc<Semaphore>,
    /// How many `Cancel`s are here.
    canceling: watch::Sender<usize>,
    members: usize,
}

/// A place in a queue. The queue goes with its last member.
pub(super) struct Turn {
    turns: Arc<Turns>,
    instance: Uuid,
    is_cancel: bool,
    /// Set as soon as it is the first one.
    first: Option<OwnedSemaphorePermit>,
}

impl Turns {
    /// `None` if too many wait already.
    pub(super) fn join(self: &Arc<Self>, instance: Uuid, is_cancel: bool) -> Option<Turn> {
        let mut queues = self.lock();
        let queue = queues.entry(instance).or_insert_with(|| Queue {
            others: Arc::new(Semaphore::new(1)),
            cancels: Arc::new(Semaphore::new(1)),
            canceling: watch::Sender::new(0),
            members: 0,
        });
        let canceling = *queue.canceling.borrow();
        // A full queue has members, so none is left behind empty.
        if is_cancel {
            if canceling >= MAX_CANCELING {
                return None;
            }
            queue.canceling.send_replace(canceling + 1);
        } else if queue.members - canceling >= MAX_WAITING {
            return None;
        }
        queue.members += 1;
        Some(Turn {
            turns: self.clone(),
            instance,
            is_cancel,
            first: None,
        })
    }

    /// Whether a command waits for any instance.
    pub(super) fn is_anybody_waiting(&self) -> bool {
        !self.lock().is_empty()
    }

    /// Whether a command has to give back the instance that it has just locked,
    /// because others have waited longer. `is_first` says that it has its turn.
    pub(super) fn goes_after_others(&self, instance: Uuid, is_first: bool) -> bool {
        self.lock()
            .get(&instance)
            .is_some_and(|queue| !is_first || *queue.canceling.borrow() > 0)
    }

    /// Nothing panics while it holds the lock.
    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Queue>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Turn {
    /// Waits until this is the first one of its kind, and until no `Cancel` is
    /// left. It can be called again, and dropping the future loses nothing but the
    /// place among those that wait.
    pub(super) async fn wait(&mut self) {
        let (kind, mut canceling) = {
            let queues = self.turns.lock();
            // It is there as long as it has a member.
            let Some(queue) = queues.get(&self.instance) else {
                return;
            };
            let kind = if self.is_cancel {
                &queue.cancels
            } else {
                &queue.others
            };
            (kind.clone(), queue.canceling.subscribe())
        };
        if self.first.is_none() {
            self.first = kind.acquire_owned().await.ok();
        }
        if !self.is_cancel {
            let _ = canceling.wait_for(|count| *count == 0).await;
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut queues = self.turns.lock();
        if let Some(queue) = queues.get_mut(&self.instance) {
            queue.members -= 1;
            if self.is_cancel {
                queue.canceling.send_modify(|count| *count -= 1);
            }
            if queue.members == 0 {
                queues.remove(&self.instance);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::{Context, Waker};

    use uuid::Uuid;

    use super::{MAX_CANCELING, MAX_WAITING, Turn, Turns};

    const ID: Uuid = Uuid::from_u128(1);

    fn is_first(turn: &mut Turn) -> bool {
        let mut context = Context::from_waker(Waker::noop());
        pin!(turn.wait()).poll(&mut context).is_ready()
    }

    #[test]
    fn one_is_first_and_a_cancel_goes_before_it() {
        let turns = Arc::new(Turns::default());
        assert!(!turns.goes_after_others(ID, false), "nobody waits");
        assert!(!turns.is_anybody_waiting());
        let mut first = turns.join(ID, false).expect("a place");
        let mut second = turns.join(ID, false).expect("a place");
        assert!(is_first(&mut first));
        assert!(is_first(&mut first), "it stays the first one");
        assert!(!is_first(&mut second));
        assert!(turns.is_anybody_waiting());
        assert!(turns.goes_after_others(ID, false));
        assert!(!turns.goes_after_others(ID, true));
        assert!(!turns.goes_after_others(Uuid::from_u128(2), false));

        let mut cancel = turns.join(ID, true).expect("a place");
        let mut another = turns.join(ID, true).expect("a place");
        assert!(turns.goes_after_others(ID, true));
        assert!(!is_first(&mut first));
        assert!(is_first(&mut cancel));
        assert!(!is_first(&mut another));
        drop(cancel);
        assert!(is_first(&mut another));
        assert!(!is_first(&mut first));
        drop(another);
        assert!(is_first(&mut first));
        drop(first);
        assert!(is_first(&mut second));
        drop(second);
        assert!(!turns.goes_after_others(ID, false));
        assert!(turns.lock().is_empty());
    }

    #[test]
    fn a_queue_has_an_end_and_another_one_for_a_cancel() {
        let turns = Arc::new(Turns::default());
        let cancel = turns.join(ID, true).expect("a place");
        let all: Vec<_> = (0..MAX_WAITING).map(|_| turns.join(ID, false)).collect();
        assert!(all.iter().all(Option::is_some));
        assert!(turns.join(ID, false).is_none());
        let cancels: Vec<_> = (1..MAX_CANCELING).map(|_| turns.join(ID, true)).collect();
        assert!(cancels.iter().all(Option::is_some));
        assert!(turns.join(ID, true).is_none());
        assert!(turns.join(Uuid::from_u128(2), false).is_some());
        drop((all, cancel, cancels));
        assert!(turns.lock().is_empty());
    }
}

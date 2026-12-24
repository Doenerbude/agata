//! A cache with a limit that loads each value once.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;
use uuid::Uuid;

/// Why there is no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Failure<E> {
    Load(E),
    /// Too many other values are being loaded.
    Full,
    /// Loading has panicked, or the runtime is shutting down.
    Lost,
}

type Loaded<T, E> = Result<Arc<T>, Failure<E>>;
type Waiting<T, E> = watch::Receiver<Option<Loaded<T, E>>>;

/// Values that never change, by ID. The least recently used ones go first.
pub(super) struct Cache<T, E> {
    state: Arc<Mutex<State<T, E>>>,
}

struct State<T, E> {
    max_size: usize,
    max_loading: usize,
    size: usize,
    /// Counts the uses, for `order`.
    uses: u64,
    values: HashMap<Uuid, Value<T>>,
    /// The values by their last use.
    order: BTreeMap<u64, Uuid>,
    loading: HashMap<Uuid, Waiting<T, E>>,
}

struct Value<T> {
    value: Arc<T>,
    size: usize,
    used: u64,
}

impl<T, E> Cache<T, E>
where
    T: Send + Sync + 'static,
    E: Clone + Send + Sync + 'static,
{
    /// At most `max_loading` values are loaded at once, because a load goes on when
    /// its caller has given up.
    pub(super) fn new(max_size: usize, max_loading: usize) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                max_size,
                max_loading,
                size: 0,
                uses: 0,
                values: HashMap::new(),
                order: BTreeMap::new(),
                loading: HashMap::new(),
            })),
        }
    }

    /// The value of `id`. If nobody has it or is loading it, `load` runs, in a
    /// task of its own: whoever gives up stops only waiting. Its result has the
    /// size of the value. An error is not kept, so the next call tries again.
    pub(super) async fn get(
        &self,
        id: Uuid,
        load: impl Future<Output = Result<(T, usize), E>> + Send + 'static,
    ) -> Loaded<T, E> {
        let (sender, mut result) = {
            let mut state = lock(&self.state);
            if let Some(value) = state.touch(id) {
                return Ok(value);
            }
            if let Some(waiting) = state.loading.get(&id) {
                (None, waiting.clone())
            } else if state.loading.len() >= state.max_loading {
                return Err(Failure::Full);
            } else {
                let (sender, waiting) = watch::channel(None);
                state.loading.insert(id, waiting.clone());
                (Some(sender), waiting)
            }
        };
        if let Some(sender) = sender {
            // Made here, so that the entry also goes if the task never runs.
            let mut entry = Loading {
                state: self.state.clone(),
                id,
                done: false,
            };
            tokio::spawn(async move {
                let loaded = load.await;
                let (loaded, evicted) = entry.finish(loaded);
                let _ = sender.send(Some(loaded));
                drop_later(evicted);
            });
        }
        match result.wait_for(Option::is_some).await {
            Ok(loaded) => loaded.clone().unwrap_or(Err(Failure::Lost)),
            Err(_) => Err(Failure::Lost),
        }
    }

    /// Keeps a value that was loaded in another way. If somebody has been faster, it
    /// returns that one.
    pub(super) fn put(&self, id: Uuid, value: T, size: usize) -> Arc<T> {
        let (value, evicted) = lock(&self.state).keep(id, value, size);
        drop_later(evicted);
        value
    }

    /// The value of `id` if it is there, without waiting.
    pub(super) fn peek(&self, id: Uuid) -> Option<Arc<T>> {
        lock(&self.state).touch(id)
    }

    #[cfg(test)]
    fn size(&self) -> usize {
        lock(&self.state).size
    }
}

/// Large values take a while.
fn drop_later<T: Send + Sync + 'static>(evicted: Vec<Value<T>>) {
    if !evicted.is_empty() {
        tokio::task::spawn_blocking(move || drop(evicted));
    }
}

/// Nothing panics while it holds the lock, so the state always fits.
fn lock<T, E>(state: &Mutex<State<T, E>>) -> MutexGuard<'_, State<T, E>> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T, E> State<T, E> {
    /// The value, which now is the last one to go.
    fn touch(&mut self, id: Uuid) -> Option<Arc<T>> {
        let value = self.values.get_mut(&id)?;
        self.order.remove(&value.used);
        self.uses += 1;
        value.used = self.uses;
        self.order.insert(self.uses, id);
        Some(value.value.clone())
    }

    /// The value that is kept, and what has to go for it.
    fn keep(&mut self, id: Uuid, value: T, size: usize) -> (Arc<T>, Vec<Value<T>>) {
        if let Some(value) = self.touch(id) {
            return (value, Vec::new());
        }
        let value = Arc::new(value);
        let evicted = self.insert(id, value.clone(), size);
        (value, evicted)
    }

    /// `id` must be new. Returns what has to go, so that nobody waits while it is dropped.
    fn insert(&mut self, id: Uuid, value: Arc<T>, size: usize) -> Vec<Value<T>> {
        let mut evicted = Vec::new();
        if size > self.max_size {
            return evicted;
        }
        while self.size > self.max_size - size {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some(gone) = self.values.remove(&oldest) {
                self.size -= gone.size;
                evicted.push(gone);
            }
        }
        self.uses += 1;
        let used = self.uses;
        self.order.insert(used, id);
        self.size += size;
        self.values.insert(id, Value { value, size, used });
        evicted
    }
}

/// The entry of a value that is being loaded. It goes in any case, also after a
/// panic.
struct Loading<T, E> {
    state: Arc<Mutex<State<T, E>>>,
    id: Uuid,
    done: bool,
}

impl<T, E> Loading<T, E> {
    /// Keeps the value and removes the entry in one step, so nobody loads it
    /// again in between. Also returns the values that had to go for it.
    fn finish(&mut self, loaded: Result<(T, usize), E>) -> (Loaded<T, E>, Vec<Value<T>>) {
        let mut state = lock(&self.state);
        // From now on, the entry may be one of somebody else.
        self.done = true;
        state.loading.remove(&self.id);
        match loaded {
            Ok((value, size)) => {
                let (value, evicted) = state.keep(self.id, value, size);
                (Ok(value), evicted)
            }
            Err(error) => (Err(Failure::Load(error)), Vec::new()),
        }
    }
}

impl<T, E> Drop for Loading<T, E> {
    fn drop(&mut self) {
        if !self.done {
            lock(&self.state).loading.remove(&self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::sync::Notify;
    use uuid::Uuid;

    use super::{Cache, Failure};

    type Numbers = Cache<u32, &'static str>;

    fn id(number: u32) -> Uuid {
        Uuid::from_u128(number.into())
    }

    /// Gets the value `number` of the given size, and says whether it was loaded.
    async fn get(cache: &Numbers, number: u32, size: usize) -> bool {
        let loads = Arc::new(AtomicUsize::new(0));
        let counter = loads.clone();
        let value = cache
            .get(id(number), async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok((number, size))
            })
            .await;
        assert_eq!(value, Ok(Arc::new(number)));
        loads.load(Ordering::SeqCst) == 1
    }

    #[tokio::test]
    async fn a_value_is_loaded_once_under_load() {
        let cache = Arc::new(Numbers::new(10, 10));
        let loads = Arc::new(AtomicUsize::new(0));
        let go = Arc::new(Notify::new());
        let callers: Vec<_> = (0..50)
            .map(|_| {
                let (cache, loads, go) = (cache.clone(), loads.clone(), go.clone());
                tokio::spawn(async move {
                    let load = async move {
                        loads.fetch_add(1, Ordering::SeqCst);
                        go.notified().await;
                        Ok((7, 1))
                    };
                    cache.get(id(7), load).await
                })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        go.notify_one();
        for caller in callers {
            assert_eq!(caller.await.expect("no panic"), Ok(Arc::new(7)));
        }
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_least_recently_used_value_goes_first() {
        let cache = Numbers::new(10, 10);
        assert!(get(&cache, 1, 4).await);
        assert!(get(&cache, 2, 4).await);
        assert!(!get(&cache, 1, 4).await);
        assert!(get(&cache, 3, 4).await, "takes the place of 2");
        assert!(!get(&cache, 1, 4).await);
        assert!(!get(&cache, 3, 4).await);
        assert_eq!(cache.size(), 8);
        assert!(get(&cache, 2, 4).await);
        assert!(get(&cache, 4, 10).await, "takes the place of all");
        assert_eq!(cache.size(), 10);
        assert!(!get(&cache, 4, 10).await);
    }

    /// It is returned, but nothing has to go for it.
    #[tokio::test]
    async fn a_value_larger_than_the_cache_is_not_kept() {
        let cache = Numbers::new(10, 10);
        assert!(get(&cache, 1, 10).await);
        assert!(get(&cache, 2, 11).await);
        assert!(get(&cache, 2, 11).await, "again");
        assert!(!get(&cache, 1, 10).await);
        assert!(get(&cache, 3, usize::MAX).await);
        assert_eq!(cache.size(), 10);
    }

    #[tokio::test]
    async fn an_error_reaches_all_that_wait_and_is_not_kept() {
        let cache = Numbers::new(10, 10);
        let slow = |result| async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            result
        };
        let (first, second) = tokio::join!(
            cache.get(id(1), slow(Err("broken"))),
            cache.get(id(1), slow(Ok((1, 1))))
        );
        assert_eq!(first, Err(Failure::Load("broken")));
        assert_eq!(second, Err(Failure::Load("broken")));
        assert!(get(&cache, 1, 1).await);
    }

    #[tokio::test]
    async fn a_panic_while_loading_blocks_nobody() {
        let cache = Numbers::new(10, 10);
        let load = async { panic!("on purpose") };
        assert_eq!(cache.get(id(1), load).await, Err(Failure::Lost));
        assert!(get(&cache, 1, 1).await);
    }

    /// The first caller goes away; the others still get what it has asked for.
    #[tokio::test]
    async fn a_caller_that_gives_up_stops_nobody() {
        let cache = Arc::new(Numbers::new(10, 10));
        let go = Arc::new(Notify::new());
        let gate = go.clone();
        let load = async move {
            gate.notified().await;
            Ok((1, 1))
        };
        let first = tokio::time::timeout(Duration::from_millis(20), cache.get(id(1), load)).await;
        assert!(first.is_err(), "it waits");
        let other = cache.clone();
        let second = tokio::spawn(async move { get(&other, 1, 1).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        go.notify_one();
        assert!(!second.await.expect("a value"), "loaded by the first one");
    }

    #[tokio::test]
    async fn only_some_values_are_loaded_at_once() {
        let cache = Numbers::new(10, 2);
        assert!(get(&cache, 1, 1).await);
        let go = Arc::new(Notify::new());
        for number in [2, 3] {
            let gate = go.clone();
            let load = async move {
                gate.notified().await;
                Ok((number, 1))
            };
            let load = cache.get(id(number), load);
            let gone = tokio::time::timeout(Duration::from_millis(20), load).await;
            assert!(gone.is_err(), "the caller gives up, but not the load");
        }
        let full = cache.get(id(4), async { Ok((4, 1)) }).await;
        assert_eq!(full, Err(Failure::Full));
        assert!(!get(&cache, 1, 1).await, "it is there");
        go.notify_waiters();
        assert!(!get(&cache, 2, 1).await, "it was being loaded");
        assert!(!get(&cache, 3, 1).await);
        assert!(get(&cache, 4, 1).await);
    }

    /// Its size counts once, whoever is faster.
    #[tokio::test]
    async fn a_value_from_elsewhere_is_kept_once() {
        let cache = Arc::new(Numbers::new(10, 10));
        let cache_other = |cache: &Numbers, number| {
            assert_eq!(cache.put(id(number), number, 4), Arc::new(number));
        };
        let other = cache.clone();
        let load = async move {
            other.put(id(1), 1, 4);
            Ok((1, 4))
        };
        assert_eq!(cache.get(id(1), load).await, Ok(Arc::new(1)));
        cache_other(&cache, 1);
        assert_eq!(cache.size(), 4);
        cache_other(&cache, 2);
        assert_eq!(cache.size(), 8);
        cache_other(&cache, 3);
        assert_eq!(cache.size(), 8, "1 had to go");
        assert!(!get(&cache, 2, 4).await);
        assert!(get(&cache, 1, 4).await);
    }

    /// While one value is loading, others can be loaded and used.
    #[tokio::test]
    async fn a_slow_value_does_not_stop_others() {
        let cache = Arc::new(Numbers::new(10, 10));
        let other = cache.clone();
        let stuck = tokio::spawn(async move { other.get(id(1), std::future::pending()).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(get(&cache, 2, 1).await);
        assert!(!get(&cache, 2, 1).await);
        stuck.abort();
    }
}

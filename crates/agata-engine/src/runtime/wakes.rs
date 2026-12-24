//! Who waits for external tasks on this node, and waking them (ADR-0067 point 6).
//!
//! A new task wakes only one waiting request for its topic, the one that waits
//! longest. **Whoever is woken owes a look**: if it ends without one, because its client
//! is gone, its time is over or its fetch fails, the next one is woken instead.
//! A fetch that leaves tasks asks for a check ([`Wakes::check`]), which wakes the next
//! one, too.
//!
//! Between nodes and in here, a topic is only a number. Two topics with the same one
//! cost a look for nothing.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Notify, watch};

/// How many topics are kept for other nodes. With more, they look for all of theirs.
const MAX_NEWS: usize = 1_000;

/// Stands for the name of a topic, on every node and in every version (FNV-1a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Topic(pub u64);

impl Topic {
    pub fn new(name: &str) -> Self {
        let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325, |hash: u64, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        Self(hash)
    }
}

/// The waiting requests of a node. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Wakes(Arc<Inner>);

struct Inner {
    state: Mutex<State>,
    closing: watch::Sender<bool>,
    /// There is something in [`State::news`].
    has_news: Notify,
    /// There is something in [`State::to_check`].
    has_checks: Notify,
    /// Whether other nodes are heard; only for tests.
    listening: AtomicBool,
}

#[derive(Default)]
struct State {
    next: u64,
    /// By a number that grows, so the first one waits longest.
    waiting: HashMap<u64, Waiting>,
    by_topic: HashMap<Topic, BTreeSet<u64>>,
    news: News,
    to_check: ToCheck,
}

struct Waiting {
    names: Arc<Vec<String>>,
    wake: Arc<Notify>,
    /// What it was woken for and has not noticed yet.
    owed: Vec<Topic>,
    /// It has found nothing and waits for a task.
    is_idle: bool,
}

/// What other nodes do not know yet.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct News {
    pub topics: HashSet<Topic>,
    /// There were too many.
    pub all: bool,
}

/// For which topics somebody has to look for tasks.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ToCheck {
    pub names: HashSet<String>,
    /// Those of all requests that wait.
    pub all: bool,
}

/// The node is shutting down.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Closing;

/// One request that waits, until this is dropped.
pub(crate) struct Ticket {
    wakes: Wakes,
    number: u64,
    wake: Arc<Notify>,
    /// What it has noticed and not looked for yet.
    taken: Vec<Topic>,
}
impl Wakes {
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            state: Mutex::default(),
            closing: watch::Sender::new(false),
            has_news: Notify::new(),
            has_checks: Notify::new(),
            listening: AtomicBool::new(false),
        }))
    }

    /// Nothing panics while it holds the lock.
    fn state(&self) -> MutexGuard<'_, State> {
        let state = self.0.state.lock();
        state.unwrap_or_else(PoisonError::into_inner)
    }

    /// From now on, no new task of these topics is missed. So call it **before**
    /// looking for tasks.
    pub fn wait_for(&self, names: Arc<Vec<String>>) -> Ticket {
        let wake = Arc::new(Notify::new());
        let mut state = self.state();
        let number = state.next;
        state.next += 1;
        for name in &*names {
            let waiting = state.by_topic.entry(Topic::new(name)).or_default();
            waiting.insert(number);
        }
        let waiting = Waiting {
            names,
            wake: wake.clone(),
            owed: Vec::new(),
            is_idle: false,
        };
        state.waiting.insert(number, waiting);
        Ticket {
            wakes: self.clone(),
            number,
            wake,
            taken: Vec::new(),
        }
    }

    /// There can be new tasks of these topics. Other nodes hear it, too.
    pub fn created(&self, topics: impl IntoIterator<Item = Topic>) {
        let mut state = self.state();
        let mut is_new = false;
        for topic in topics {
            state.wake(topic);
            is_new = true;
            if !state.news.all {
                state.news.topics.insert(topic);
                if state.news.topics.len() > MAX_NEWS {
                    state.news = News {
                        topics: HashSet::new(),
                        all: true,
                    };
                }
            }
        }
        if is_new {
            self.0.has_news.notify_one();
        }
    }

    /// Another node, or a look at the database, has found tasks of these topics.
    pub fn heard(&self, topics: impl IntoIterator<Item = Topic>) {
        let mut state = self.state();
        for topic in topics {
            state.wake(topic);
        }
    }

    /// There may be tasks left. Nobody looks for topics that nobody waits for.
    pub fn check(&self, names: &[String]) {
        let mut state = self.state();
        let State {
            by_topic, to_check, ..
        } = &mut *state;
        let wanted = names
            .iter()
            .filter(|name| by_topic.contains_key(&Topic::new(name)));
        to_check.names.extend(wanted.cloned());
        if !to_check.names.is_empty() {
            self.0.has_checks.notify_one();
        }
    }

    /// As [`check`](Self::check), for everything that somebody waits for.
    pub fn check_all(&self) {
        self.state().to_check.all = true;
        self.0.has_checks.notify_one();
    }

    /// The topics of all requests that wait.
    pub fn names(&self) -> HashSet<String> {
        let state = self.state();
        let names = state.waiting.values().flat_map(|waiting| &*waiting.names);
        names.cloned().collect()
    }

    /// Waits until there is something for other nodes.
    pub async fn next_news(&self) -> News {
        self.0.has_news.notified().await;
        self.take_news()
    }

    fn take_news(&self) -> News {
        mem::take(&mut self.state().news)
    }

    /// Waits until somebody has to look for tasks.
    pub async fn next_checks(&self) -> ToCheck {
        self.0.has_checks.notified().await;
        mem::take(&mut self.state().to_check)
    }

    /// Nobody waits any more.
    pub fn close(&self) {
        self.0.closing.send_replace(true);
    }

    /// All requests, and those of them that have found nothing yet; only for tests.
    pub fn count(&self) -> (usize, usize) {
        let state = self.state();
        let idle = state.waiting.values().filter(|waiting| waiting.is_idle);
        (state.waiting.len(), idle.count())
    }

    pub fn is_listening(&self) -> bool {
        self.0.listening.load(Ordering::Relaxed)
    }

    pub fn set_listening(&self, listening: bool) {
        self.0.listening.store(listening, Ordering::Relaxed);
    }

    pub fn is_closing(&self) -> bool {
        *self.0.closing.borrow()
    }

    #[cfg(test)]
    fn is_empty_after(&self, last: Ticket) -> bool {
        drop(last);
        let state = self.state();
        state.waiting.is_empty() && state.by_topic.is_empty()
    }
}

impl State {
    /// Wakes the first one that has nothing to look for yet. If all have, they look
    /// later than now, and nothing is missed.
    fn wake(&mut self, topic: Topic) {
        let Some(numbers) = self.by_topic.get(&topic) else {
            return;
        };
        for number in numbers {
            if let Some(waiting) = self.waiting.get_mut(number)
                && waiting.owed.is_empty()
            {
                waiting.owed.push(topic);
                waiting.wake.notify_one();
                return;
            }
        }
    }
}

impl Ticket {
    /// Waits until there can be a task. Then look for it, and say so with
    /// [`has_looked`](Self::has_looked).
    pub async fn woken(&mut self) -> Result<(), Closing> {
        let mut closing = self.wakes.0.closing.subscribe();
        self.set_idle(true);
        tokio::select! {
            biased;
            _ = closing.wait_for(|closing| *closing) => return Err(Closing),
            () = self.wake.notified() => {}
        }
        if let Some(waiting) = self.wakes.state().waiting.get_mut(&self.number) {
            self.taken.append(&mut waiting.owed);
        }
        self.set_idle(false);
        Ok(())
    }

    fn set_idle(&self, is_idle: bool) {
        if let Some(waiting) = self.wakes.state().waiting.get_mut(&self.number) {
            waiting.is_idle = is_idle;
        }
    }

    /// A look that began after the last [`woken`](Self::woken) has succeeded.
    pub fn has_looked(&mut self) {
        self.taken.clear();
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self.wakes.state();
        let Some(waiting) = state.waiting.remove(&self.number) else {
            return;
        };
        for name in &*waiting.names {
            let topic = Topic::new(name);
            if let Some(numbers) = state.by_topic.get_mut(&topic) {
                numbers.remove(&self.number);
                if numbers.is_empty() {
                    state.by_topic.remove(&topic);
                }
            }
        }
        for topic in self.taken.drain(..).chain(waiting.owed) {
            state.wake(topic);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Closing, MAX_NEWS, News, Ticket, Topic, Wakes};

    fn names(names: &[&str]) -> Arc<Vec<String>> {
        Arc::new(names.iter().map(|&name| name.to_owned()).collect())
    }

    fn topic(name: &str) -> Topic {
        Topic::new(name)
    }

    /// Whether it is woken without waiting.
    async fn is_woken(ticket: &mut Ticket) -> bool {
        tokio::select! {
            biased;
            woken = ticket.woken() => woken == Ok(()),
            () = tokio::task::yield_now() => false,
        }
    }

    /// Other nodes, also older ones, compute the same.
    #[test]
    fn the_number_of_a_topic_never_changes() {
        assert_eq!(topic(""), Topic(0xcbf2_9ce4_8422_2325));
        assert_eq!(topic("a"), Topic(0xaf63_dc4c_8601_ec8c));
        assert_eq!(topic("foobar"), Topic(0x8594_4171_f739_67e8));
    }

    #[tokio::test]
    async fn a_task_wakes_the_one_that_waits_longest_for_its_topic() {
        let wakes = Wakes::new();
        let mut other = wakes.wait_for(names(&["b"]));
        let mut first = wakes.wait_for(names(&["a", "b"]));
        let mut second = wakes.wait_for(names(&["a"]));
        wakes.created([topic("a")]);
        assert!(!is_woken(&mut other).await);
        assert!(!is_woken(&mut second).await);
        assert!(is_woken(&mut first).await);
        assert!(!is_woken(&mut first).await, "only once");

        // Whoever has not looked yet will find this one, too.
        wakes.created([topic("a")]);
        wakes.created([topic("a")]);
        assert!(is_woken(&mut first).await);
        assert!(is_woken(&mut second).await, "the first one was busy");
    }

    #[tokio::test]
    async fn whoever_leaves_without_a_look_wakes_the_next_one() {
        let wakes = Wakes::new();
        for notices in [false, true] {
            let mut first = wakes.wait_for(names(&["a", "b"]));
            let mut second = wakes.wait_for(names(&["a"]));
            let mut third = wakes.wait_for(names(&["b"]));
            wakes.created([topic("a")]);
            wakes.created([topic("b")]);
            if notices {
                assert!(is_woken(&mut first).await);
            }
            assert!(!is_woken(&mut second).await);
            assert!(is_woken(&mut third).await, "the first one was busy");
            drop(first);
            assert!(is_woken(&mut second).await, "{notices}");
            assert!(!is_woken(&mut third).await, "only for its topic");
        }

        // Whoever has looked owes nothing.
        let mut first = wakes.wait_for(names(&["a"]));
        let mut second = wakes.wait_for(names(&["a"]));
        wakes.created([topic("a")]);
        assert!(is_woken(&mut first).await);
        first.has_looked();
        drop(first);
        assert!(!is_woken(&mut second).await);
        assert!(wakes.is_empty_after(second));
    }

    #[tokio::test]
    async fn only_topics_that_somebody_waits_for_are_checked() {
        let wakes = Wakes::new();
        wakes.check(&names(&["a", "b"]));
        let ticket = wakes.wait_for(names(&["b", "c"]));
        wakes.check(&names(&["a", "b"]));
        let checks = wakes.next_checks().await;
        assert_eq!(checks.names, ["b".to_owned()].into());
        assert!(!checks.all);
        wakes.check_all();
        assert!(wakes.next_checks().await.all);
        let all = wakes.names();
        assert_eq!(all, ["b".to_owned(), "c".to_owned()].into());
        drop(ticket);
        assert!(wakes.names().is_empty());
    }

    #[tokio::test]
    async fn news_for_other_nodes_are_bundled_and_limited() {
        let wakes = Wakes::new();
        wakes.created([topic("a"), topic("a")]);
        wakes.created([topic("b")]);
        let news = wakes.next_news().await;
        assert_eq!(news.topics, [topic("a"), topic("b")].into());
        assert!(!news.all);
        // Those of other nodes are not sent again.
        wakes.heard([topic("c")]);
        wakes.created((0..=MAX_NEWS as u64).map(Topic));
        let news = wakes.next_news().await;
        assert!(news.all && news.topics.is_empty());
        assert_eq!(wakes.take_news(), News::default());
    }

    #[tokio::test]
    async fn closing_ends_all_at_once() {
        let wakes = Wakes::new();
        let mut before = wakes.wait_for(names(&["a"]));
        wakes.close();
        assert_eq!(before.woken().await, Err(Closing));
        let mut after = wakes.wait_for(names(&["a"]));
        assert_eq!(after.woken().await, Err(Closing));
        assert!(wakes.is_closing());
    }
}

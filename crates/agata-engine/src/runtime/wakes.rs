//! Who waits for external tasks on this node, and waking them (ADR-0067 point 6). It
//! also wakes the job executor of the node, which looks for jobs itself (ADR-0066).
//!
//! A new task wakes only one waiting request for its topic, the one that waits
//! longest. **Whoever is woken owes a look**: if it ends without one, because its client
//! is gone, its time is over or its fetch fails, the next one is woken instead.
//! A fetch that leaves tasks asks for a check ([`Wakes::check`]), which wakes the next
//! one, too. So a command that creates many tasks of a topic wakes only one.
//!
//! Between nodes, a topic is only a number. It wakes one request for each name with this
//! number, so two topics with the same one cost at most a look for nothing.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::mem;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio::time::{Instant, sleep_until};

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
    /// There can be new jobs.
    has_jobs: Notify,
    /// Of them, this node has created some since its last look began. It has not told the
    /// others yet, because most of the time it runs them itself.
    own_jobs: AtomicBool,
    /// How often every node looks for jobs, in milliseconds.
    poll_ms: AtomicU64,
    /// Whether other nodes are heard; only for tests.
    listening: AtomicBool,
}

#[derive(Default)]
struct State {
    next: u64,
    /// By a number that grows, so the first one waits longest.
    waiting: HashMap<u64, Waiting>,
    /// By the name of the topic, as long as somebody waits for it.
    topics: HashMap<String, Waiters>,
    /// The names of `topics`.
    by_number: HashMap<Topic, HashSet<String>>,
    news: News,
    to_check: ToCheck,
}

/// Who waits for a topic.
#[derive(Default)]
struct Waiters {
    count: usize,
    /// Those that can be woken: they owe nothing that they have not noticed.
    free: BTreeSet<u64>,
}

struct Waiting {
    names: Arc<Vec<String>>,
    wake: Arc<Notify>,
    /// The topic that it was woken for and has not noticed yet.
    owed: Option<String>,
    /// It has found nothing and waits for a task.
    is_idle: bool,
}

/// What other nodes do not know yet.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct News {
    pub topics: HashSet<Topic>,
    /// There were too many.
    pub all: bool,
    /// There can be new jobs that this node cannot run at once.
    pub jobs: bool,
}

/// For which topics somebody has to look for tasks.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ToCheck {
    pub names: HashSet<String>,
    /// Those of all requests that wait.
    pub all: bool,
}

/// One request that waits, until this is dropped.
pub(crate) struct Ticket {
    wakes: Wakes,
    number: u64,
    wake: Arc<Notify>,
    /// What it has noticed and not looked for yet.
    taken: Vec<String>,
}

/// How [`Ticket::woken`] ends.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Woken {
    /// There can be a task.
    Look,
    /// Nobody may look any more.
    TimeOver,
    /// The node is shutting down.
    Closing,
}

impl Wakes {
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            state: Mutex::default(),
            closing: watch::Sender::new(false),
            has_news: Notify::new(),
            has_checks: Notify::new(),
            has_jobs: Notify::new(),
            own_jobs: AtomicBool::new(false),
            poll_ms: AtomicU64::new(u64::MAX),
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
            if !state.topics.contains_key(name) {
                let same = state.by_number.entry(Topic::new(name)).or_default();
                same.insert(name.clone());
            }
            let waiters = state.topics.entry(name.clone()).or_default();
            waiters.count += 1;
            waiters.free.insert(number);
        }
        let waiting = Waiting {
            names,
            wake: wake.clone(),
            owed: None,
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

    /// There can be new tasks of these topics, each of which wakes one request, whatever
    /// the number of its tasks. Other nodes hear it, too.
    pub fn created<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        let topics: HashMap<&str, Topic> = names
            .into_iter()
            .map(|name| (name, Topic::new(name)))
            .collect();
        if topics.is_empty() {
            return;
        }
        let mut state = self.state();
        for (name, topic) in topics {
            state.wake(name);
            if !state.news.all {
                state.news.topics.insert(topic);
                if state.news.topics.len() > MAX_NEWS {
                    state.news.topics = HashSet::new();
                    state.news.all = true;
                }
            }
        }
        self.0.has_news.notify_one();
    }

    /// Another node has created tasks of these topics.
    pub fn heard(&self, topics: impl IntoIterator<Item = Topic>) {
        let topics: HashSet<_> = topics.into_iter().collect();
        let mut state = self.state();
        for topic in topics {
            let names = state.by_number.get(&topic).cloned();
            for name in names.into_iter().flatten() {
                state.wake(&name);
            }
        }
    }

    /// A look at the database has found tasks of these topics.
    pub fn found(&self, names: &[String]) {
        let mut state = self.state();
        for name in names {
            state.wake(name);
        }
    }

    /// There may be tasks left. Nobody looks for topics that nobody waits for.
    pub fn check(&self, names: &[String]) {
        let mut state = self.state();
        let State {
            topics, to_check, ..
        } = &mut *state;
        let wanted = names.iter().filter(|name| topics.contains_key(*name));
        to_check.names.extend(wanted.cloned());
        if !to_check.names.is_empty() {
            self.0.has_checks.notify_one();
        }
    }

    /// As [`check`](Self::check), for everything that somebody waits for, and for jobs.
    pub fn check_all(&self) {
        self.state().to_check.all = true;
        self.0.has_checks.notify_one();
        self.heard_of_jobs();
    }

    /// Every node looks for jobs at least this often.
    pub fn set_poll(&self, poll: Duration) {
        let ms = u64::try_from(poll.as_millis()).unwrap_or(u64::MAX);
        self.0.poll_ms.store(ms, Ordering::Relaxed);
    }

    /// This node has stored jobs, or made some due. `after` is how long that is from now
    /// for the first one. If every node looks for jobs before, nobody has to hear of it
    /// (ADR-0077 point 13).
    pub fn jobs_created(&self, after: Duration) {
        if after.as_millis() > u128::from(self.0.poll_ms.load(Ordering::Relaxed)) {
            return;
        }
        self.0.own_jobs.store(true, Ordering::Release);
        self.0.has_jobs.notify_one();
    }

    /// There can be jobs of other nodes.
    pub fn heard_of_jobs(&self) {
        self.0.has_jobs.notify_one();
    }

    /// Waits until there can be new jobs.
    pub async fn next_jobs(&self) {
        self.0.has_jobs.notified().await;
    }

    /// Whether this node has created jobs since the last call. Call it **before** looking
    /// for jobs: the look may not see those that come later. If it leaves some,
    /// [`tell_of_jobs`](Self::tell_of_jobs).
    pub fn take_own_jobs(&self) -> bool {
        self.0.own_jobs.swap(false, Ordering::AcqRel)
    }

    /// The look has failed, so the next one has to care for the same jobs.
    pub fn owe_own_jobs(&self) {
        self.0.own_jobs.store(true, Ordering::Release);
    }

    /// Other nodes hear that there can be jobs for them.
    pub fn tell_of_jobs(&self) {
        self.state().news.jobs = true;
        self.0.has_news.notify_one();
    }

    /// The topics of all requests that wait.
    pub fn names(&self) -> HashSet<String> {
        self.state().topics.keys().cloned().collect()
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
        state.waiting.is_empty() && state.topics.is_empty() && state.by_number.is_empty()
    }
}

impl State {
    /// Wakes the first one that has nothing to look for yet. If all have, they look
    /// later than now, and nothing is missed.
    fn wake(&mut self, name: &str) {
        let first = self.topics.get(name).and_then(|w| w.free.first().copied());
        let Some(number) = first else {
            return;
        };
        let Some(waiting) = self.waiting.get_mut(&number) else {
            return;
        };
        waiting.owed = Some(name.to_owned());
        waiting.wake.notify_one();
        for name in &*waiting.names {
            if let Some(waiters) = self.topics.get_mut(name) {
                waiters.free.remove(&number);
            }
        }
    }

    /// What a request was woken for. From now on, it can be woken again.
    fn notice(&mut self, number: u64) -> Option<String> {
        let waiting = self.waiting.get_mut(&number)?;
        waiting.is_idle = false;
        let owed = waiting.owed.take()?;
        for name in &*waiting.names {
            if let Some(waiters) = self.topics.get_mut(name) {
                waiters.free.insert(number);
            }
        }
        Some(owed)
    }

    /// Nobody waits with this number any more. Returns what it has not noticed.
    fn remove(&mut self, number: u64) -> Option<String> {
        let waiting = self.waiting.remove(&number)?;
        for name in &*waiting.names {
            let Some(waiters) = self.topics.get_mut(name) else {
                continue;
            };
            waiters.free.remove(&number);
            waiters.count -= 1;
            if waiters.count > 0 {
                continue;
            }
            self.topics.remove(name);
            let topic = Topic::new(name);
            if let Some(same) = self.by_number.get_mut(&topic) {
                same.remove(name);
                if same.is_empty() {
                    self.by_number.remove(&topic);
                }
            }
        }
        waiting.owed
    }
}

impl Ticket {
    /// Waits until there can be a task. Then look for it, and say so with
    /// [`has_looked`](Self::has_looked). After `deadline`, the time is over, also for a
    /// request that was woken: when this is dropped, it wakes the next one instead.
    pub async fn woken(&mut self, deadline: Instant) -> Woken {
        let mut closing = self.wakes.0.closing.subscribe();
        if let Some(waiting) = self.wakes.state().waiting.get_mut(&self.number) {
            waiting.is_idle = true;
        }
        if *closing.borrow() {
            return Woken::Closing;
        }
        // The timer is not exact.
        if Instant::now() >= deadline {
            return Woken::TimeOver;
        }
        tokio::select! {
            biased;
            _ = closing.wait_for(|closing| *closing) => return Woken::Closing,
            () = sleep_until(deadline) => return Woken::TimeOver,
            () = self.wake.notified() => {}
        }
        self.taken.extend(self.wakes.state().notice(self.number));
        Woken::Look
    }

    /// A look that began after the last [`woken`](Self::woken) has succeeded.
    pub fn has_looked(&mut self) {
        self.taken.clear();
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self.wakes.state();
        let owed = state.remove(self.number);
        for name in self.taken.drain(..).chain(owed) {
            state.wake(&name);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{MAX_NEWS, News, Ticket, Topic, Wakes, Woken};

    /// Two names with the same number.
    const SAME: [&str; 2] = ["8yn0iYCKYHlIj4-BwPqk", "GReLUrM4wMqfg9yzV3KQ"];

    fn names(names: &[&str]) -> Arc<Vec<String>> {
        Arc::new(names.iter().map(|&name| name.to_owned()).collect())
    }

    fn topic(name: &str) -> Topic {
        Topic::new(name)
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    /// ADR-0077 point 13: every node looks before that.
    #[tokio::test(start_paused = true)]
    async fn nobody_hears_of_a_timer_that_is_due_after_the_next_look() {
        let wakes = Wakes::new();
        wakes.set_poll(Duration::from_secs(5));
        let is_woken = async || {
            let next = tokio::time::timeout(Duration::from_millis(1), wakes.next_jobs());
            (wakes.take_own_jobs(), next.await.is_ok())
        };
        for (ms, woken) in [(0, true), (5_000, true), (5_001, false), (u64::MAX, false)] {
            wakes.jobs_created(Duration::from_millis(ms));
            assert_eq!(is_woken().await, (woken, woken), "{ms}");
        }
    }

    /// Whether it is woken without waiting.
    async fn is_woken(ticket: &mut Ticket) -> bool {
        tokio::select! {
            biased;
            woken = ticket.woken(later()) => woken == Woken::Look,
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
        wakes.created(["a"]);
        assert!(!is_woken(&mut other).await);
        assert!(!is_woken(&mut second).await);
        assert!(is_woken(&mut first).await);
        assert!(!is_woken(&mut first).await, "only once");

        // Whoever has not looked yet will find this one, too.
        wakes.created(["a"]);
        wakes.created(["a"]);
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
            wakes.created(["a"]);
            wakes.created(["b"]);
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
        wakes.created(["a"]);
        assert!(is_woken(&mut first).await);
        first.has_looked();
        drop(first);
        assert!(!is_woken(&mut second).await);
        assert!(wakes.is_empty_after(second));
    }

    /// Whoever has got one of them says that there are more.
    #[tokio::test]
    async fn many_new_tasks_of_a_topic_wake_only_one() {
        let wakes = Wakes::new();
        let mut first = wakes.wait_for(names(&["a", "b"]));
        let mut second = wakes.wait_for(names(&["a"]));
        wakes.created(["a"; 3]);
        assert!(is_woken(&mut first).await);
        assert!(!is_woken(&mut second).await);
        wakes.found(&["a".to_owned()]);
        wakes.found(&["a".to_owned()]);
        assert!(is_woken(&mut first).await);
        assert!(is_woken(&mut second).await, "the first one was busy");
    }

    #[tokio::test]
    async fn a_topic_with_the_same_number_takes_no_wake_up() {
        let wakes = Wakes::new();
        let [one, other] = SAME;
        assert_eq!(topic(one), topic(other));
        let mut first = wakes.wait_for(names(&[one]));
        let mut second = wakes.wait_for(names(&[other]));
        wakes.created([other]);
        assert!(is_woken(&mut second).await);
        assert!(!is_woken(&mut first).await);
        // Another node has only told the number.
        wakes.heard([topic(other)]);
        assert!(is_woken(&mut second).await);
        assert!(is_woken(&mut first).await);
        drop(first);
        wakes.heard([topic(other)]);
        assert!(is_woken(&mut second).await);
        assert!(wakes.is_empty_after(second));
    }

    /// Also if it is woken again and again.
    #[tokio::test]
    async fn nobody_looks_after_its_time() {
        let wakes = Wakes::new();
        let mut first = wakes.wait_for(names(&["a"]));
        let mut second = wakes.wait_for(names(&["a"]));
        wakes.created(["a"]);
        assert_eq!(first.woken(Instant::now()).await, Woken::TimeOver);
        assert!(!is_woken(&mut second).await);
        drop(first);
        assert!(is_woken(&mut second).await);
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
        wakes.created(["a", "a"]);
        wakes.created(["b"]);
        let news = wakes.next_news().await;
        assert_eq!(news.topics, [topic("a"), topic("b")].into());
        assert!(!news.all);
        // Those of other nodes are not sent again.
        wakes.heard([topic("c")]);
        let many: Vec<_> = (0..=MAX_NEWS).map(|n| n.to_string()).collect();
        wakes.created(many.iter().map(String::as_str));
        let news = wakes.next_news().await;
        assert!(news.all && news.topics.is_empty());
        assert_eq!(wakes.take_news(), News::default());
    }

    #[tokio::test]
    async fn closing_ends_all_at_once() {
        let wakes = Wakes::new();
        let mut before = wakes.wait_for(names(&["a"]));
        wakes.close();
        assert_eq!(before.woken(later()).await, Woken::Closing);
        let mut after = wakes.wait_for(names(&["a"]));
        assert_eq!(after.woken(later()).await, Woken::Closing);
        assert!(wakes.is_closing());
    }
}

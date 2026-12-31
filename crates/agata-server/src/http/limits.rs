//! What one client and all clients together can take from the server (NFR-15).
//!
//! Before M7 nobody signs in, so a client is an address. All programs on one
//! computer, and everybody behind the same proxy, are one client.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};

/// The limits of a server.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Connections at once, for all clients and for one. Only HTTP/1.1 is spoken, so
    /// these are also the requests at once.
    pub connections: (usize, usize),
    /// How long a client can take to send the head of a request, and how long a
    /// connection can be idle.
    pub head: Duration,
    /// The longest head of a request.
    pub max_head: usize,
    /// How long a client can keep the server waiting while it sends a body, or while
    /// it receives an answer. Each `rate` bytes give it one more second.
    pub patience: Duration,
    /// The least bytes per second of a slow client.
    pub rate: usize,
    /// The longest body.
    pub max_body: usize,
    /// Bytes of requests, for all clients and for one: their text while it is
    /// received, and then what was read from it, until the request is done.
    pub requests: (usize, usize),
    /// Bytes of answers, for all clients and for one: what reading and writing one
    /// can need at most, and then the answer itself until it is sent. Answers of
    /// changes are small and do not count.
    pub answers: (usize, usize),
    /// Requests at once that wait for a task, for all clients and for one. Each one has a
    /// connection. So this is at most half of `connections`, and the other half stays
    /// for other requests.
    pub long_polls: (usize, usize),
    /// Requests that look for tasks at once, for all clients and for one. The others
    /// wait, so one client cannot fill the queue for the database.
    pub fetches: (usize, usize),
    /// Changes of the lock of a task at once, for all clients and for one. They run one
    /// after another in the order in which they came, so a few of each client keep the
    /// queue short for others. The others of a client wait before the queue.
    pub lock_changes: (usize, usize),
    /// Lists, files of definitions and searches for the receiver of a message at once, for all
    /// clients and for one. A node reads only a few things at once, two by default. So those of
    /// one client run one after another, and those that wait are not in the queue for the
    /// database, where other reads would have to wait behind them.
    pub lists: (usize, usize),
    /// Looks for the answer of an idempotency key at once, for all clients and for one. The
    /// others wait, so one client cannot fill the queue for the database. The change itself
    /// does not count.
    pub stored_answers: (usize, usize),
    /// How long an answer waits for room, and a request for its look for tasks, for its
    /// change of a lock, for its list or file, or for its look for a stored answer.
    pub wait: Duration,
    /// The longest JSON of variables in one answer.
    pub max_variables: usize,
}

const MIB: usize = 1024 * 1024;

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: (512, 256),
            head: Duration::from_secs(30),
            max_head: 32 * 1024,
            patience: Duration::from_secs(30),
            rate: 64 * 1024,
            max_body: 16 * MIB,
            requests: (32 * MIB, 24 * MIB),
            answers: (64 * MIB, 48 * MIB),
            long_polls: (256, 128),
            fetches: (32, 8),
            lock_changes: (512, 4),
            lists: (512, 1),
            stored_answers: (64, 8),
            wait: Duration::from_secs(10),
            max_variables: 16 * MIB,
        }
    }
}

/// What counts as one client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Client(IpAddr);

impl From<SocketAddr> for Client {
    /// Everybody with IPv6 has a whole network of 64 bits.
    fn from(address: SocketAddr) -> Self {
        Self(match address.ip().to_canonical() {
            IpAddr::V6(ip) => {
                let network = u128::from(ip) & !u128::from(u64::MAX);
                IpAddr::V6(Ipv6Addr::from(network))
            }
            ip @ IpAddr::V4(_) => ip,
        })
    }
}

/// Something that clients share, such as connections or bytes. No client gets more
/// than its part, except with [`Shares::take`] for one thing that is larger.
#[derive(Clone)]
pub struct Shares(Arc<Inner>);

struct Inner {
    max: usize,
    max_each: usize,
    used: Mutex<Used>,
    freed: Notify,
}

#[derive(Default)]
struct Used {
    all: usize,
    by_client: HashMap<Client, usize>,
}

/// The part of a request. It is free again when this is dropped.
pub struct Share {
    shares: Shares,
    client: Client,
    amount: usize,
}

impl Shares {
    pub fn new((max, max_each): (usize, usize)) -> Self {
        Self(Arc::new(Inner {
            max,
            max_each: max_each.min(max),
            used: Mutex::default(),
            freed: Notify::new(),
        }))
    }

    /// The most that one client can have.
    pub fn max_each(&self) -> usize {
        self.0.max_each
    }

    /// `None` if there is no room now.
    pub fn try_take(&self, client: Client, amount: usize) -> Option<Share> {
        let mut share = Share {
            shares: self.clone(),
            client,
            amount: 0,
        };
        share.try_resize(amount).then_some(share)
    }

    /// Waits for room. More than one client can have needs as much room as all of
    /// that, but then counts fully, so nobody else gets any meanwhile. `None` if there
    /// was no room in time.
    pub async fn take(&self, client: Client, amount: usize, wait: Duration) -> Option<Share> {
        let deadline = Instant::now() + wait;
        // Sums of it cannot overflow.
        let amount = amount.min(usize::MAX / 4);
        let needed = amount.min(self.0.max_each);
        loop {
            let freed = self.0.freed.notified();
            let mut freed = std::pin::pin!(freed);
            // From here on, nothing that is freed is missed.
            freed.as_mut().enable();
            if let Some(mut share) = self.try_take(client, needed) {
                share.set(amount);
                return Some(share);
            }
            timeout_at(deadline, freed).await.ok()?;
        }
    }

    /// Nothing panics while it holds the lock.
    fn used(&self) -> MutexGuard<'_, Used> {
        self.0.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub fn is_unused(&self) -> bool {
        let used = self.used();
        used.all == 0 && used.by_client.is_empty()
    }
}

impl Share {
    #[cfg(test)]
    pub fn amount(&self) -> usize {
        self.amount
    }

    /// Whether there is room for this amount. Otherwise it stays as it is. Less is
    /// always possible.
    pub fn try_resize(&mut self, amount: usize) -> bool {
        let shares = self.shares.clone();
        let used = shares.used();
        let others = used.all - self.amount;
        let others_of_client = used.by_client.get(&self.client).copied().unwrap_or(0) - self.amount;
        let fits = |others: usize, max| others.checked_add(amount).is_some_and(|sum| sum <= max);
        if amount > self.amount
            && !(fits(others, self.shares.0.max) && fits(others_of_client, self.shares.0.max_each))
        {
            return false;
        }
        self.change(used, amount);
        true
    }

    /// Counts this amount, also if there is no room for it: for something that is there
    /// already. Then nobody else gets anything until there is room again.
    pub fn set(&mut self, amount: usize) {
        let shares = self.shares.clone();
        self.change(shares.used(), amount);
    }

    fn change(&mut self, mut used: MutexGuard<'_, Used>, amount: usize) {
        let others = used.all - self.amount;
        let others_of_client = used.by_client.get(&self.client).copied().unwrap_or(0) - self.amount;
        used.all = others.saturating_add(amount);
        if others_of_client == 0 && amount == 0 {
            used.by_client.remove(&self.client);
        } else {
            let all = others_of_client.saturating_add(amount);
            used.by_client.insert(self.client, all);
        }
        let is_less = amount < self.amount;
        self.amount = amount;
        drop(used);
        if is_less {
            self.shares.0.freed.notify_waiters();
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.try_resize(0);
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::time::Duration;

    use super::{Client, Limits, Shares};

    fn client(address: &str) -> Client {
        address.parse::<SocketAddr>().expect("an address").into()
    }

    #[test]
    fn long_polls_leave_connections_for_others() {
        let limits = Limits::default();
        assert!(2 * limits.long_polls.0 <= limits.connections.0);
        assert!(2 * limits.long_polls.1 <= limits.connections.1);
        assert!(2 * limits.long_polls.1 <= limits.long_polls.0);
        // Not even all connections together use this up.
        assert!(limits.connections.0 <= limits.lock_changes.0);
    }

    #[test]
    fn a_client_is_an_address_or_an_ipv6_network() {
        let same = |a, b| assert_eq!(client(a), client(b));
        let other = |a, b| assert_ne!(client(a), client(b));
        same("10.0.0.1:1", "10.0.0.1:2");
        same("10.0.0.1:1", "[::ffff:10.0.0.1]:1");
        other("10.0.0.1:1", "10.0.0.2:1");
        same("[2001:db8:1:2::1]:1", "[2001:db8:1:2:3:4:5:6]:1");
        other("[2001:db8:1:2::1]:1", "[2001:db8:1:3::1]:1");
    }

    #[test]
    fn one_client_leaves_something_for_the_others() {
        let shares = Shares::new((10, 6));
        let (a, b) = (client("10.0.0.1:1"), client("10.0.0.2:1"));
        let mut first = shares.try_take(a, 4).expect("room");
        assert!(shares.try_take(a, 3).is_none(), "more than its part");
        assert!(!first.try_resize(7));
        assert!(!first.try_resize(usize::MAX));
        assert!(first.try_resize(6));
        assert!(shares.try_take(b, 5).is_none(), "more than all");
        let second = shares.try_take(b, 4).expect("room");
        assert!(first.try_resize(1));
        assert!(shares.try_take(a, 5).is_some());
        drop((first, second));
        assert!(shares.is_unused());
    }

    #[tokio::test]
    async fn an_answer_waits_until_there_is_room() {
        const PATIENT: Duration = Duration::from_secs(60);
        let shares = Shares::new((10, 6));
        let a = client("10.0.0.1:1");
        let first = shares.take(a, 6, PATIENT).await.expect("all of its part");
        assert!(shares.take(a, 1, Duration::ZERO).await.is_none());
        let waiting = tokio::spawn({
            let shares = shares.clone();
            async move { shares.take(a, 6, PATIENT).await.is_some() }
        });
        tokio::task::yield_now().await;
        drop(first);
        assert!(waiting.await.expect("no panic"));
        assert!(shares.is_unused());
    }

    /// It is not counted as less than it is.
    #[tokio::test]
    async fn an_answer_above_the_part_of_one_client_counts_fully() {
        let shares = Shares::new((10, 6));
        let (a, b) = (client("10.0.0.1:1"), client("10.0.0.2:1"));
        let other = shares.try_take(b, 5).expect("room");
        assert!(shares.take(a, 100, Duration::ZERO).await.is_none());
        drop(other);
        let other = shares.try_take(b, 4).expect("room");
        let take = shares.take(a, 100, Duration::ZERO);
        let mut large = take.await.expect("as much room as for 6");
        drop(other);
        assert!(shares.try_take(b, 1).is_none(), "nobody else gets any");
        assert!(large.try_resize(2), "less is always possible");
        assert!(shares.try_take(b, 6).is_some());
        // An answer that is there counts, even if it has become longer than its room.
        assert!(!large.try_resize(11));
        large.set(11);
        assert_eq!(large.amount(), 11);
        assert!(shares.try_take(b, 1).is_none());
        drop(large);
        assert!(shares.is_unused());

        // The size of a damaged row. The amounts of the others stay right.
        let other = shares.try_take(b, 4).expect("room");
        let take = shares.take(a, usize::MAX, Duration::ZERO);
        let large = take.await.expect("room");
        drop(other);
        drop(large);
        assert!(shares.is_unused());
    }
}

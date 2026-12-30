//! What a node does for the requests that wait for external tasks: it tells the other
//! nodes about new tasks and jobs, hears of theirs, and looks for those that nobody has announced
//! (ADR-0066 point 8, ADR-0067 point 6).
//!
//! A message can get lost. Then the next look finds the task.

use std::sync::Arc;
use std::time::Duration;

use agata_store_pg::external_task::{self, topics_with_tasks};
use agata_store_pg::idempotency;
use agata_store_pg::{Pool, StoreConfig, StoreError, begin, sqlstate, tested};
use serde::{Deserialize, Serialize};
use sqlx::Postgres;
use sqlx::pool::PoolConnection;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::task::AbortHandle;
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};

use super::jobs::Executor;
use super::wakes::{News, Topic, Wakes};
use crate::core::STORED_FORMAT;
use crate::id::new_id;

/// How long the database can take for one step here.
const LIMIT: Duration = Duration::from_secs(10);

/// The least time between two messages of a node. Transactions with a message commit
/// one after another on the whole server.
const PAUSE: Duration = Duration::from_millis(10);

/// A message has at most 8,000 bytes.
const TOPICS_IN_MESSAGE: usize = 250;

/// How many topics one statement looks for.
const TOPICS_AT_ONCE: usize = 1_000;

/// How long a node waits before it tries to listen again.
const LISTEN_AGAIN: Duration = Duration::from_secs(5);

/// After so much time without a message, a node asks whether the connection for them still
/// works. Otherwise it could wait for a server that is gone without a word.
const QUIET: Duration = Duration::from_secs(60);

/// A node looks for expired idempotency keys once in so many looks for tasks, so once a
/// minute by default, and at least that often.
const LOOKS_FOR_KEYS: u32 = 12;
const MOST_BETWEEN_KEYS: Duration = Duration::from_secs(60);

/// The pause between two batches of keys, so that others get the connection.
const PAUSE_OF_KEYS: Duration = Duration::from_millis(20);

/// How long the database can take to delete a batch of keys. Everything here shares one
/// connection, and others need it, too.
const LIMIT_OF_KEYS: Duration = Duration::from_secs(1);

/// How much longer a node waits for the answer than the database can take.
const GRACE: Duration = Duration::from_secs(1);

/// After so many batches in time, the next ones are larger again.
const BATCHES_IN_TIME: u32 = 100;

/// A message between nodes. Later versions can add fields, and older ones ignore them.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Message {
    /// The channel belongs to the whole database.
    schema: String,
    /// Who has sent it.
    node: String,
    /// There can be new external tasks of these [`Topic`]s, in hexadecimal digits.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    topics: Vec<String>,
    /// The same for all topics.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    all_topics: bool,
    /// There can be new jobs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    jobs: bool,
}

/// The tasks of a node that run until this is dropped. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Background {
    tasks: Arc<Running>,
}

struct Running {
    tasks: Vec<AbortHandle>,
    jobs: Executor,
}

impl Drop for Running {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Background {
    /// Sending and looking take their connections from `places`.
    pub fn start(
        wakes: &Wakes,
        pool: &Pool,
        places: Arc<Semaphore>,
        store: StoreConfig,
        poll: Duration,
        jobs: Executor,
    ) -> Self {
        let node = new_id().simple().to_string();
        let connections = Connections {
            pool: pool.clone(),
            places,
        };
        let send = send(
            wakes.clone(),
            connections.clone(),
            store.schema.clone(),
            node.clone(),
        );
        let tasks = [
            tokio::spawn(send).abort_handle(),
            tokio::spawn(listen(wakes.clone(), store, node)).abort_handle(),
            tokio::spawn(look(wakes.clone(), connections.clone(), poll)).abort_handle(),
            tokio::spawn(clean(connections, pause_of_keys(poll))).abort_handle(),
        ];
        Self {
            tasks: Arc::new(Running {
                tasks: tasks.into(),
                jobs,
            }),
        }
    }

    /// Waits until all jobs of this node have ended or are given back, after the
    /// commands were closed.
    pub async fn jobs_stopped(&self) {
        self.tasks.jobs.stopped().await;
    }
}

/// The connections for all of this, besides that of the messages of others.
#[derive(Clone)]
struct Connections {
    pool: Pool,
    places: Arc<Semaphore>,
}

impl Connections {
    async fn get(&self) -> Result<(PoolConnection<Postgres>, SemaphorePermit<'_>), sqlx::Error> {
        let place = self.places.acquire().await;
        let place = place.map_err(|_| sqlx::Error::PoolClosed)?;
        Ok((tested(&self.pool).await?, place))
    }
}

/// Bundles what is new and tells it to the other nodes.
async fn send(wakes: Wakes, connections: Connections, schema: String, node: String) {
    loop {
        let news = wakes.next_news().await;
        for message in messages(&news, &schema, &node) {
            let sent = async {
                let (mut connection, _place) = connections.get().await?;
                let sent = timeout(LIMIT, external_task::notify(&mut connection, &message)).await;
                sent.unwrap_or_else(|_| {
                    // Nobody knows its state, so it is closed.
                    drop(connection.detach());
                    Err(sqlx::Error::PoolTimedOut)
                })
            };
            if let Err(error) = sent.await {
                tracing::debug!(%error, "other nodes were not told about new tasks");
                break;
            }
        }
        sleep(PAUSE).await;
    }
}

fn messages(news: &News, schema: &str, node: &str) -> Vec<String> {
    let topics: Vec<_> = news
        .topics
        .iter()
        .map(|topic| format!("{:x}", topic.0))
        .collect();
    let mut parts: Vec<_> = topics
        .chunks(TOPICS_IN_MESSAGE)
        .map(<[_]>::to_vec)
        .collect();
    if parts.is_empty() && (news.all || news.jobs) {
        parts.push(Vec::new());
    }
    let message = |topics| Message {
        schema: schema.to_owned(),
        node: node.to_owned(),
        topics,
        all_topics: news.all,
        jobs: news.jobs,
    };
    // Never fails: all of it are texts.
    let text = |message| serde_json::to_string(&message).unwrap_or_default();
    parts.into_iter().map(message).map(text).collect()
}

fn receive(wakes: &Wakes, text: &str, schema: &str, node: &str) {
    // Somebody else can use the channel, too.
    let Ok(message) = serde_json::from_str::<Message>(text) else {
        return;
    };
    // The own tasks have woken everybody already.
    if message.schema != schema || message.node == node {
        return;
    }
    let topics = message.topics.iter();
    wakes.heard(topics.filter_map(|topic| u64::from_str_radix(topic, 16).ok().map(Topic)));
    if message.all_topics {
        wakes.check_all();
    }
    if message.jobs {
        wakes.heard_of_jobs();
    }
}

/// Hears of the tasks of other nodes, with a connection of its own.
async fn listen(wakes: Wakes, store: StoreConfig, node: String) {
    let mut is_logged = false;
    loop {
        let Err(error) = listen_once(&wakes, &store, &node, QUIET, &mut is_logged).await;
        wakes.set_listening(false);
        if !is_logged {
            is_logged = true;
            tracing::warn!(%error, "this node does not hear of the external tasks of other nodes and looks for them now and then");
        }
        sleep(LISTEN_AGAIN).await;
    }
}

async fn listen_once(
    wakes: &Wakes,
    store: &StoreConfig,
    node: &str,
    quiet: Duration,
    is_logged: &mut bool,
) -> Result<std::convert::Infallible, StoreError> {
    let mut listener = external_task::listen(store).await?;
    *is_logged = false;
    loop {
        // What was sent before is lost, also after the connection was.
        wakes.set_listening(true);
        wakes.check_all();
        loop {
            match timeout(quiet, listener.try_recv()).await {
                Ok(Ok(Some(message))) => receive(wakes, message.payload(), &store.schema, node),
                Ok(Ok(None)) => break,
                Ok(Err(error)) => return Err(error.into()),
                Err(_) => {
                    external_task::check_listener(&mut listener, quiet.min(LIMIT)).await?;
                    // The listener can have connected again without saying so.
                    wakes.check_all();
                }
            }
        }
    }
}

/// Looks for tasks of the topics that somebody waits for: now and then, and when
/// somebody has a reason. One look at a time, for all requests together.
async fn look(wakes: Wakes, connections: Connections, poll: Duration) {
    let mut is_logged = false;
    let mut ticks = interval(poll.max(Duration::from_millis(1)));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let names = tokio::select! {
            _ = ticks.tick() => wakes.names(),
            checks = wakes.next_checks() => if checks.all { wakes.names() } else { checks.names },
        };
        let names: Vec<_> = names.into_iter().collect();
        let find = |names| find(&connections, names);
        look_for(&wakes, &names, &mut is_logged, find).await;
    }
}

/// Wakes requests for those of these topics that have tasks.
async fn look_for<F: Future<Output = Result<Vec<String>, StoreError>>>(
    wakes: &Wakes,
    names: &[String],
    is_logged: &mut bool,
    find: impl Fn(Vec<String>) -> F,
) {
    for names in names.chunks(TOPICS_AT_ONCE) {
        // An error with some topics says nothing about the others.
        match find(names.to_vec()).await {
            Ok(found) => {
                *is_logged = false;
                wakes.found(&found);
            }
            Err(error) if *is_logged => {
                tracing::debug!(%error, "looking for external tasks has failed again");
            }
            Err(error) => {
                *is_logged = true;
                tracing::warn!(%error, "looking for external tasks has failed, so requests that wait for them may get them later");
            }
        }
    }
}

async fn find(connections: &Connections, names: Vec<String>) -> Result<Vec<String>, StoreError> {
    let (mut connection, _place) = connections.get().await?;
    let found = timeout(LIMIT, async {
        let mut transaction = begin(&mut connection).await?;
        // After that, nobody waits for the answer.
        external_task::limit_statements(&mut transaction, LIMIT).await?;
        let found = topics_with_tasks(&mut transaction, &names, STORED_FORMAT).await?;
        transaction.rollback().await?;
        Ok(found)
    });
    let found = found.await;
    found.unwrap_or_else(|_| {
        drop(connection.detach());
        Err(sqlx::Error::PoolTimedOut.into())
    })
}

fn pause_of_keys(poll: Duration) -> Duration {
    poll.saturating_mul(LOOKS_FOR_KEYS).min(MOST_BETWEEN_KEYS)
}

/// How many keys are deleted at once. The time depends on the length of their answers and
/// on the disk. Without smaller batches, one that is too slow would be tried forever.
struct Batches {
    size: i64,
    in_time: u32,
}

impl Batches {
    fn new() -> Self {
        Self {
            size: idempotency::BATCH,
            in_time: 0,
        }
    }

    /// Nothing is smaller than one key, so that gets more time.
    fn limit(&self) -> Duration {
        if self.size > 1 { LIMIT_OF_KEYS } else { LIMIT }
    }

    fn was_in_time(&mut self) {
        self.in_time += 1;
        if self.in_time >= BATCHES_IN_TIME {
            self.in_time = 0;
            self.size = (self.size * 10).min(idempotency::BATCH);
        }
    }

    /// Whether the next batch is smaller.
    fn was_too_slow(&mut self) -> bool {
        self.in_time = 0;
        let is_smaller = self.size > 1;
        self.size = (self.size / 10).max(1);
        is_smaller
    }
}

/// Deletes expired idempotency keys now and then. All nodes do it, and skip those that
/// another one is deleting.
async fn clean(connections: Connections, pause: Duration) {
    let mut is_logged = false;
    let mut batches = Batches::new();
    let mut ticks = interval(pause.max(Duration::from_millis(1)));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        loop {
            let size = batches.size;
            let error = match delete_keys(&connections, size, batches.limit()).await {
                Ok(Some(deleted)) => {
                    batches.was_in_time();
                    if deleted < size {
                        is_logged = false;
                        break;
                    }
                    None
                }
                Ok(None) if batches.was_too_slow() => {
                    tracing::debug!(
                        size,
                        "deleting expired idempotency keys goes on with fewer at once"
                    );
                    None
                }
                Ok(None) => Some(sqlx::Error::PoolTimedOut.into()),
                Err(error) => Some(error),
            };
            if let Some(error) = error {
                if is_logged {
                    tracing::debug!(%error, "deleting expired idempotency keys has failed again");
                } else {
                    tracing::warn!(%error, "deleting expired idempotency keys has failed, so their table grows");
                }
                is_logged = true;
                break;
            }
            sleep(PAUSE_OF_KEYS).await;
        }
    }
}

/// Deletes one batch and says how many keys it had, or `None` if that took too long.
async fn delete_keys(
    connections: &Connections,
    size: i64,
    limit: Duration,
) -> Result<Option<i64>, StoreError> {
    let (mut connection, _place) = connections.get().await?;
    let deleted = timeout(limit + GRACE, async {
        let mut transaction = begin(&mut connection).await?;
        external_task::limit_statements(&mut transaction, limit).await?;
        let deleted = idempotency::delete_expired(&mut transaction, size).await?;
        transaction.commit().await?;
        Ok(i64::try_from(deleted).unwrap_or(i64::MAX))
    });
    match deleted.await {
        Ok(Ok(deleted)) => Ok(Some(deleted)),
        Ok(Err(StoreError::Db(error))) if sqlstate(&error).as_deref() == Some("57014") => Ok(None),
        Ok(Err(error)) => Err(error),
        Err(_) => {
            drop(connection.detach());
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use std::time::Duration;

    use agata_store_pg::StoreConfig;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{Instant, timeout};

    use super::{
        BATCHES_IN_TIME, Batches, LIMIT, LIMIT_OF_KEYS, TOPICS_AT_ONCE, TOPICS_IN_MESSAGE,
        listen_once, look_for, messages, pause_of_keys, receive,
    };
    use crate::runtime::wakes::{News, Topic, Wakes, Woken};

    fn news(count: u64, all: bool) -> News {
        let topics: HashSet<_> = (0..count).map(|n| Topic(u64::MAX - n)).collect();
        News {
            topics,
            all,
            jobs: false,
        }
    }

    #[test]
    fn keys_are_looked_for_at_least_once_a_minute() {
        let pause = |millis| pause_of_keys(Duration::from_millis(millis)).as_millis();
        assert_eq!(pause(100), 1_200);
        assert_eq!(pause(5_000), 60_000);
        assert_eq!(pause(3_600_000), 60_000);
        assert_eq!(pause(u64::MAX), 60_000);
    }

    #[test]
    fn slow_batches_get_smaller_and_later_larger_again() {
        let mut batches = Batches::new();
        for (size, is_smaller) in [(1_000, true), (100, true), (10, true), (1, false)] {
            assert_eq!(batches.size, size);
            assert_eq!(
                batches.limit(),
                if size > 1 { LIMIT_OF_KEYS } else { LIMIT }
            );
            assert_eq!(batches.was_too_slow(), is_smaller);
        }
        for size in [1, 10, 100, 1_000, 1_000] {
            assert_eq!(batches.size, size);
            for _ in 0..BATCHES_IN_TIME {
                batches.was_in_time();
            }
        }
    }

    #[test]
    fn messages_are_short_enough() {
        let schema = "s".repeat(63);
        let node = "n".repeat(32);
        let count = TOPICS_IN_MESSAGE as u64;
        for (news, expected) in [
            (news(0, false), 0),
            (news(0, true), 1),
            (news(count, false), 1),
            (news(count + 1, false), 2),
        ] {
            let messages = messages(&news, &schema, &node);
            assert_eq!(messages.len(), expected);
            assert!(messages.iter().all(|message| message.len() < 8_000));
        }
    }

    #[tokio::test]
    async fn only_messages_of_other_nodes_with_the_same_schema_wake() {
        let wakes = Wakes::new();
        let mut ticket = wakes.wait_for(Arc::new(vec!["a".to_owned()]));
        let news = News {
            topics: [Topic::new("a")].into(),
            ..News::default()
        };
        let message = messages(&news, "one", "x").remove(0);
        for (text, schema, node) in [
            (&*message, "two", "y"),
            (&*message, "one", "x"),
            ("no JSON", "one", "y"),
            (r#"{"schema": "one", "topics": ["no number"]}"#, "one", "y"),
        ] {
            receive(&wakes, text, schema, node);
        }
        tokio::select! {
            biased;
            _ = ticket.woken(Instant::now() + LIMIT) => panic!("woken by mistake"),
            () = tokio::task::yield_now() => {}
        }
        // A later version can say more.
        let newer = message.replacen('{', r#"{"timers": true, "#, 1);
        receive(&wakes, &newer, "one", "y");
        assert_eq!(ticket.woken(Instant::now() + LIMIT).await, Woken::Look);
        receive(
            &wakes,
            r#"{"schema": "one", "allTopics": true}"#,
            "one",
            "y",
        );
        assert!(wakes.next_checks().await.all);
    }

    /// Whether the executor was woken since the last call.
    async fn is_woken(wakes: &Wakes) -> bool {
        tokio::select! {
            biased;
            () = wakes.next_jobs() => true,
            () = std::future::ready(()) => false,
        }
    }

    #[tokio::test]
    async fn other_nodes_hear_of_jobs_that_this_one_leaves() {
        let (wakes, other) = (Wakes::new(), Wakes::new());
        wakes.jobs_created(Duration::ZERO);
        assert!(is_woken(&wakes).await);
        assert!(wakes.take_own_jobs());
        // These come while it looks, and it does not see them.
        wakes.jobs_created(Duration::ZERO);
        assert!(is_woken(&wakes).await, "it looks again");
        assert!(wakes.take_own_jobs(), "the others may have to hear of them");
        assert!(!wakes.take_own_jobs());
        wakes.owe_own_jobs();
        assert!(wakes.take_own_jobs(), "the look has failed");
        wakes.tell_of_jobs();
        let news = wakes.next_news().await;
        assert!(news.jobs && !news.all);
        let message = messages(&news, "one", "x").remove(0);
        receive(&other, &message, "two", "y");
        assert!(!is_woken(&other).await, "another schema");
        receive(&other, &message, "one", "y");
        assert!(is_woken(&other).await);
        assert!(
            !other.take_own_jobs(),
            "it was heard, and is not told again"
        );
    }

    #[tokio::test]
    async fn an_error_with_some_topics_does_not_hide_the_others() {
        let mut names: Vec<_> = (0..TOPICS_AT_ONCE).map(|n| n.to_string()).collect();
        names.push("a".to_owned());
        let wakes = Wakes::new();
        let mut ticket = wakes.wait_for(Arc::new(vec!["a".to_owned()]));
        let find = async |names: Vec<String>| match names.len() {
            1 => Ok(names),
            _ => Err(sqlx::Error::PoolTimedOut.into()),
        };
        look_for(&wakes, &names, &mut false, find).await;
        let woken = ticket.woken(Instant::now() + LIMIT).await;
        assert_eq!(woken, Woken::Look);
    }

    /// As much of PostgreSQL as a connection that only listens needs. It answers so many
    /// statements, and then nothing any more.
    async fn serve(mut stream: TcpStream, mut answers: u32) -> std::io::Result<()> {
        // The startup message has no type.
        let length = stream.read_u32().await? as usize;
        stream.read_exact(&mut vec![0; length - 4]).await?;
        stream.write_all(b"R\0\0\0\x08\0\0\0\0").await?;
        stream.write_all(b"Z\0\0\0\x05I").await?;
        loop {
            let kind = stream.read_u8().await?;
            let length = stream.read_u32().await? as usize;
            stream.read_exact(&mut vec![0; length - 4]).await?;
            if kind == b'Q' && answers > 0 {
                answers -= 1;
                stream.write_all(b"C\0\0\0\x0bLISTEN\0").await?;
                stream.write_all(b"Z\0\0\0\x05I").await?;
            }
        }
    }

    /// A connection can end without a word, for example if the server loses its network.
    #[tokio::test]
    async fn a_server_that_says_nothing_any_more_is_noticed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                // `LISTEN` and one ping.
                tokio::spawn(serve(stream, 2));
            }
        });
        let store = StoreConfig {
            database_url: format!("postgres://a:a@127.0.0.1:{port}/a?sslmode=disable"),
            schema: "agata".into(),
            max_connections: 1,
        };
        let wakes = Wakes::new();
        let quiet = Duration::from_millis(50);
        let mut is_logged = true;
        let listening = listen_once(&wakes, &store, "x", quiet, &mut is_logged);
        let Err(_) = timeout(LIMIT, listening).await.expect("it is noticed");
        assert!(!is_logged, "it has listened");
        assert!(wakes.next_checks().await.all);
    }
}

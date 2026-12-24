//! What a node does for the requests that wait for external tasks: it tells the other
//! nodes about new tasks, hears of theirs, and looks for those that nobody has announced
//! (ADR-0066 point 8, ADR-0067 point 6).
//!
//! A message can get lost. Then the next look finds the task.

use std::sync::Arc;
use std::time::Duration;

use agata_store_pg::external_task::{self, topics_with_tasks};
use agata_store_pg::{Pool, StoreConfig, StoreError, begin, tested};
use serde::{Deserialize, Serialize};
use tokio::task::AbortHandle;
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};

use super::wakes::{News, Topic, Wakes};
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
}

/// The tasks of a node that run until this is dropped. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Background {
    _tasks: Arc<Running>,
}

struct Running(Vec<AbortHandle>);

impl Drop for Running {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

impl Background {
    pub fn start(wakes: &Wakes, pool: &Pool, store: StoreConfig, poll: Duration) -> Self {
        let node = new_id().simple().to_string();
        let send = send(
            wakes.clone(),
            pool.clone(),
            store.schema.clone(),
            node.clone(),
        );
        let tasks = [
            tokio::spawn(send).abort_handle(),
            tokio::spawn(listen(wakes.clone(), store, node)).abort_handle(),
            tokio::spawn(look(wakes.clone(), pool.clone(), poll)).abort_handle(),
        ];
        Self {
            _tasks: Arc::new(Running(tasks.into())),
        }
    }
}

/// Bundles what is new and tells it to the other nodes.
async fn send(wakes: Wakes, pool: Pool, schema: String, node: String) {
    loop {
        let news = wakes.next_news().await;
        for message in messages(&news, &schema, &node) {
            let sent = async {
                let mut connection = tested(&pool).await?;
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
    if parts.is_empty() && news.all {
        parts.push(Vec::new());
    }
    let message = |topics| Message {
        schema: schema.to_owned(),
        node: node.to_owned(),
        topics,
        all_topics: news.all,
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
}

/// Hears of the tasks of other nodes, with a connection of its own.
async fn listen(wakes: Wakes, store: StoreConfig, node: String) {
    let mut is_logged = false;
    loop {
        let Err(error) = listen_once(&wakes, &store, &node, &mut is_logged).await;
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
    is_logged: &mut bool,
) -> Result<std::convert::Infallible, StoreError> {
    let mut listener = external_task::listen(store).await?;
    *is_logged = false;
    loop {
        // What was sent before is lost, also after the connection was.
        wakes.set_listening(true);
        wakes.check_all();
        while let Some(message) = listener.try_recv().await? {
            receive(wakes, message.payload(), &store.schema, node);
        }
    }
}

/// Looks for tasks of the topics that somebody waits for: now and then, and when
/// somebody has a reason. One look at a time, for all requests together.
async fn look(wakes: Wakes, pool: Pool, poll: Duration) {
    let mut ticks = interval(poll.max(Duration::from_millis(1)));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let names = tokio::select! {
            _ = ticks.tick() => wakes.names(),
            checks = wakes.next_checks() => if checks.all { wakes.names() } else { checks.names },
        };
        let names: Vec<_> = names.into_iter().collect();
        for names in names.chunks(TOPICS_AT_ONCE) {
            match find(&pool, names).await {
                Ok(found) => wakes.heard(found.iter().map(|name| Topic::new(name))),
                Err(error) => {
                    tracing::debug!(%error, "looking for external tasks has failed");
                    break;
                }
            }
        }
    }
}

async fn find(pool: &Pool, names: &[String]) -> Result<Vec<String>, StoreError> {
    let mut connection = tested(pool).await?;
    let found = timeout(LIMIT, async {
        let mut transaction = begin(&mut connection).await?;
        let found = topics_with_tasks(&mut transaction, names).await?;
        transaction.rollback().await?;
        Ok(found)
    });
    let found = found.await;
    found.unwrap_or_else(|_| {
        drop(connection.detach());
        Err(sqlx::Error::PoolTimedOut.into())
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use super::{TOPICS_IN_MESSAGE, messages, receive};
    use crate::runtime::wakes::{News, Topic, Wakes};

    fn news(count: u64, all: bool) -> News {
        let topics: HashSet<_> = (0..count).map(|n| Topic(u64::MAX - n)).collect();
        News { topics, all }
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
            all: false,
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
            _ = ticket.woken() => panic!("woken by mistake"),
            () = tokio::task::yield_now() => {}
        }
        // A later version can say more.
        let newer = message.replacen('{', r#"{"jobs": true, "#, 1);
        receive(&wakes, &newer, "one", "y");
        ticket.woken().await.expect("woken");
        receive(
            &wakes,
            r#"{"schema": "one", "allTopics": true}"#,
            "one",
            "y",
        );
        assert!(wakes.next_checks().await.all);
    }
}

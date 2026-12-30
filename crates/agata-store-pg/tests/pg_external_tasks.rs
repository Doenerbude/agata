//! The statements for external tasks (ADR-0067).

mod common;

use agata_store_pg::external_task::{
    self as rows, CHOOSE, Change, Changed, EXTEND, FAIL, FreeTask, LOCK, Reader, SET_RETRIES,
    SIZES, Sizes, TOPICS_WITH_TASKS, UNLOCK, VALUES, hold, lock, sizes, values,
};
use agata_store_pg::{Pool, begin, connect, migrate};
use common::{Done, Prepared, Small, with_old_plans, with_schema};
use sqlx::{AssertSqlSafe, PgConnection};
use uuid::Uuid;

/// An instance with a definition, both with this number as ID.
const INSTANCE: Uuid = Uuid::from_u128(1);

/// The highest format that the node of these tests knows.
const FORMAT: i16 = 5;

async fn choose(
    connection: &mut PgConnection,
    topics: &[String],
    lock_ms: &[i64],
    limit: i64,
) -> Result<Vec<FreeTask>, sqlx::Error> {
    rows::choose(connection, topics, lock_ms, limit, FORMAT).await
}

async fn change(
    connection: &mut PgConnection,
    task: Uuid,
    change: Change<'_>,
) -> Result<Changed, sqlx::Error> {
    rows::change(connection, task, change, FORMAT).await
}

async fn topics_with_tasks(
    connection: &mut PgConnection,
    topics: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    rows::topics_with_tasks(connection, topics, FORMAT).await
}

async fn sql(pool: &Pool, statement: &str) {
    sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
        .execute(pool)
        .await
        .expect("SQL");
}

/// The tables with an instance that has no tasks.
async fn with_instance(test: impl AsyncFnOnce(Pool)) {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        sql(
            &pool,
            &format!(
                "INSERT INTO deployment (id, name) VALUES ('{INSTANCE}', 'd');
                 INSERT INTO resource (id, deployment_id, name, content, sha256)
                 VALUES ('{INSTANCE}', '{INSTANCE}', 'r', '', '');
                 INSERT INTO process_definition
                     (id, key, version, deployment_id, resource_id, compiled, compiled_format)
                 VALUES ('{INSTANCE}', 'P', 3, '{INSTANCE}', '{INSTANCE}', '', 1);
                 INSERT INTO process_instance
                     (id, definition_id, root_instance_id, state, stuck, variables_size,
                      variables_json_size)
                 VALUES ('{INSTANCE}', '{INSTANCE}', '{INSTANCE}', 'active', false, 7, 0);"
            ),
        )
        .await;
        test(pool.clone()).await;
        pool.close().await;
    })
    .await;
}

/// Adds tasks from `(number, topic, priority)`. A lower number is older.
async fn add(pool: &Pool, tasks: &[(u32, &str, i32)]) {
    for (number, topic, priority) in tasks {
        let id = Uuid::from_u128((*number).into());
        sql(
            pool,
            &format!(
                "INSERT INTO external_task (id, topic, process_instance_id, element_id,
                     definition_id, definition_key, priority, not_set, created_at)
                 VALUES ('{id}', '{topic}', '{INSTANCE}', 'A', '{INSTANCE}', 'P', {priority}, '{{}}',
                         now() - interval '1 day' + {number} * interval '1 second')"
            ),
        )
        .await;
    }
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

/// The numbers of the tasks that a transaction gets.
async fn numbers(connection: &mut sqlx::PgConnection, topics: &[&str], limit: i64) -> Vec<u128> {
    let topics = names(topics);
    let lock_ms = vec![60_000; topics.len()];
    let tasks = choose(connection, &topics, &lock_ms, limit);
    let tasks = tasks.await.expect("tasks");
    tasks.iter().map(|task| task.id.as_u128()).collect()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_most_important_and_then_the_oldest_tasks_come_first() {
    with_instance(async |pool| {
        add(
            &pool,
            &[
                (1, "a", 0),
                (2, "b", 5),
                (3, "a", 5),
                (4, "a", 9),
                (5, "c", 99),
                (6, "b", 0),
            ],
        )
        .await;
        {
            let mut all = pool.acquire().await.expect("a connection");
            let mut all = begin(&mut all).await.expect("a transaction");
            assert_eq!(numbers(&mut all, &["a", "b"], 9).await, [4, 2, 3, 1, 6]);
            all.rollback().await.expect("free");
        }

        // What others are working on is skipped, and nothing else is locked.
        let mut first = pool.acquire().await.expect("a connection");
        let mut first = begin(&mut first).await.expect("a transaction");
        assert_eq!(numbers(&mut first, &["a", "b"], 2).await, [4, 2]);
        let mut second = pool.acquire().await.expect("a connection");
        let mut second = begin(&mut second).await.expect("a transaction");
        assert_eq!(numbers(&mut second, &["a", "b"], 2).await, [3, 1]);
        let mut third_connection = pool.acquire().await.expect("a connection");
        let mut third = begin(&mut third_connection).await.expect("a transaction");
        assert_eq!(numbers(&mut third, &["a", "b"], 2).await, [6]);
        third.rollback().await.expect("free");
        second.rollback().await.expect("free");
        first.rollback().await.expect("free");

        // Neither locked ones, nor failed ones, nor suspended ones.
        sql(
            &pool,
            "UPDATE external_task SET lock_expires_at = now() + interval '1 hour'
             WHERE priority = 9;
             UPDATE external_task SET lock_expires_at = now() - interval '1 s'
             WHERE priority = 5;
             UPDATE external_task SET retries = 0 WHERE topic = 'a' AND priority = 0;
             UPDATE external_task SET suspended = true WHERE topic = 'c'",
        )
        .await;
        let mut connection = third_connection;
        let found = numbers(&mut connection, &["a", "b", "c"], 9).await;
        assert_eq!(found, [2, 3, 6]);
        let topics = names(&["a", "b", "c", "d"]);
        let free = topics_with_tasks(&mut connection, &topics).await;
        let mut free = free.expect("topics");
        free.sort();
        assert_eq!(free, ["a", "b"]);
    })
    .await;
}

/// More than the first and the second look go through, new tasks and expired ones.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn many_tasks_that_others_are_fetching_hide_no_free_one() {
    with_instance(async |pool| {
        sql(
            &pool,
            &format!(
                "INSERT INTO external_task (id, topic, process_instance_id, element_id,
                     definition_id, definition_key, not_set, created_at)
                 SELECT ('00000000-0000-0000-0000-' || lpad(to_hex(n), 12, '0'))::uuid, 'a',
                     '{INSTANCE}', 'A', '{INSTANCE}', 'P', '{{}}',
                     now() - interval '1 day' + n * interval '1 second'
                 FROM generate_series(1, 1501) n"
            ),
        )
        .await;
        for expired in [false, true] {
            if expired {
                sql(
                    &pool,
                    "UPDATE external_task SET lock_expires_at = created_at",
                )
                .await;
            }
            for others_have in [300, 1_500] {
                let mut others = pool.acquire().await.expect("a connection");
                let mut others = begin(&mut others).await.expect("a transaction");
                let locked = numbers(&mut others, &["a"], others_have).await;
                assert_eq!(locked.len() as i64, others_have);
                let mut connection = pool.acquire().await.expect("a connection");
                let next = u128::try_from(others_have + 1).expect("positive");
                assert_eq!(numbers(&mut connection, &["a", "b"], 1).await, [next]);
                others.rollback().await.expect("free");
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_task_sees_its_own_variables_before_those_of_the_instance() {
    with_instance(async |pool| {
        add(&pool, &[(2, "a", 0), (3, "a", 0)]).await;
        let (task, other) = (Uuid::from_u128(2), Uuid::from_u128(3));
        for (scope, name, value) in [
            (INSTANCE, "x", "1"),
            (INSTANCE, "y", "22"),
            (task, "x", "333"),
            (task, "z", "4444"),
            (other, "w", "0"),
        ] {
            sql(
                &pool,
                &format!(
                    "INSERT INTO variable (id, process_instance_id, scope_id, name, type, value,
                         size, json_size)
                     VALUES (gen_random_uuid(), '{INSTANCE}', '{scope}', '{name}', 'number',
                         '{value}', 64, {})",
                    value.len()
                ),
            )
            .await;
        }
        let mut connection = pool.acquire().await.expect("a connection");
        let wanted = names(&["x", "y", "x", "gone"]);
        let reader = |task, names| Reader {
            task,
            instance: INSTANCE,
            names,
        };
        let readers = [
            reader(task, None),
            reader(other, Some(&wanted[..])),
            reader(task, Some(&[][..])),
        ];
        let all = sizes(&mut connection, &readers, 3).await.expect("sizes");
        let expected = |entries, json, largest| Sizes {
            entries,
            names: entries,
            json,
            largest,
        };
        // `z` is too long. The size counts at most as much as a value can have.
        assert_eq!(
            all,
            [expected(3, 5, 30), expected(2, 3, 26), Sizes::default()]
        );

        let read = async |connection: &mut _, max_len, max_json, max_entries| {
            let values = values(connection, &readers, max_len, max_json, max_entries);
            let values = values.await.expect("values");
            let show = |v: &agata_store_pg::external_task::SeenVariable| {
                let value = v.value.as_deref().unwrap_or("-");
                format!(
                    "{}{}={value}{}",
                    v.task,
                    v.name,
                    if v.fits { "" } else { "!" }
                )
            };
            values.iter().map(show).collect::<Vec<_>>().join(" ")
        };
        let found = read(&mut connection, 9, 99, 99).await;
        assert_eq!(found, "0x=333 0y=22 0z=4444 1x=1 1y=22");
        // One that is too long does not take the room of the others.
        let found = read(&mut connection, 3, 99, 99).await;
        assert_eq!(found, "0x=333 0y=22 0z=-! 1x=1 1y=22");
        assert_eq!(read(&mut connection, 9, 5, 3).await, "0x=333 0y=22 0z=-!");
        sql(&pool, "UPDATE variable SET json_size = 1 WHERE name = 'y'").await;
        assert_eq!(read(&mut connection, 9, 99, 2).await, "0x=333 0y=-");
        // A row whose sizes make no sense stops nobody.
        sql(
            &pool,
            "UPDATE variable SET json_size = 9223372036854775807, size = 9223372036854775807",
        )
        .await;
        let all = sizes(&mut connection, &readers, 1 << 24)
            .await
            .expect("sizes");
        assert_eq!(all[0].json, 0);
        sql(&pool, "UPDATE variable SET json_size = 4").await;
        sizes(&mut connection, &readers, 1 << 24)
            .await
            .expect("sizes");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_lock_changes_only_for_its_worker_and_never_waits() {
    with_instance(async |pool| {
        add(&pool, &[(2, "a", 0)]).await;
        let task = Uuid::from_u128(2);
        let mut connection = pool.acquire().await.expect("a connection");
        let extend = |worker| Change::Extend {
            worker,
            lock_ms: 60_000,
        };
        let fail = |retries| Change::Fail {
            worker: "w",
            retries,
            pause_ms: 5_000,
            message: Some("m"),
            details: Some("d"),
        };
        for refused in [extend("w"), fail(1)] {
            let refused = change(&mut connection, task, refused).await;
            assert_eq!(refused.expect("an answer"), Changed::NotLocked);
        }
        let topics = names(&["a"]);
        let free = choose(&mut connection, &topics, &[60_000], 1).await;
        let free = free.expect("tasks").remove(0);
        assert_eq!((free.definition_version, free.variables_size), (3, 7));
        let locked = lock(&mut connection, "w", &[(task, free.expires_at)]).await;
        assert_eq!(locked.expect("locked"), 1);
        assert!(numbers(&mut connection, &["a"], 1).await.is_empty());

        let done = async |connection: &mut _, what| match change(connection, task, what).await {
            Ok(Changed::Done(done)) => done,
            other => panic!("{other:?}"),
        };
        let extended = done(&mut connection, extend("w")).await;
        assert!(extended.expires_at > Some(free.expires_at));
        assert_eq!((extended.instance, extended.retries), (INSTANCE, None));
        let refused = change(&mut connection, task, extend("x")).await;
        assert_eq!(refused.expect("an answer"), Changed::NotLocked);

        // The same worker can fail again, also with more retries.
        assert_eq!(done(&mut connection, fail(0)).await.retries, Some(0));
        let failed = done(&mut connection, fail(2)).await;
        assert_eq!(failed.retries, Some(2));
        assert!(failed.expires_at < extended.expires_at);

        sql(&pool, "UPDATE external_task SET lock_expires_at = now()").await;
        let refused = change(&mut connection, task, extend("w")).await;
        assert_eq!(refused.expect("an answer"), Changed::Expired);
        done(&mut connection, fail(1)).await;
        let unlocked = done(&mut connection, Change::Unlock).await;
        assert_eq!((unlocked.expires_at, unlocked.retries), (None, Some(1)));
        assert_eq!(unlocked.topic, "a");
        assert!(unlocked.is_written && unlocked.is_free);

        // New retries leave a pause as it is. Only after it, somebody else can have the task.
        lock(&mut connection, "w", &[(task, free.expires_at)])
            .await
            .expect("locked");
        assert!(!done(&mut connection, extend("w")).await.is_free);
        let paused = done(&mut connection, fail(0)).await;
        let set = done(&mut connection, Change::SetRetries(3)).await;
        assert_eq!((set.expires_at, set.retries), (paused.expires_at, Some(3)));
        assert!(set.is_written && !set.is_free);
        sql(&pool, "UPDATE external_task SET lock_expires_at = now()").await;
        assert!(done(&mut connection, Change::SetRetries(1)).await.is_free);
        done(&mut connection, Change::Unlock).await;

        // There is nothing to unlock, so the row stays as it is.
        let version = async || {
            sqlx::query_scalar::<_, String>("SELECT xmin || ' ' || xmax FROM external_task")
                .fetch_one(&pool)
                .await
                .expect("the version of the row")
        };
        let before = version().await;
        let again = done(&mut connection, Change::Unlock).await;
        assert!(!again.is_written);
        assert_eq!(
            (
                again.instance,
                again.expires_at,
                again.retries,
                &*again.topic
            ),
            (INSTANCE, None, Some(1), "a")
        );
        assert_eq!(version().await, before);

        // Without a pause, a failed task is like a new one, but its worker can go on.
        lock(&mut connection, "w", &[(task, free.expires_at)])
            .await
            .expect("locked");
        let now = Change::Fail {
            worker: "w",
            retries: 1,
            pause_ms: 0,
            message: None,
            details: None,
        };
        assert_eq!(done(&mut connection, now).await.expires_at, None);
        assert_eq!(numbers(&mut connection, &["a"], 1).await, [2]);
        assert_eq!(done(&mut connection, fail(1)).await.retries, Some(1));
        done(&mut connection, Change::Unlock).await;

        let mut other = pool.acquire().await.expect("a connection");
        let mut other = begin(&mut other).await.expect("a transaction");
        assert_eq!(
            hold(&mut other, task, "w").await.expect("a row"),
            Some(false)
        );
        let busy = change(&mut connection, task, extend("w")).await;
        assert_eq!(busy.expect("an answer"), Changed::Busy);
        other.rollback().await.expect("free");
        let gone = change(&mut connection, Uuid::nil(), Change::Unlock).await;
        assert_eq!(gone.expect("an answer"), Changed::NoSuchTask);
    })
    .await;
}

/// The numbers that a plan has after this label.
fn counts(plan: &str, label: &str) -> Vec<f64> {
    let after = plan.split(label).skip(1);
    let number = |text: &str| {
        let end = text.find([' ', ')', '\n']).unwrap_or(text.len());
        text[..end].parse().expect("a number")
    };
    after.map(number).collect()
}

/// 20,000 tasks of 20 topics in 2,000 instances, and in front of them as many that no
/// worker can get now. The generic plan of each statement finds its rows with an index,
/// and reads only a few.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn each_topic_and_each_variable_is_found_with_an_index() {
    with_instance(async |pool| {
        sql(
            &pool,
            &format!(
                "INSERT INTO process_instance (id, definition_id, root_instance_id, state, stuck,
                     variables_size, variables_json_size)
                 SELECT ('00000000-0000-0000-0001-' || lpad(n::text, 12, '0'))::uuid, '{INSTANCE}',
                     '{INSTANCE}', 'active', false, 0, 0 FROM generate_series(0, 1999) n;
                 INSERT INTO external_task (id, topic, process_instance_id, element_id,
                     definition_id, definition_key, priority, not_set, lock_expires_at, retries,
                     suspended)
                 SELECT ('00000000-0000-0000-0002-' || lpad(n::text, 12, '0'))::uuid, 't' || n % 20,
                     ('00000000-0000-0000-0001-' || lpad((n % 2000)::text, 12, '0'))::uuid, 'A',
                     '{INSTANCE}', 'P', CASE WHEN n <= 20000 THEN n % 7 ELSE 9 END, '{{}}',
                     CASE WHEN n <= 10000 THEN NULL
                          WHEN n <= 20000 THEN now() - n * interval '1 second'
                          WHEN n <= 38000 THEN now() + n * interval '1 minute' END,
                     CASE WHEN n > 38000 AND n % 3 = 0 THEN 0 END, n > 38000 AND n % 3 > 0
                 FROM generate_series(1, 40000) n;
                 INSERT INTO variable (id, process_instance_id, scope_id, name, type, value, size,
                     json_size)
                 SELECT gen_random_uuid(), id, id, 'v' || n, 'number', '1', 64, 1
                 FROM process_instance, generate_series(1, 10) n"
            ),
        )
        .await;
        for analyzed in [false, true] {
            if analyzed {
                sql(&pool, "ANALYZE process_instance, external_task, variable").await;
            }
            let mut connection = pool.acquire().await.expect("a connection");
            let mut transaction = begin(&mut connection).await.expect("a transaction");
            let topics = "'{t1,t2,t3,none}'";
            let task = "'{00000000-0000-0000-0000-000000000009}'";
            let instance = "'{00000000-0000-0000-0001-000000000009}'";
            let one = "'00000000-0000-0000-0002-000000000009'";
            const NEW: &str = "external_task_never_locked";
            const EXPIRY: &str = "external_task_expiry";
            const ID: &str = "external_task_pkey";
            const NAME: &str = "variable_scope_id_name_key";
            for (types, statement, values, indexes) in [
                (
                    "text[], bigint[], bigint, bigint, smallint",
                    CHOOSE,
                    format!("{topics}, '{{1,1,1,1}}', 5, 25, 5"),
                    // Of each topic, 500 have expired.
                    &[(NEW, 25), (EXPIRY, 500), (ID, 1)][..],
                ),
                (
                    "text[], smallint",
                    TOPICS_WITH_TASKS,
                    format!("{topics}, 5"),
                    &[(NEW, 1), (EXPIRY, 1)],
                ),
                (
                    "uuid[], uuid[], jsonb[], bigint",
                    SIZES,
                    format!("{task}, {instance}, '{{NULL}}', 9"),
                    &[(NAME, 10)],
                ),
                (
                    "uuid[], uuid[], jsonb[], bigint, bigint, bigint",
                    VALUES,
                    format!(r#"{task}, {instance}, ARRAY['["v1","v2"]'::jsonb], 9, 9, 9"#),
                    &[(NAME, 10)],
                ),
                (
                    "text, uuid[], timestamptz[]",
                    LOCK,
                    format!("'w', ARRAY[{one}::uuid], ARRAY[now()]"),
                    &[(ID, 1)],
                ),
                (
                    "uuid, text, bigint, smallint",
                    EXTEND,
                    format!("{one}, 'w', 5, 5"),
                    &[(ID, 1)],
                ),
                (
                    "uuid, text, bigint, integer, text, text, smallint",
                    FAIL,
                    format!("{one}, 'w', 5, 1, NULL, NULL, 5"),
                    &[(ID, 1)],
                ),
                ("uuid, smallint", UNLOCK, format!("{one}, 5"), &[(ID, 1)]),
                (
                    "uuid, integer, smallint",
                    SET_RETRIES,
                    format!("{one}, 1, 5"),
                    &[(ID, 1)],
                ),
            ] {
                let prepare = format!("DEALLOCATE ALL; PREPARE s ({types}) AS {statement}");
                sqlx::raw_sql(AssertSqlSafe(prepare))
                    .execute(&mut *transaction)
                    .await
                    .expect("prepared");
                let explain =
                    format!("EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF) EXECUTE s ({values})");
                let plan: Vec<String> = sqlx::query_scalar(AssertSqlSafe(explain))
                    .persistent(false)
                    .fetch_all(&mut *transaction)
                    .await
                    .expect("a plan");
                let text = plan.join("\n");
                assert!(!text.contains("Seq Scan"), "{text}");
                // Each look into the table returns only what is needed. Only the single row
                // of a change is filtered.
                for (index, most) in indexes {
                    let lines = plan.iter().filter(|line| line.contains(index));
                    let rows: Vec<_> = lines.flat_map(|line| counts(line, "rows=")).collect();
                    assert!(!rows.is_empty(), "{index}: {text}");
                    let most = f64::from(*most);
                    assert!(rows.iter().all(|rows| *rows <= most), "{index}: {text}");
                }
                let removed = counts(&text, "Rows Removed by Filter: ");
                assert!(removed.iter().sum::<f64>() <= 2.0, "{text}");
            }
            transaction.rollback().await.expect("free");
        }
    })
    .await;
}

/// If many locks expire at once, a fetch reads those that expired first.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_fetch_reads_only_some_of_many_expired_locks() {
    with_instance(async |pool| {
        sql(
            &pool,
            &format!(
                "INSERT INTO external_task (id, topic, process_instance_id, element_id,
                     definition_id, definition_key, priority, not_set, lock_expires_at)
                 SELECT ('00000000-0000-0000-0000-' || lpad(to_hex(n), 12, '0'))::uuid, 'a',
                     '{INSTANCE}', 'A', '{INSTANCE}', 'P', n, '{{}}',
                     now() - interval '1 day' + n * interval '1 second'
                 FROM generate_series(1, 3000) n"
            ),
        )
        .await;
        let mut connection = pool.acquire().await.expect("a connection");
        // The most important one of the first 1,000.
        assert_eq!(numbers(&mut connection, &["a"], 2).await, [1_000, 999]);
    })
    .await;
}

/// A connection keeps its plans while the tables grow. They still read only a few rows.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn plans_for_small_tables_do_not_read_large_ones() {
    /// Instances with a task and a variable each. A fifth of the tasks has a lock that has
    /// expired, and another one a lock of `w` that has not. The newest ones have a topic of
    /// their own.
    fn more(first: u32, last: u32) -> String {
        let id = "('00000000-0000-0000-0002-' || lpad(n::text, 12, '0'))::uuid";
        format!(
            "INSERT INTO process_instance (id, definition_id, root_instance_id, state, stuck,
                 variables_size, variables_json_size)
             SELECT {id}, '{INSTANCE}', {id}, 'active', false, 0, 0
             FROM generate_series({first}, {last}) n;
             INSERT INTO external_task (id, topic, process_instance_id, element_id,
                 definition_id, definition_key, priority, not_set, lock_expires_at, worker_id)
             SELECT {id}, CASE WHEN n > 39000 THEN 'new' ELSE 't' || n % 20 END, {id}, 'A', '{INSTANCE}', 'P', n % 7, '{{}}',
                 CASE n % 5 WHEN 0 THEN now() - n * interval '1 second'
                     WHEN 4 THEN now() + interval '1 hour' END,
                 CASE WHEN n % 5 IN (0, 4) THEN 'w' END
             FROM generate_series({first}, {last}) n;
             INSERT INTO variable (id, process_instance_id, scope_id, name, type, value, size,
                 json_size)
             SELECT gen_random_uuid(), {id}, {id}, 'v', 'number', '1', 64, 1
             FROM generate_series({first}, {last}) n"
        )
    }
    let task = "'{00000000-0000-0000-0002-000000000009}'";
    let one = "'00000000-0000-0000-0002-000000000009'";
    // As many as one fetch can lock.
    let many: Vec<_> = (1..=100)
        .map(|n| format!("00000000-0000-0000-0002-{:012}", n * 399))
        .collect();
    let many = many.join(",");
    let topics = "'{t1,t2,t3,none}'";
    let statements = [
        (
            "text[], bigint[], bigint, bigint, smallint",
            CHOOSE,
            format!("{topics}, '{{1,1,1,1}}', 5, 25, 5"),
        ),
        (
            "text[], bigint[], bigint, bigint, smallint",
            CHOOSE,
            "'{new}', '{1}', 100, 200, 5".to_owned(),
        ),
        (
            "text[], smallint",
            TOPICS_WITH_TASKS,
            format!("{topics}, 5"),
        ),
        (
            "uuid[], uuid[], jsonb[], bigint",
            SIZES,
            format!("{task}, {task}, '{{NULL}}', 9"),
        ),
        (
            "uuid[], uuid[], jsonb[], bigint, bigint, bigint",
            VALUES,
            format!(r#"{task}, {task}, ARRAY['["v","w"]'::jsonb], 9, 9, 9"#),
        ),
        (
            "text, uuid[], timestamptz[]",
            LOCK,
            format!("'w', '{{{many}}}', array_fill(now(), ARRAY[100])"),
        ),
        (
            "uuid, text, bigint, smallint",
            EXTEND,
            format!("{one}, 'w', 5, 5"),
        ),
        (
            "uuid, text, bigint, integer, text, text, smallint",
            FAIL,
            format!("{one}, 'w', 5, 1, NULL, NULL, 5"),
        ),
        ("uuid, smallint", UNLOCK, format!("{one}, 5")),
        (
            "uuid, integer, smallint",
            SET_RETRIES,
            format!("{one}, 1, 5"),
        ),
    ]
    .map(|(types, statement, values)| Prepared {
        types,
        statement,
        values,
    });
    // Buffers, and rows from indexes or thrown away.
    let small = (100.0, 10.0);
    let limits = [
        (300.0, 200.0),
        (2_000.0, 1_000.0),
        small,
        small,
        small,
        (2_000.0, 110.0),
        small,
        small,
        small,
        small,
    ];
    let mut all = Vec::new();
    for before in [0, 1, 2, 5, 20, 50, 100, 1_000] {
        for is_vacuumed in [true, false] {
            all.push(Small {
                name: format!("{before}, vacuumed: {is_vacuumed}"),
                rows: more(1, before),
                large: more(before + 1, 40_000),
                is_vacuumed,
            });
        }
    }
    let mut wrong = Vec::new();
    with_instance(async |pool| {
        let tables = ["process_instance", "external_task", "variable"];
        for (small, found) in with_old_plans(&pool, &statements, &tables, &all).await {
            for (most, done) in limits.iter().zip(found) {
                let Done {
                    plan,
                    buffers,
                    rows,
                } = done;
                if buffers >= most.0 || rows >= most.1 {
                    wrong.push(format!(
                        "after {small}: {buffers} buffers, {rows} rows\n{plan}"
                    ));
                }
            }
        }
    })
    .await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// ADR-0084 point 4: a task of a later version is left to the nodes that know it, whatever
/// somebody wants from it. One without a format is older than this rule.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_task_of_a_later_version_is_left_alone() {
    with_instance(async |pool| {
        add(&pool, &[(1, "a", 9), (2, "a", 1), (3, "a", 0), (4, "b", 0)]).await;
        sql(
            &pool,
            "UPDATE external_task SET compiled_format = CASE priority WHEN 1 THEN 5 ELSE 6 END
             WHERE topic = 'b' OR priority > 0",
        )
        .await;
        let mut connection = pool.acquire().await.expect("a connection");
        assert_eq!(numbers(&mut connection, &["a", "b"], 9).await, [2, 3]);
        let topics = names(&["a", "b"]);
        let free = topics_with_tasks(&mut connection, &topics).await;
        assert_eq!(free.expect("topics"), ["a"]);

        let task = Uuid::from_u128(1);
        let row = async || -> String {
            let query = "SELECT t::text FROM external_task t WHERE id = $1";
            let row = sqlx::query_scalar(query).bind(task).fetch_one(&pool).await;
            row.expect("a task")
        };
        // As if a node of the later version had given it to a worker, and without a lock.
        for lock in ["NULL, NULL", "'w', now() + interval '1 minute'"] {
            let set = format!(
                "UPDATE external_task SET (worker_id, lock_expires_at) = ROW({lock}) WHERE id = '{task}'"
            );
            sql(&pool, &set).await;
            let before = row().await;
            for wanted in [
                Change::Extend {
                    worker: "w",
                    lock_ms: 1,
                },
                Change::Fail {
                    worker: "w",
                    retries: 1,
                    pause_ms: 0,
                    message: None,
                    details: None,
                },
                Change::Unlock,
                Change::SetRetries(1),
            ] {
                let changed = change(&mut connection, task, wanted).await;
                assert_eq!(changed.expect("an answer"), Changed::TooNew);
            }
            assert_eq!(row().await, before);
        }
    })
    .await;
}

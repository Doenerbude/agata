//! The statements for external tasks (ADR-0067).

mod common;

use agata_store_pg::external_task::{
    CHOOSE, Change, Changed, Reader, SIZES, Sizes, TOPICS_WITH_TASKS, VALUES, change, choose, hold,
    lock, sizes, topics_with_tasks, values,
};
use agata_store_pg::{Pool, begin, connect, migrate};
use common::with_schema;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// An instance with a definition, both with this number as ID.
const INSTANCE: Uuid = Uuid::from_u128(1);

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

/// More than the first look goes through.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn many_tasks_that_others_are_fetching_hide_no_free_one() {
    with_instance(async |pool| {
        let tasks: Vec<_> = (2..303).map(|number| (number, "a", 0)).collect();
        add(&pool, &tasks).await;
        let mut others = pool.acquire().await.expect("a connection");
        let mut others = begin(&mut others).await.expect("a transaction");
        assert_eq!(numbers(&mut others, &["a"], 300).await.len(), 300);
        let mut connection = pool.acquire().await.expect("a connection");
        assert_eq!(numbers(&mut connection, &["a", "b"], 1).await, [302]);
        others.rollback().await.expect("free");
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

        let mut other = pool.acquire().await.expect("a connection");
        let mut other = begin(&mut other).await.expect("a transaction");
        assert_eq!(
            hold(&mut other, task, "w").await.expect("a row"),
            Some(false)
        );
        let busy = change(&mut connection, task, Change::Unlock).await;
        assert_eq!(busy.expect("an answer"), Changed::Busy);
        other.rollback().await.expect("free");
        let gone = change(&mut connection, Uuid::nil(), Change::Unlock).await;
        assert_eq!(gone.expect("an answer"), Changed::NoSuchTask);
    })
    .await;
}

/// 20,000 tasks of 20 topics in 2,000 instances. The generic plan of each statement
/// finds its rows with an index, and reads only a few.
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
                     definition_id, definition_key, priority, not_set)
                 SELECT gen_random_uuid(), 't' || n % 20,
                     ('00000000-0000-0000-0001-' || lpad((n % 2000)::text, 12, '0'))::uuid, 'A',
                     '{INSTANCE}', 'P', n % 7, '{{}}' FROM generate_series(1, 20000) n;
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
            for (types, statement, values, index, most) in [
                (
                    "text[], bigint[], bigint, bigint",
                    CHOOSE,
                    format!("{topics}, '{{1,1,1,1}}', 5, 25"),
                    "external_task_fetch",
                    25,
                ),
                (
                    "text[]",
                    TOPICS_WITH_TASKS,
                    topics.to_owned(),
                    "external_task_fetch",
                    1,
                ),
                (
                    "uuid[], uuid[], jsonb[], bigint",
                    SIZES,
                    format!("{task}, {instance}, '{{NULL}}', 9"),
                    "variable_scope_id_name_key",
                    10,
                ),
                (
                    "uuid[], uuid[], jsonb[], bigint, bigint, bigint",
                    VALUES,
                    format!(r#"{task}, {instance}, ARRAY['["v1","v2"]'::jsonb], 9, 9, 9"#),
                    "variable_scope_id_name_key",
                    10,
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
                assert!(text.contains(index), "{text}");
                // Each look into the table returns only what is needed.
                for line in plan.iter().filter(|line| line.contains(index)) {
                    let rows = line.split("rows=").last().expect("rows");
                    let rows: f64 = rows
                        .split([' ', ')'])
                        .next()
                        .and_then(|rows| rows.parse().ok())
                        .unwrap_or_default();
                    assert!(rows <= f64::from(most), "{text}");
                }
            }
            transaction.rollback().await.expect("free");
        }
    })
    .await;
}

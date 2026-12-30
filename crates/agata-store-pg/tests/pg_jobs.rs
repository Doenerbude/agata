//! The statements for jobs (ADR-0066).

mod common;

use std::time::Duration;

use agata_store_pg::external_task::limit_statements;
use agata_store_pg::job::{
    ACQUIRE, ACQUIRE_SUSPECT, Cursor, Failure, Found, LEASE_LOST, OFTEN, RECLAIM,
    RECLAIMED_AT_ONCE, RELEASE, SET_RETRIES, SetRetries, Taken, Terms, Turns, acquire,
    acquire_suspect, fail, give_back, hold, put_back, put_back_unusable, reclaim, release,
    set_retries,
};
use agata_store_pg::{Pool, begin, connect, migrate};
use common::{Done, Prepared, Small, with_old_plans, with_schema};
use sqlx::{AssertSqlSafe, PgConnection, Row};
use uuid::Uuid;

const TERMS: Terms<'static> = Terms {
    token: "n/1",
    lease_ms: 60_000,
    kinds: &["async"],
    format: 1,
};

const WHY: Failure<'static> = Failure {
    code: "c",
    message: "m",
};

async fn sql(pool: &Pool, statement: &str) {
    sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
        .execute(pool)
        .await
        .expect("SQL");
}

async fn with_jobs(test: impl AsyncFnOnce(Pool)) {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        test(pool.clone()).await;
        pool.close().await;
    })
    .await;
}

/// `n` as an ID.
fn id(n: u32) -> Uuid {
    Uuid::from_u128(n.into())
}

/// Adds jobs from `(number, instance, definition)`. A lower number is due earlier; all
/// of them are due.
async fn add(pool: &Pool, jobs: &[(u32, u32, u32)]) {
    for (number, instance, definition) in jobs {
        sql(
            pool,
            &format!(
                "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                     retries, retry_policy, due_at)
                 VALUES ('{}', 'async', '{}', '{}', 1, 3, 'R3/PT1M',
                     now() - interval '1 day' + {number} * interval '1 second')",
                id(*number),
                id(*instance),
                id(*definition),
            ),
        )
        .await;
    }
}

fn numbers(found: &Found) -> Vec<u128> {
    let mut numbers: Vec<_> = found.jobs.iter().map(|job| job.id.as_u128()).collect();
    numbers.sort_unstable();
    numbers
}

async fn get(connection: &mut PgConnection, limit: i64, busy: &[Uuid]) -> Found {
    let taken = Taken {
        instances: busy,
        ..Taken::default()
    };
    let found = acquire(connection, TERMS, limit, taken, Cursor::default()).await;
    found.expect("jobs")
}

/// One column of a job as a text.
async fn field(pool: &Pool, job: Uuid, expression: &str) -> Option<String> {
    let query = format!("SELECT ({expression})::text FROM job WHERE id = $1");
    sqlx::query_scalar(AssertSqlSafe(query))
        .bind(job)
        .fetch_one(pool)
        .await
        .expect("a job")
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_job_of_each_instance_and_definitions_in_turns() {
    with_jobs(async |pool| {
        // Definition 100 has the oldest jobs, and instance 10 two of them.
        add(
            &pool,
            &[
                (1, 10, 100),
                (2, 10, 100),
                (3, 11, 100),
                (4, 12, 100),
                (5, 20, 200),
            ],
        )
        .await;
        let mut connection = pool.acquire().await.expect("a connection");
        let found = get(&mut connection, 2, &[]).await;
        assert_eq!(numbers(&found), [1, 5]);
        assert!(found.is_more && !found.suspects);
        let job = &found.jobs[0];
        assert_eq!(
            (job.retries, job.retry_policy.as_deref()),
            (3, Some("R3/PT1M"))
        );

        // What is leased is not there again, but the next one of its instance is, unless
        // this node works on the instance.
        let found = get(&mut connection, 9, &[id(10)]).await;
        assert_eq!(numbers(&found), [3, 4]);
        assert!(!found.is_more);
        assert_eq!(numbers(&get(&mut connection, 9, &[]).await), [2]);
        assert!(get(&mut connection, 9, &[]).await.jobs.is_empty());
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_jobs_that_can_run_now_are_acquired() {
    with_jobs(async |pool| {
        let jobs: Vec<_> = (1..=8).map(|n| (n, n + 10, 100)).collect();
        add(&pool, &jobs).await;
        for (job, change) in [
            (1, "kind = 'batch'"),
            (2, "compiled_format = 2"),
            (3, "suspended = true"),
            (4, "retries = 0"),
            (5, "due_at = now() + interval '1 hour'"),
            (6, "lost_leases = 1"),
            (
                7,
                "lock_expires_at = now() - interval '1 s', lock_owner = 'x'",
            ),
        ] {
            sql(
                &pool,
                &format!("UPDATE job SET {change} WHERE id = '{}'", id(job)),
            )
            .await;
        }
        let mut connection = pool.acquire().await.expect("a connection");
        let found = get(&mut connection, 9, &[]).await;
        assert_eq!(numbers(&found), [8]);
        assert!(found.suspects && !found.is_more);
        let next = found.next_ms.expect("a job of the future");
        assert!((3_500_000..=3_600_000).contains(&next), "{next}");

        let suspect = acquire_suspect(&mut connection, TERMS, false)
            .await
            .expect("a job");
        assert_eq!(suspect.expect("a suspect").id, id(6));
        let none = acquire_suspect(&mut connection, TERMS, false)
            .await
            .expect("no error");
        assert!(none.is_none());
        assert!(!get(&mut connection, 9, &[]).await.suspects);

        // One that pauses is also a reason to look again.
        sql(
            &pool,
            "UPDATE job SET lock_expires_at = NULL, due_at = now() + interval '1 minute'
             WHERE lost_leases > 0",
        )
        .await;
        let next = get(&mut connection, 9, &[]).await.next_ms;
        let next = next.expect("a suspect of the future");
        assert!((50_000..=60_000).contains(&next), "{next}");
    })
    .await;
}

/// Adds this many jobs of a definition, each of another instance, all due since a day.
async fn add_many(pool: &Pool, count: u32, definition: u32) {
    sql(
        pool,
        &format!(
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 due_at)
             SELECT gen_random_uuid(), 'async', gen_random_uuid(), '{}', 1,
                 now() - interval '1 day' + n * interval '1 millisecond'
             FROM generate_series(1, {count}) n",
            id(definition)
        ),
    )
    .await;
}

fn turns(definition: u32, running: i64, last: i64) -> Turns {
    let definition = id(definition);
    Turns {
        definition,
        running,
        last,
    }
}

/// Among definitions that run equally many jobs, not the oldest job comes first, but that
/// of the definition that has waited longest for a turn.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_definition_that_has_waited_longest_comes_first() {
    with_jobs(async |pool| {
        let jobs = [
            (1, 10, 100),
            (2, 11, 100),
            (3, 20, 200),
            (4, 30, 300),
            (5, 40, 400),
        ];
        let had = [
            turns(100, 0, 8),
            turns(200, 1, 5),
            turns(300, 0, 7),
            // It has no job.
            turns(500, 0, 1),
        ];
        for (limit, expected) in [
            // The node does not know it yet.
            (1, &[5][..]),
            (2, &[4, 5]),
            (3, &[1, 4, 5]),
            // The second turn of both.
            (4, &[1, 3, 4, 5]),
        ] {
            sql(&pool, "TRUNCATE job").await;
            add(&pool, &jobs).await;
            let mut connection = pool.acquire().await.expect("a connection");
            let taken = Taken {
                turns: &had,
                ..Taken::default()
            };
            let found = acquire(&mut connection, TERMS, limit, taken, Cursor::default()).await;
            assert_eq!(numbers(&found.expect("jobs")), expected, "{limit}");
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_jobs_that_run_are_turns_of_their_definitions() {
    // Behind 300 older ones, the job is in the second window of the first look. Behind
    // 5,000, the cursor comes to it.
    for (older, most) in [(10, 1), (300, 1), (5_000, 26)] {
        with_jobs(async |pool| {
            add_many(&pool, older, 100).await;
            add(&pool, &[(86_000, 20, 200)]).await;
            let mut connection = pool.acquire().await.expect("a connection");
            let runs = [turns(100, 3, 1)];
            let mut cursor = Cursor::default();
            for look in 1.. {
                let taken = Taken {
                    turns: &runs,
                    ..Taken::default()
                };
                let found = acquire(&mut connection, TERMS, 1, taken, cursor).await;
                let found = found.expect("jobs");
                assert_eq!(found.jobs.len(), 1);
                if found.jobs[0].definition == Some(id(200)) {
                    break;
                }
                assert!(look < most, "{older}: only jobs of the first definition");
                cursor = found.cursor;
            }

            // If the other definition runs more, it is the turn of the first one.
            add(&pool, &[(86_001, 21, 200)]).await;
            let runs = [turns(100, 3, 2), turns(200, 4, 1)];
            let taken = Taken {
                turns: &runs,
                ..Taken::default()
            };
            let found = acquire(&mut connection, TERMS, 1, taken, cursor).await;
            assert_eq!(found.expect("jobs").jobs[0].definition, Some(id(100)));
        })
        .await;
    }
}

/// 1,000 jobs of one instance are due before the one of another instance.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_with_many_jobs_does_not_hide_others() {
    with_jobs(async |pool| {
        sql(
            &pool,
            &format!(
                "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                     due_at)
                 SELECT gen_random_uuid(), 'async', '{}', '{}', 1, now() - interval '1 day'
                 FROM generate_series(1, 1000)",
                id(10),
                id(100)
            ),
        )
        .await;
        add(&pool, &[(86_000, 11, 100)]).await;
        let mut connection = pool.acquire().await.expect("a connection");
        let mut cursor = Cursor::default();
        let mut looks = 0;
        loop {
            let taken = Taken {
                instances: &[id(10)],
                ..Taken::default()
            };
            let found = acquire(&mut connection, TERMS, 2, taken, cursor).await;
            let found = found.expect("jobs");
            looks += 1;
            if !found.jobs.is_empty() {
                assert_eq!(numbers(&found), [86_000]);
                assert_eq!(found.cursor, Cursor::default(), "it begins again");
                break;
            }
            assert!(found.is_more);
            cursor = found.cursor;
        }
        assert_eq!(looks, 5, "the first one reads two windows");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn acquiring_skips_what_others_have_locked() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100), (2, 11, 100)]).await;
        let mut other = pool.acquire().await.expect("a connection");
        let mut other = begin(&mut other).await.expect("a transaction");
        assert_eq!(numbers(&get(&mut other, 1, &[]).await), [1]);
        let mut connection = pool.acquire().await.expect("a connection");
        assert_eq!(numbers(&get(&mut connection, 9, &[]).await), [2]);
        let busy = set_retries(&mut connection, id(1), 5).await;
        assert_eq!(busy.expect("an answer"), SetRetries::Busy);
        assert_eq!(
            hold(&mut connection, id(1), "n/1")
                .await
                .expect("an answer"),
            None
        );
        other.rollback().await.expect("free");
        assert_eq!(numbers(&get(&mut connection, 9, &[]).await), [1]);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_changes_only_for_the_owner_of_its_lease() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100)]).await;
        let job = id(1);
        let mut connection = pool.acquire().await.expect("a connection");
        let connection = &mut *connection;
        get(connection, 1, &[]).await;
        assert_eq!(
            hold(connection, job, "n/1").await.expect("a row"),
            Some(true)
        );
        assert_eq!(
            hold(connection, job, "n/2").await.expect("a row"),
            Some(false)
        );
        assert_eq!(hold(connection, id(9), "n/1").await.expect("no row"), None);
        assert_eq!(
            fail(connection, job, "n/2", WHY, 0)
                .await
                .expect("no error"),
            None
        );
        let none = put_back(connection, job, "n/2", WHY, 0).await;
        assert_eq!(none.expect("no error"), None);
        assert!(!give_back(connection, job, "n/2").await.expect("no error"));
        let none = put_back_unusable(connection, job, "n/2", WHY).await;
        assert_eq!(none.expect("no error"), None);

        // Without an attempt, and at the same place.
        assert!(give_back(connection, job, "n/1").await.expect("no error"));
        assert_eq!(numbers(&get(connection, 1, &[]).await), [1]);
        let times = put_back(connection, job, "n/1", WHY, 60_000).await;
        assert_eq!(times.expect("no error"), Some(1));
        assert!(get(connection, 1, &[]).await.jobs.is_empty());
        assert_eq!(field(&pool, job, "retries").await.as_deref(), Some("3"));

        // New retries make it due.
        let done = set_retries(connection, job, 2).await.expect("an answer");
        assert_eq!(done, SetRetries::Done(Some(id(10))));
        for left in [1, 0] {
            assert_eq!(numbers(&get(connection, 1, &[]).await), [1]);
            sql(&pool, "UPDATE job SET lost_leases = 2").await;
            let after = fail(connection, job, "n/1", WHY, 0).await;
            assert_eq!(after.expect("no error"), Some(left));
            let state = "error_code || last_error || lost_leases || (lock_owner IS NULL)";
            assert_eq!(field(&pool, job, state).await.as_deref(), Some("cm0true"));
        }
        assert!(
            get(connection, 1, &[]).await.jobs.is_empty(),
            "no attempt is left"
        );
        let gone = set_retries(connection, id(9), 2).await.expect("an answer");
        assert_eq!(gone, SetRetries::NoSuchJob);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_that_is_put_back_often_pauses_longer_and_keeps_the_reason() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100)]).await;
        let mut connection = pool.acquire().await.expect("a connection");
        let connection = &mut *connection;
        let state = "retries || ' ' || coalesce(error_code, '-') || ' '
            || round(extract(epoch FROM due_at - now()))";
        let mut put_back_once = async |times, expected: &str| {
            sql(&pool, "UPDATE job SET due_at = now()").await;
            assert_eq!(numbers(&get(connection, 1, &[]).await), [1]);
            let found = put_back(connection, id(1), "n/1", WHY, 2_000).await;
            assert_eq!(found.expect("no error"), Some(times));
            let found = field(&pool, id(1), state).await;
            assert_eq!(found.as_deref(), Some(expected), "{times}");
        };
        for (times, expected) in (1..).zip([
            "3 - 2", "3 - 2", "3 - 2", "3 - 2", "3 c 4", "3 c 8", "3 c 16", "3 c 32", "3 c 60",
            "3 c 60",
        ]) {
            assert_eq!(times >= OFTEN, expected.contains('c'));
            put_back_once(times, expected).await;
        }
        sql(&pool, "UPDATE job SET put_backs = 2000000000").await;
        put_back_once(1_000_001, "3 c 60").await;

        // An attempt ends the row, and so does somebody who sets the retries.
        let reset = "put_backs = 0";
        for change in 0..3 {
            sql(&pool, "UPDATE job SET put_backs = 7, due_at = now()").await;
            get(connection, 1, &[]).await;
            match change {
                0 => drop(fail(connection, id(1), "n/1", WHY, 0).await),
                1 => drop(put_back_unusable(connection, id(1), "n/1", WHY).await),
                _ => drop(set_retries(connection, id(1), 2).await),
            }
            let is_reset = field(&pool, id(1), reset).await;
            assert_eq!(is_reset.as_deref(), Some("true"), "{change}");
        }
    })
    .await;
}

/// Another node changes the job after the statement has begun and before it locks the
/// row. The pause is an advisory lock in the second check.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn acquiring_checks_again_what_others_have_just_changed() {
    let paused = ACQUIRE.replace(
        "AND retries > 0, false)",
        "AND retries > 0 AND pg_advisory_xact_lock_shared(hashtext(current_schema())) IS NOT NULL,
             false)",
    );
    assert_ne!(paused, ACQUIRE);
    with_jobs(async |pool| {
        for (change, acquired) in [
            ("SET lock_owner = 'x', lock_expires_at = now() + interval '1 hour'", 0),
            ("SET due_at = now() + interval '1 hour'", 0),
            ("SET retries = 0", 0),
            ("SET suspended = true", 0),
            ("SET lost_leases = 1", 0),
            // It has been put back meanwhile, at the same place.
            ("SET put_backs = 1", 1),
        ] {
            sql(&pool, "TRUNCATE job").await;
            add(&pool, &[(1, 10, 100)]).await;
            let mut other = pool.acquire().await.expect("a connection");
            let mut other = begin(&mut other).await.expect("a transaction");
            sqlx::raw_sql("SELECT pg_advisory_xact_lock(hashtext(current_schema()))")
                .execute(&mut *other)
                .await
                .expect("the lock");
            let acquiring = tokio::spawn({
                let (pool, paused) = (pool.clone(), paused.clone());
                async move {
                    let none: Vec<Uuid> = Vec::new();
                    let rows = sqlx::query(AssertSqlSafe(paused))
                        .bind("n/1")
                        .bind(60_000_i64)
                        .bind(9_i64)
                        .bind(TERMS.kinds)
                        .bind(TERMS.format)
                        .bind(jiff_sqlx::Timestamp::from(jiff::Timestamp::UNIX_EPOCH))
                        .bind(Uuid::nil())
                        .bind(&none)
                        .bind(&none)
                        .bind(Vec::<i64>::new())
                        .bind(Vec::<i64>::new())
                        .bind(i32::MAX)
                        .bind(jiff_sqlx::Timestamp::from(jiff::Timestamp::UNIX_EPOCH))
                        .bind(Uuid::nil())
                        .bind(0_i64)
                        .fetch_all(&pool)
                        .await;
                    let rows = rows.expect("an answer");
                    rows.iter()
                        .filter(|row| row.get::<Option<Uuid>, _>("id").is_some())
                        .count()
                }
            });
            let waits = "SELECT count(*) FROM pg_locks WHERE NOT granted
                AND locktype = 'advisory' AND objid::bigint = hashtext(current_schema())::bigint & 4294967295";
            while sqlx::query_scalar::<_, i64>(waits)
                .fetch_one(&pool)
                .await
                .expect("a number")
                == 0
            {
                assert!(!acquiring.is_finished(), "it has not paused");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            sql(&pool, &format!("UPDATE job {change}")).await;
            other.commit().await.expect("free");
            assert_eq!(acquiring.await.expect("an answer"), acquired, "{change}");
        }
    })
    .await;
}

/// The answer to acquiring them was lost, so nobody runs them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn leases_that_nobody_has_heard_of_end_without_a_trace() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100), (2, 11, 100), (3, 12, 100)]).await;
        let mut connection = pool.acquire().await.expect("a connection");
        let connection = &mut *connection;
        for token in ["n/1", "n/2"] {
            let terms = Terms { token, ..TERMS };
            let found = acquire(connection, terms, 1, Taken::default(), Cursor::default()).await;
            assert_eq!(found.expect("jobs").jobs.len(), 1);
        }
        let tokens = ["n/1".to_owned(), "n/9".to_owned()];
        assert_eq!(release(connection, &tokens).await.expect("no error"), 1);
        assert_eq!(numbers(&get(connection, 9, &[]).await), [1, 3]);
        let state = "lost_leases || ' ' || put_backs || ' ' || retries";
        assert_eq!(field(&pool, id(1), state).await.as_deref(), Some("0 0 3"));
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn many_leases_that_have_expired_end_in_parts() {
    with_jobs(async |pool| {
        add_many(&pool, 250, 100).await;
        sql(
            &pool,
            "UPDATE job SET lock_owner = 'x', lock_expires_at = now() - interval '1 s'",
        )
        .await;
        let mut connection = pool.acquire().await.expect("a connection");
        for expected in [RECLAIMED_AT_ONCE, RECLAIMED_AT_ONCE, 50, 0] {
            let found = reclaim(&mut connection, TERMS.kinds, 1, "lost").await;
            let found = found.expect("no error");
            assert_eq!(found.len(), expected);
            assert!(found.iter().all(|job| job.definition == Some(id(100))));
        }
        let once: i64 = sqlx::query_scalar("SELECT count(*) FROM job WHERE lost_leases = 1")
            .fetch_one(&pool)
            .await
            .expect("a number");
        assert_eq!(once, 250);
    })
    .await;
}

/// The first lease is lost next to other jobs, three more alone.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_that_has_lost_four_leases_is_stopped() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100), (2, 11, 100)]).await;
        sql(&pool, "UPDATE job SET kind = 'batch', lock_expires_at = now() WHERE id = '00000000-0000-0000-0000-000000000002'").await;
        let mut connection = pool.acquire().await.expect("a connection");
        let connection = &mut *connection;
        get(connection, 1, &[]).await;
        let none = reclaim(connection, TERMS.kinds, 1, "lost").await;
        assert!(none.expect("no error").is_empty(), "it has a lease, and the other is unknown");
        for lost in 1..=4 {
            sql(&pool, "UPDATE job SET lock_expires_at = now() WHERE kind = 'async'").await;
            let found = reclaim(connection, TERMS.kinds, 1, "lost").await;
            let found = found.expect("no error");
            assert_eq!(found.len(), 1);
            assert_eq!((found[0].id, found[0].stopped), (id(1), lost == 4));
            assert!(get(connection, 1, &[]).await.jobs.is_empty(), "it runs alone");
            let suspect = acquire_suspect(connection, TERMS, false).await.expect("no error");
            assert_eq!(suspect.is_some(), lost < 4);
        }
        let state = "retries || ' ' || error_code || ' ' || last_error";
        let expected = format!("0 {LEASE_LOST} lost");
        assert_eq!(field(&pool, id(1), state).await, Some(expected));

        // It can be started again, next to others.
        set_retries(connection, id(1), 1).await.expect("an answer");
        assert_eq!(numbers(&get(connection, 1, &[]).await), [1]);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_that_no_node_can_run_waits_longer_and_stops_after_a_day() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100)]).await;
        let mut connection = pool.acquire().await.expect("a connection");
        let connection = &mut *connection;
        let pause = "round(extract(epoch FROM due_at - now()))::int";
        for (since, expected, left) in [
            ("NULL", "1", 3),
            ("now() - interval '20 s'", "20", 3),
            ("now() - interval '1 hour'", "60", 3),
            ("now() - interval '25 hours'", "60", 0),
        ] {
            sql(
                &pool,
                &format!("UPDATE job SET due_at = now(), unusable_since = {since}"),
            )
            .await;
            assert_eq!(numbers(&get(connection, 1, &[]).await), [1]);
            let retries = put_back_unusable(connection, id(1), "n/1", WHY).await;
            assert_eq!(retries.expect("no error"), Some(left));
            assert_eq!(field(&pool, id(1), pause).await.as_deref(), Some(expected));
        }
        set_retries(connection, id(1), 1).await.expect("an answer");
        assert_eq!(field(&pool, id(1), "unusable_since").await, None);
    })
    .await;
}

/// The types of the parameters of [`ACQUIRE`].
const ACQUIRE_TYPES: &str = "text, bigint, bigint, text[], smallint, timestamptz, uuid, uuid[],
    uuid[], bigint[], bigint[], integer, timestamptz, uuid, bigint";

/// The numbers that a plan has after this label.
fn counts(plan: &str, label: &str) -> Vec<f64> {
    let after = plan.split(label).skip(1);
    let number = |text: &str| {
        let end = text.find([' ', ')', '\n']).unwrap_or(text.len());
        text[..end].parse().expect("a number")
    };
    after.map(number).collect()
}

/// 40,000 jobs that cannot run now are in front of 1,000 that can. The generic plan of
/// each statement reads none of the former, and only a window of the latter.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn jobs_that_cannot_run_are_not_read() {
    with_jobs(async |pool| {
        sql(
            &pool,
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 due_at, lock_expires_at, retries, suspended, lost_leases)
             SELECT gen_random_uuid(), 'async', gen_random_uuid(),
                 ('00000000-0000-0000-0000-' || lpad((n % 5)::text, 12, '0'))::uuid, 1,
                 CASE WHEN n <= 10000 THEN now() + n * interval '1 minute'
                      WHEN n <= 40000 THEN now() - interval '1 day' ELSE now() END,
                 CASE WHEN n > 10000 AND n <= 20000 THEN now() + n * interval '1 minute'
                      WHEN n > 40990 THEN now() END,
                 CASE WHEN n > 20000 AND n <= 30000 THEN 0 ELSE 3 END,
                 n > 30000 AND n <= 40000,
                 CASE WHEN n > 40980 AND n <= 40990 THEN 1 ELSE 0 END
             FROM generate_series(1, 41000) n",
        )
        .await;
        for analyzed in [false, true] {
            if analyzed {
                sql(&pool, "ANALYZE job").await;
            }
            let mut connection = pool.acquire().await.expect("a connection");
            let mut transaction = begin(&mut connection).await.expect("a transaction");
            // As the engine does before its statements.
            limit_statements(&mut transaction, Duration::from_secs(60))
                .await
                .expect("limited");
            for (types, statement, values, indexes) in [
                (
                    ACQUIRE_TYPES,
                    ACQUIRE,
                    "'t', 60000, 8, '{async}', 1, '1970-01-01', \
                     '00000000-0000-0000-0000-000000000000', '{}', \
                     '{00000000-0000-0000-0000-000000000001}', '{3}', '{7}', 2147483647, \
                     '1970-01-01', '00000000-0000-0000-0000-000000000000', 9",
                    // Dead rows of the first transaction count, too.
                    &[
                        ("job_priority", 200),
                        ("job_due", 200),
                        ("job_suspect", 25),
                        ("job_pkey", 8),
                    ][..],
                ),
                (
                    "text, bigint, text[], smallint, boolean",
                    ACQUIRE_SUSPECT,
                    "'t', 60000, '{async}', 1, false",
                    &[("job_suspect", 25), ("job_pkey", 1)],
                ),
                (
                    "text[], smallint, text, text",
                    RECLAIM,
                    "'{async}', 1, 'c', 'm'",
                    &[("job_lease", 100), ("job_pkey", 100)],
                ),
                (
                    "text[]",
                    RELEASE,
                    "'{none}'",
                    // All leases, which are at most as many as jobs run at once.
                    &[("job_lease", 10_100)],
                ),
            ] {
                let prepare = format!("PREPARE s ({types}) AS {statement}");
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
                sqlx::raw_sql("DEALLOCATE s")
                    .execute(&mut *transaction)
                    .await
                    .expect("forgotten");
                let text = plan.join("\n");
                assert!(!text.contains("Seq Scan"), "{text}");
                for (index, most) in indexes {
                    let lines = plan.iter().filter(|line| line.contains(index));
                    let rows: Vec<_> = lines.flat_map(|line| counts(line, "rows=")).collect();
                    assert!(!rows.is_empty(), "{index}: {text}");
                    let most = f64::from(*most);
                    assert!(rows.iter().all(|rows| *rows <= most), "{index}: {text}");
                }
                let removed = counts(&text, "Rows Removed by Filter: ");
                if statement == RELEASE {
                    continue;
                }
                // Only the row for the definition that the node knows, and the job that has
                // waited longest.
                assert!(removed.iter().sum::<f64>() <= 2.0, "{text}");
            }
            transaction.rollback().await.expect("free");
        }
    })
    .await;
}

/// A connection keeps its plans while the table grows. They still read only a few rows.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn plans_for_a_small_table_do_not_read_a_large_one() {
    /// Jobs that are due. A tenth have a lease that has expired, and another tenth have
    /// lost `lost` leases.
    fn more(count: u32, lost: u32) -> String {
        format!(
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 due_at, lost_leases, lock_expires_at, priority)
             SELECT gen_random_uuid(), 'async', gen_random_uuid(), gen_random_uuid(), 1,
                 now() + interval '1 hour' * CASE WHEN n % 10 = 2 THEN 1 ELSE -1 END,
                 CASE WHEN n % 10 = 0 THEN {lost} ELSE 0 END,
                 CASE WHEN n % 10 = 1 THEN now() - interval '1 minute' END,
                 CASE WHEN n % 10 = 2 THEN 100 + n % 900 ELSE n % 100 END
             FROM generate_series(1, {count}) n"
        )
    }
    // In front of the jobs are 90 priorities that have only jobs of the future.
    let acquire = |since_oldest| {
        format!(
            "'t', 60000, 8, '{{async}}', 1, '1970-01-01', '00000000-0000-0000-0000-000000000000',
             '{{}}', '{{}}', '{{}}', '{{}}', 2147483647, '1970-01-01',
             '00000000-0000-0000-0000-000000000000', {since_oldest}"
        )
    };
    let (acquire, acquire_oldest) = (acquire(0), acquire(9));
    let statements = [
        (ACQUIRE_TYPES, ACQUIRE, acquire.as_str()),
        (ACQUIRE_TYPES, ACQUIRE, acquire_oldest.as_str()),
        (
            "text, bigint, text[], smallint, boolean",
            ACQUIRE_SUSPECT,
            "'t', 60000, '{async}', 1, false",
        ),
        (
            "text[], smallint, text, text",
            RECLAIM,
            "'{async}', 1, 'c', 'm'",
        ),
        ("text[]", RELEASE, "'{none}'"),
        (
            "uuid, integer",
            SET_RETRIES,
            "'00000000-0000-0000-0000-000000000000', 1",
        ),
    ]
    .map(|(types, statement, values)| Prepared {
        types,
        statement,
        values: values.to_owned(),
    });
    // Buffers, and rows from indexes or thrown away.
    let limits = [
        (1_500.0, 800.0),
        (2_000.0, 1_200.0),
        (400.0, 250.0),
        (2_000.0, 500.0),
        (1_000.0, 4_200.0),
        (20.0, 3.0),
    ];
    // A table is small after all jobs are done, too.
    let sizes = [0, 1, 2, 5, 20, 50, 100, 1_000].map(|before| (before, 1));
    let mut all = Vec::new();
    // Without a suspect, nothing ends the search for one early.
    for (before, lost) in sizes.into_iter().chain([(0, 0), (1, 0)]) {
        for is_vacuumed in [true, false] {
            all.push(Small {
                name: format!("{before}, {lost} lost, vacuumed: {is_vacuumed}"),
                rows: more(before, lost),
                large: more(40_000, lost),
                is_vacuumed,
            });
        }
    }
    let mut wrong = Vec::new();
    with_jobs(async |pool| {
        for (small, found) in with_old_plans(&pool, &statements, &["job"], &all).await {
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

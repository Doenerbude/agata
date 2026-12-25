//! The statements for jobs (ADR-0066).

mod common;

use agata_store_pg::job::{
    ACQUIRE, ACQUIRE_SUSPECT, Cursor, Failure, Found, LEASE_LOST, RECLAIM, SetRetries, Terms,
    acquire, acquire_suspect, fail, hold, put_back, put_back_unusable, reclaim, set_retries,
};
use agata_store_pg::{Pool, begin, connect, migrate};
use common::with_schema;
use sqlx::{AssertSqlSafe, PgConnection};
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
    let found = acquire(connection, TERMS, limit, busy, Cursor::default()).await;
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

        let suspect = acquire_suspect(&mut connection, TERMS)
            .await
            .expect("a job");
        assert_eq!(suspect.expect("a suspect").id, id(6));
        let none = acquire_suspect(&mut connection, TERMS)
            .await
            .expect("no error");
        assert!(none.is_none());
        assert!(!get(&mut connection, 9, &[]).await.suspects);
    })
    .await;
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
            let found = acquire(&mut connection, TERMS, 2, &[id(10)], cursor).await;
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
        assert_eq!(looks, 6);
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
        assert!(!put_back(connection, job, "n/2", 0).await.expect("no error"));
        let none = put_back_unusable(connection, job, "n/2", WHY).await;
        assert_eq!(none.expect("no error"), None);

        // Without an attempt, and at the same place.
        assert!(put_back(connection, job, "n/1", 0).await.expect("no error"));
        assert_eq!(numbers(&get(connection, 1, &[]).await), [1]);
        assert!(
            put_back(connection, job, "n/1", 60_000)
                .await
                .expect("no error")
        );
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
            let suspect = acquire_suspect(connection, TERMS).await.expect("no error");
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
            for (types, statement, values, indexes) in [
                (
                    "text, bigint, bigint, text[], smallint, timestamptz, uuid, uuid[]",
                    ACQUIRE,
                    "'t', 60000, 8, '{async}', 1, '1970-01-01', \
                     '00000000-0000-0000-0000-000000000000', '{}'",
                    // Dead rows of the first transaction count, too.
                    &[("job_due", 200), ("job_suspect", 25), ("job_pkey", 1)][..],
                ),
                (
                    "text, bigint, text[], smallint",
                    ACQUIRE_SUSPECT,
                    "'t', 60000, '{async}', 1",
                    &[("job_suspect", 25), ("job_pkey", 1)],
                ),
                (
                    "text[], smallint, text, text",
                    RECLAIM,
                    "'{async}', 1, 'c', 'm'",
                    &[("job_lease", 100), ("job_pkey", 1)],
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
                for (index, most) in indexes {
                    let lines = plan.iter().filter(|line| line.contains(index));
                    let rows: Vec<_> = lines.flat_map(|line| counts(line, "rows=")).collect();
                    assert!(!rows.is_empty(), "{index}: {text}");
                    let most = f64::from(*most);
                    assert!(rows.iter().all(|rows| *rows <= most), "{index}: {text}");
                }
                let removed = counts(&text, "Rows Removed by Filter: ");
                assert_eq!(removed.iter().sum::<f64>(), 0.0, "{text}");
            }
            transaction.rollback().await.expect("free");
        }
    })
    .await;
}

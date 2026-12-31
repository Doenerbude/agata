//! The statements for jobs (ADR-0066).

mod common;

use std::time::Duration;

use agata_store_pg::external_task::limit_statements;
use agata_store_pg::job::{
    ACQUIRE, ACQUIRE_SUSPECT, Cursor, EVERY, Failure, Found, LEASE_LOST, OFTEN, RECLAIM,
    RECLAIMED_AT_ONCE, RELEASE, SET_RETRIES, SetRetries, Taken, Terms, Turns, acquire,
    acquire_suspect, fail, give_back, hold, put_back, put_back_unusable, reclaim, release,
};
use agata_store_pg::{Pool, begin, connect, migrate, schedule};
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

async fn set_retries(
    connection: &mut PgConnection,
    job: Uuid,
    retries: i32,
) -> Result<SetRetries, sqlx::Error> {
    let kinds = &["async", "timer"];
    agata_store_pg::job::set_retries(connection, job, retries, kinds, 1).await
}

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

/// Sets the priority of jobs from `(number, priority)`.
async fn prioritize(pool: &Pool, jobs: &[(u32, i32)]) {
    for (number, priority) in jobs {
        let job = id(*number);
        sql(
            pool,
            &format!("UPDATE job SET priority = {priority} WHERE id = '{job}'"),
        )
        .await;
    }
}

/// Adds this many jobs with a priority, each of another instance and all due for an hour,
/// so later than those of [`add`].
async fn add_with_priority(pool: &Pool, count: u32, priority: &str) {
    sql(
        pool,
        &format!(
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 due_at, priority)
             SELECT gen_random_uuid(), 'async', gen_random_uuid(), '{}', 1,
                 now() - interval '1 hour' + n * interval '1 millisecond', {priority}
             FROM generate_series(1, {count}) n",
            id(900)
        ),
    )
    .await;
}

/// JOB-6: a higher priority goes first in all definitions, and only equals take turns.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_higher_priority_goes_first_and_equals_take_turns() {
    with_jobs(async |pool| {
        for (limit, expected) in [
            (1, &[6][..]),
            // The oldest of definition 100, then the turn of 200.
            (2, &[2, 6]),
            (3, &[2, 5, 6]),
            (4, &[2, 3, 5, 6]),
            (5, &[2, 3, 4, 5, 6]),
            (9, &[1, 2, 3, 4, 5, 6]),
        ] {
            sql(&pool, "TRUNCATE job").await;
            let jobs = [
                (1, 10, 100),
                (2, 11, 100),
                (3, 12, 100),
                (4, 13, 100),
                (5, 20, 200),
                (6, 30, 300),
            ];
            add(&pool, &jobs).await;
            let priorities = [(1, -1), (2, 5), (3, 5), (4, 5), (5, 5), (6, i32::MAX)];
            prioritize(&pool, &priorities).await;
            let mut connection = pool.acquire().await.expect("a connection");
            let found = get(&mut connection, limit, &[]).await;
            assert_eq!(numbers(&found), expected, "{limit}");
            assert_eq!(found.is_more, limit < 6);
        }
    })
    .await;
}

/// The oldest job of the instance has a low priority, and a later one a high one.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_goes_on_with_its_job_of_the_highest_priority() {
    for (since_oldest, expected) in [(0, [2, 3]), (9, [1, 3])] {
        with_jobs(async |pool| {
            add(&pool, &[(1, 10, 100), (2, 10, 100), (3, 11, 100)]).await;
            prioritize(&pool, &[(2, 9), (3, 5)]).await;
            let mut connection = pool.acquire().await.expect("a connection");
            let taken = Taken {
                since_oldest,
                ..Taken::default()
            };
            let found = acquire(&mut connection, TERMS, 8, taken, Cursor::default()).await;
            assert_eq!(
                numbers(&found.expect("jobs")),
                expected,
                "one of each instance"
            );
        })
        .await;
    }
}

/// ADR-0075 point 3, with one place and with many.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_tenth_job_is_the_one_that_has_waited_longest() {
    for limit in [1, 3, 8, 10, 25] {
        with_jobs(async |pool| {
            let old: Vec<_> = (1..=5).map(|n| (n, n + 10, 100)).collect();
            add(&pool, &old).await;
            add_with_priority(&pool, 300, "10 + n % 3").await;
            let mut connection = pool.acquire().await.expect("a connection");
            let mut taken = Taken::default();
            let mut cursor = Cursor::default();
            let (mut all, mut of_old) = (0, Vec::new());
            while of_old.len() < 5 {
                let found = acquire(&mut connection, TERMS, limit, taken, cursor).await;
                let found = found.expect("jobs");
                assert_eq!(found.jobs.len() as i64, limit);
                all += limit;
                let mut new = numbers(&found);
                new.retain(|number| *number <= 5);
                of_old.extend(new);
                assert_eq!(of_old.len() as i64, all / EVERY, "{limit}: after {all}");
                assert_eq!(found.since_oldest, all % EVERY, "{limit}: after {all}");
                taken.since_oldest = found.since_oldest;
                cursor = found.cursor;
                // The load does not end.
                add_with_priority(&pool, limit as u32, "20").await;
            }
            assert_eq!(of_old, [1, 2, 3, 4, 5], "{limit}");
        })
        .await;
    }
}

/// The node keeps its count if others are faster, and does not save up turns.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_turn_of_the_oldest_job_is_not_lost() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100)]).await;
        add_with_priority(&pool, 2, "5").await;
        let mut connection = pool.acquire().await.expect("a connection");
        let taken = Taken {
            since_oldest: 9,
            ..Taken::default()
        };
        // Another transaction has locked it.
        let mut other = pool.acquire().await.expect("a connection");
        let mut other = begin(&mut other).await.expect("a transaction");
        assert_eq!(
            hold(&mut other, id(1), "x")
                .await
                .expect("a row")
                .map(|job| job.is_leased),
            Some(false)
        );
        let found = acquire(&mut connection, TERMS, 1, taken, Cursor::default()).await;
        let found = found.expect("jobs");
        assert_ne!(numbers(&found), [1]);
        assert_eq!(found.since_oldest, 9);
        other.rollback().await.expect("free");
        let found = acquire(&mut connection, TERMS, 1, taken, found.cursor).await;
        let found = found.expect("jobs");
        assert_eq!((numbers(&found), found.since_oldest), (vec![1], 0));
        // Without a job, nothing changes.
        get(&mut connection, 9, &[]).await;
        let found = acquire(&mut connection, TERMS, 1, taken, found.cursor).await;
        assert_eq!(found.expect("no job").since_oldest, 9);
    })
    .await;
}

/// The jobs that have waited longest cannot run here. Behind them, one is found.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn old_jobs_that_cannot_run_do_not_hide_the_next_one() {
    with_jobs(async |pool| {
        add_many(&pool, 1_000, 100).await;
        sql(&pool, "UPDATE job SET compiled_format = 2").await;
        add(&pool, &[(80_000, 10, 100)]).await;
        add_with_priority(&pool, 500, "5").await;
        let mut connection = pool.acquire().await.expect("a connection");
        let mut taken = Taken {
            since_oldest: 9,
            ..Taken::default()
        };
        let mut cursor = Cursor::default();
        for look in 1.. {
            let found = acquire(&mut connection, TERMS, 1, taken, cursor).await;
            let found = found.expect("jobs");
            assert_eq!(found.jobs.len(), 1);
            if numbers(&found) == [80_000] {
                break;
            }
            assert!(look < 5, "each look goes on behind the last one");
            cursor = found.cursor;
            // Looks between two turns keep the place.
            taken.since_oldest = 0;
            let found = acquire(&mut connection, TERMS, 1, taken, cursor).await;
            assert_eq!(found.expect("jobs").cursor.oldest, cursor.oldest);
            taken.since_oldest = 9;
        }
    })
    .await;
}

/// Of each priority, jobs of the future come behind those that are due, but in front of
/// all lower priorities.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn future_jobs_of_high_priorities_do_not_hide_due_ones() {
    for (priorities, most) in [(1, 1), (150, 1), (1_000, 1)] {
        with_jobs(async |pool| {
            add_with_priority(&pool, 5_000, &format!("10 + n % {priorities}")).await;
            sql(&pool, "UPDATE job SET due_at = now() + interval '1 hour'").await;
            add(&pool, &[(1, 10, 100), (2, 11, 100)]).await;
            prioritize(&pool, &[(2, 1)]).await;
            let mut connection = pool.acquire().await.expect("a connection");
            let mut cursor = Cursor::default();
            for look in 1.. {
                let found = acquire(&mut connection, TERMS, 1, Taken::default(), cursor).await;
                let found = found.expect("jobs");
                if !found.jobs.is_empty() {
                    assert_eq!(numbers(&found), [2]);
                    break;
                }
                assert!(found.is_more && found.cursor.is_inside());
                assert!(look < most, "{priorities}");
                cursor = found.cursor;
            }
        })
        .await;
    }
}

/// If a look comes through none of the priorities in front, it takes the oldest jobs, by
/// priority. If it has read all that are due, there is nothing to look for.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_look_that_finds_no_priority_takes_the_oldest_jobs() {
    for (due, is_all) in [(5, true), (500, false)] {
        with_jobs(async |pool| {
            add_with_priority(&pool, 1_000, "10 + n").await;
            sql(&pool, "UPDATE job SET due_at = now() + interval '1 hour'").await;
            add_numbered(&pool, 1, due, "0", 2).await;
            prioritize(&pool, &[(5, 1), (4, 1)]).await;
            let mut node = Looks::new(&pool);
            let found = node.next(3).await;
            assert_eq!(numbers(&found), [1, 4, 5]);
            assert_eq!((found.is_all, found.is_more), (is_all, true));
            assert_eq!(found.cursor.is_inside(), !is_all);
            let found = node.next(3).await;
            assert_eq!(
                numbers(&found),
                if is_all { vec![2, 3] } else { vec![2, 3, 6] }
            );
            assert_eq!(found.is_more, !is_all);
        })
        .await;
    }
}

/// Adds jobs with the numbers from `first` on, each of another instance. They have been
/// due for `hours`, a lower number a bit longer.
async fn add_numbered(pool: &Pool, first: u32, count: u32, priority: &str, hours: u32) {
    sql(
        pool,
        &format!(
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 due_at, priority)
             SELECT lpad(to_hex({first} + n), 32, '0')::uuid, 'async', gen_random_uuid(), '{}', 1,
                 now() - {hours} * interval '1 hour' + n * interval '1 millisecond', {priority}
             FROM generate_series(0, {count} - 1) n",
            id(900)
        ),
    )
    .await;
}

/// A node that looks again and again.
struct Looks {
    pool: Pool,
    busy: Vec<Uuid>,
    since_oldest: i64,
    cursor: Cursor,
}

impl Looks {
    fn new(pool: &Pool) -> Self {
        Self {
            pool: pool.clone(),
            busy: Vec::new(),
            since_oldest: 0,
            cursor: Cursor::default(),
        }
    }

    async fn next(&mut self, limit: i64) -> Found {
        let mut connection = self.pool.acquire().await.expect("a connection");
        let taken = Taken {
            instances: &self.busy,
            since_oldest: self.since_oldest,
            ..Taken::default()
        };
        let found = acquire(&mut connection, TERMS, limit, taken, self.cursor).await;
        let found = found.expect("jobs");
        self.cursor = found.cursor;
        self.since_oldest = found.since_oldest;
        found
    }
}

/// What is in front of the jobs: priorities that have only jobs of the future, or more
/// jobs of one busy instance than a window has. The jobs behind it still run in order,
/// for as long as there are some.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn behind_jobs_that_cannot_run_the_others_keep_their_order() {
    for is_future in [true, false] {
        for limit in [1, 3] {
            with_jobs(async |pool| {
                let mut node = Looks::new(&pool);
                if is_future {
                    add_with_priority(&pool, 120, "100 + n").await;
                    sql(&pool, "UPDATE job SET due_at = now() + interval '1 hour'").await;
                } else {
                    add_with_priority(&pool, 300, "100").await;
                    let one = format!("UPDATE job SET process_instance_id = '{}'", id(10));
                    sql(&pool, &one).await;
                    node.busy.push(id(10));
                }
                add_numbered(&pool, 1, 1_000, "0", 3).await;
                add_numbered(&pool, 10_001, 1_000, "50", 2).await;
                let (mut all, mut low) = (0, Vec::new());
                for _ in 0..40 {
                    let found = node.next(limit).await;
                    assert_eq!(found.jobs.len() as i64, limit);
                    all += limit;
                    low.extend(numbers(&found).into_iter().filter(|n| *n <= 1_000));
                    let turns = u128::try_from(all / EVERY).expect("a count");
                    let expected: Vec<_> = (1..=turns).collect();
                    assert_eq!(low, expected, "{is_future}, {limit}: after {all}");
                }
            })
            .await;
        }
    }
}

/// While a node looks for more definitions among many jobs of one priority, and also at
/// the end of them, no lower priority overtakes them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_look_for_other_definitions_does_not_leave_out_jobs() {
    for blocked in [0, 300] {
        with_jobs(async |pool| {
            add_numbered(&pool, 50_000, blocked, "100", 3).await;
            sql(&pool, "UPDATE job SET compiled_format = 2").await;
            add_numbered(&pool, 1, 2_000, "5", 2).await;
            add_numbered(&pool, 10_001, 500, "0", 4).await;
            // The last one of this priority is of a definition that the node does not know.
            let other = format!("UPDATE job SET definition_id = '{}'", id(200));
            sql(&pool, &format!("{other} WHERE id = '{}'", id(2_000))).await;
            let had = [turns(900, 3, 1)];
            let mut node = Looks::new(&pool);
            let (mut all, mut found_at) = (0, None);
            while all < 2_000 {
                let mut connection = pool.acquire().await.expect("a connection");
                let taken = Taken {
                    turns: &had,
                    ..Taken::default()
                };
                let found = acquire(&mut connection, TERMS, 7, taken, node.cursor).await;
                let found = found.expect("jobs");
                node.cursor = found.cursor;
                let numbers = numbers(&found);
                let low = numbers.iter().filter(|n| **n > 10_000).count();
                assert!(low == 0 || all + 7 > 2_000, "{blocked}: after {all}");
                if numbers.contains(&2_000) {
                    found_at.get_or_insert(all / 7);
                }
                all += numbers.len();
            }
            let found_at = found_at.expect("the other definition");
            assert!(found_at <= 24, "{blocked}: {found_at}");
        })
        .await;
    }
}

/// The same for the turns of the job that has waited longest.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn behind_old_jobs_that_cannot_run_the_others_keep_their_order() {
    with_jobs(async |pool| {
        add_numbered(&pool, 50_000, 300, "0", 4).await;
        sql(&pool, "UPDATE job SET compiled_format = 2").await;
        add_numbered(&pool, 1, 1_000, "0", 3).await;
        add_with_priority(&pool, 1_000, "5").await;
        let mut node = Looks::new(&pool);
        for expected in 1..=30 {
            node.since_oldest = 9;
            assert_eq!(numbers(&node.next(1).await), [expected]);
        }
        // One in front of them can run now.
        let change = format!(
            "UPDATE job SET compiled_format = 1 WHERE id = '{}'",
            id(50_250)
        );
        sql(&pool, &change).await;
        let mut found = Vec::new();
        for _ in 0..6 {
            node.since_oldest = 9;
            found.extend(numbers(&node.next(1).await));
        }
        assert!(found.contains(&50_250), "{found:?}");
    })
    .await;
}

/// Lower priorities have jobs all the time. A new job between priorities in front, which
/// a look does not read each time, does not wait for the end of them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn new_jobs_in_front_of_the_cursor_are_found_soon() {
    with_jobs(async |pool| {
        add_with_priority(&pool, 1_000, "100 + n").await;
        sql(&pool, "UPDATE job SET due_at = now() + interval '1 hour'").await;
        add_numbered(&pool, 1, 2_000, "50", 3).await;
        let mut node = Looks::new(&pool);
        for _ in 0..30 {
            node.since_oldest = 0;
            assert_eq!(node.next(1).await.jobs.len(), 1);
        }
        for (number, priority) in [(90_001, 2_000), (90_002, 600), (90_003, 101)] {
            add_numbered(&pool, number, 1, &priority.to_string(), 1).await;
            for look in 1.. {
                node.since_oldest = 0;
                if numbers(&node.next(1).await) == [u128::from(number)] {
                    break;
                }
                assert!(look < 24, "{priority}");
            }
        }
    })
    .await;
}

/// More than two windows of them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn many_jobs_that_are_due_since_ever_do_not_stop_a_node() {
    for since_oldest in [0, 9] {
        with_jobs(async |pool| {
            add_numbered(&pool, 1_000, 500, "0", 1).await;
            sql(&pool, "UPDATE job SET due_at = '-infinity'").await;
            let mut node = Looks::new(&pool);
            node.since_oldest = since_oldest;
            assert_eq!(node.next(3).await.jobs.len(), 3);
            // They cannot run, and one behind them can.
            sql(&pool, "UPDATE job SET compiled_format = 2").await;
            add(&pool, &[(1, 10, 100)]).await;
            let mut node = Looks::new(&pool);
            node.since_oldest = since_oldest;
            for look in 1.. {
                if numbers(&node.next(3).await) == [1] {
                    break;
                }
                assert!(look < 4);
            }
        })
        .await;
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn jobs_of_many_priorities_run_in_order() {
    with_jobs(async |pool| {
        // Between -500 and 499, in no order of their due times.
        add_with_priority(&pool, 1_000, "(n * 7) % 1000 - 500").await;
        let mut connection = pool.acquire().await.expect("a connection");
        let mut cursor = Cursor::default();
        for look in 0..20 {
            let found = acquire(&mut connection, TERMS, 9, Taken::default(), cursor).await;
            let found = found.expect("jobs");
            let jobs: Vec<_> = found.jobs.iter().map(|job| job.id).collect();
            let mut priorities: Vec<i32> =
                sqlx::query_scalar("SELECT priority FROM job WHERE id = ANY($1)")
                    .bind(jobs)
                    .fetch_all(&pool)
                    .await
                    .expect("numbers");
            priorities.sort_unstable();
            let highest = 499 - look * 9;
            assert_eq!(priorities, Vec::from_iter(highest - 8..=highest));
            cursor = found.cursor;
        }
    })
    .await;
}

/// Two nodes acquire at the same time until nothing is left.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_nodes_acquire_each_job_once_and_the_oldest_in_time() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100)]).await;
        add_with_priority(&pool, 600, "1 + n % 4").await;
        let node = |token: &'static str| {
            let pool = pool.clone();
            async move {
                let mut connection = pool.acquire().await.expect("a connection");
                let terms = Terms { token, ..TERMS };
                let (mut taken, mut cursor) = (Taken::default(), Cursor::default());
                let mut all = Vec::new();
                loop {
                    let found = acquire(&mut connection, terms, 2, taken, cursor).await;
                    let found = found.expect("jobs");
                    if found.jobs.is_empty() && !found.is_more {
                        return all;
                    }
                    all.extend(numbers(&found));
                    taken.since_oldest = found.since_oldest;
                    cursor = found.cursor;
                }
            }
        };
        let (one, other) = tokio::join!(node("n/1"), node("n/2"));
        let has_oldest = |jobs: &[u128]| jobs.iter().take(12).any(|job| *job == 1);
        assert!(has_oldest(&one) || has_oldest(&other));
        let mut all = [one, other].concat();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 601);
        let leased = "SELECT count(*) FROM job WHERE lock_owner IN ('n/1', 'n/2')";
        let leased: i64 = sqlx::query_scalar(leased)
            .fetch_one(&pool)
            .await
            .expect("a number");
        assert_eq!(leased, 601);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn suspects_run_in_the_order_of_their_priority_too() {
    with_jobs(async |pool| {
        let jobs: Vec<_> = (1..=4).map(|n| (n, n + 10, 100)).collect();
        add(&pool, &jobs).await;
        sql(&pool, "UPDATE job SET lost_leases = 1").await;
        prioritize(&pool, &[(1, -1), (3, 5), (4, 5)]).await;
        let mut connection = pool.acquire().await.expect("a connection");
        for (oldest, expected) in [(false, 3), (true, 1), (false, 4), (false, 2)] {
            let found = acquire_suspect(&mut connection, TERMS, oldest).await;
            let found = found.expect("no error").expect("a suspect");
            assert_eq!(found.id, id(expected));
        }
        let none = acquire_suspect(&mut connection, TERMS, true).await;
        assert!(none.expect("no error").is_none());
    })
    .await;
}

/// Values that no version writes neither stop the others nor keep the node busy.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn damaged_jobs_do_not_stop_others() {
    for (change, runs) in [
        ("priority = -2147483648", true),
        ("priority = 2147483647", true),
        ("due_at = '-infinity'", true),
        ("due_at = 'infinity'", false),
        ("lost_leases = -1", false),
        ("process_instance_id = NULL", false),
        ("compiled_format = NULL", false),
        ("definition_id = NULL", true),
    ] {
        for since_oldest in [0, 9] {
            with_jobs(async |pool| {
                add(&pool, &[(1, 10, 100), (2, 11, 100)]).await;
                sql(
                    &pool,
                    &format!("UPDATE job SET {change} WHERE id = '{}'", id(1)),
                )
                .await;
                let mut connection = pool.acquire().await.expect("a connection");
                let taken = Taken {
                    since_oldest,
                    ..Taken::default()
                };
                let found = acquire(&mut connection, TERMS, 9, taken, Cursor::default()).await;
                let found = found.unwrap_or_else(|error| panic!("{change}: {error}"));
                let expected = if runs { &[1, 2][..] } else { &[2] };
                assert_eq!(numbers(&found), expected, "{change}");
                assert!(!found.is_more, "{change}");
            })
            .await;
        }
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
                assert!(!found.cursor.is_inside(), "it begins again");
                break;
            }
            assert!(found.is_more);
            cursor = found.cursor;
        }
        assert!(looks <= 5, "each look reads two windows, some in front");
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
        let held = hold(&mut connection, id(1), "n/1").await;
        assert!(held.expect("an answer").is_none());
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
            hold(connection, job, "n/1")
                .await
                .expect("a row")
                .map(|job| job.is_leased),
            Some(true)
        );
        assert_eq!(
            hold(connection, job, "n/2")
                .await
                .expect("a row")
                .map(|job| job.is_leased),
            Some(false)
        );
        assert!(
            hold(connection, id(9), "n/1")
                .await
                .expect("no row")
                .is_none()
        );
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
                        .bind(i32::MAX)
                        .bind(jiff_sqlx::Timestamp::from(jiff::Timestamp::UNIX_EPOCH))
                        .bind(Uuid::nil())
                        .bind(true)
                        .bind(i32::MIN)
                        .bind(jiff_sqlx::Timestamp::from(jiff::Timestamp::UNIX_EPOCH))
                        .bind(Uuid::nil())
                        .bind(true)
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

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_that_has_lost_four_leases_is_stopped() {
    check_lost_leases("NULL").await;
}

/// Unlike the start of a process: here, the task goes on without its timer (ADR-0077
/// points 8 and 10).
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_cycle_of_a_boundary_event_is_stopped_too() {
    check_lost_leases("'R/PT1H'").await;
}

/// The first lease is lost next to other jobs, three more alone.
async fn check_lost_leases(repeat: &str) {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100), (2, 11, 100)]).await;
        sql(&pool, "UPDATE job SET kind = 'batch', lock_expires_at = now() WHERE id = '00000000-0000-0000-0000-000000000002'").await;
        sql(&pool, &format!("UPDATE job SET repeat = {repeat}, repeat_from = now()")).await;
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
    uuid[], bigint[], bigint[], integer, timestamptz, uuid, bigint, integer, timestamptz, uuid,
    boolean, integer, timestamptz, uuid, boolean";

/// The last parameters of a node that begins with the first job, by priority and by age.
const FROM_THE_START: &str = "2147483647, '4714-11-24 00:00:00+00 BC',
    '00000000-0000-0000-0000-000000000000', true, -2147483648, '4714-11-24 00:00:00+00 BC',
    '00000000-0000-0000-0000-000000000000', true";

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
        let acquire = format!(
            "'t', 60000, 8, '{{async}}', 1, '1970-01-01', \
                     '00000000-0000-0000-0000-000000000000', '{{}}', \
                     '{{00000000-0000-0000-0000-000000000001}}', '{{3}}', '{{7}}', 2147483647, \
                     '1970-01-01', '00000000-0000-0000-0000-000000000000', 9, {FROM_THE_START}"
        );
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
                    acquire.as_str(),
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
                // waited longest, in both kinds of windows. And the 8 new leases, when it
                // looks in both for jobs that are left.
                assert!(removed.iter().sum::<f64>() <= 19.0, "{text}");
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
             '00000000-0000-0000-0000-000000000000', {since_oldest}, {FROM_THE_START}"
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
            "uuid, integer, smallint, text[]",
            SET_RETRIES,
            "'00000000-0000-0000-0000-000000000000', 1, 1, '{async}'",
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

/// ADR-0077 point 11: new retries are for now, but a timer never fires before its time.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn new_retries_do_not_fire_a_timer_early() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100), (2, 11, 100), (3, 12, 100)]).await;
        // A timer of tomorrow, one that has failed and pauses, and a job without a time.
        sql(
            &pool,
            &format!(
                "UPDATE job SET kind = 'timer', due_at = now() + interval '1 day' WHERE id = '{0}';
                 UPDATE job SET planned_at = due_at WHERE id = '{0}';
                 UPDATE job SET kind = 'timer', planned_at = now() - interval '1 hour',
                     due_at = now() + interval '1 hour', retries = 0 WHERE id = '{1}';
                 UPDATE job SET due_at = now() + interval '1 hour' WHERE id = '{2}';",
                id(1),
                id(2),
                id(3)
            ),
        )
        .await;
        let mut connection = pool.acquire().await.expect("a connection");
        for (number, due) in [
            (1, "due_at = planned_at"),
            (2, "due_at <= now()"),
            (3, "due_at <= now()"),
        ] {
            let set = set_retries(&mut connection, id(number), 7).await;
            assert_eq!(set.expect("set"), SetRetries::Done(Some(id(number + 9))));
            let is = |expression| field(&pool, id(number), expression);
            assert_eq!(is(due).await.as_deref(), Some("true"), "{number}");
            assert_eq!(is("retries").await.as_deref(), Some("7"));
        }
        let terms = Terms {
            kinds: &["async", "timer"],
            ..TERMS
        };
        let taken = Taken::default();
        let found = acquire(&mut connection, terms, 9, taken, Cursor::default()).await;
        let found = found.expect("jobs");
        assert_eq!(numbers(&found), [2, 3]);
        let kind = |n| {
            &found
                .jobs
                .iter()
                .find(|job| job.id == id(n))
                .expect("it")
                .kind
        };
        assert_eq!((kind(2).as_str(), kind(3).as_str()), ("timer", "async"));
        // The node can sleep until the timer.
        let next = found.next_ms.expect("a timer");
        assert!((86_000_000..=86_400_000).contains(&next), "{next}");
    })
    .await;
}

/// ADR-0084 point 4, also for a kind that this version does not know.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_of_a_later_version_is_left_alone() {
    with_jobs(async |pool| {
        add(&pool, &[(1, 10, 100), (2, 11, 100)]).await;
        let change = format!(
            "UPDATE job SET compiled_format = 2 WHERE id = '{}';
             UPDATE job SET kind = 'later' WHERE id = '{}'",
            id(1),
            id(2)
        );
        sql(&pool, &change).await;
        let mut connection = pool.acquire().await.expect("a connection");
        assert!(get(&mut connection, 9, &[]).await.jobs.is_empty());
        for number in [1, 2] {
            let set = set_retries(&mut connection, id(number), 7).await;
            assert_eq!(set.expect("an answer"), SetRetries::TooNew);
            let retries = field(&pool, id(number), "retries").await;
            assert_eq!(retries.as_deref(), Some("3"));
        }
    })
    .await;
}

/// ADR-0077 point 14: 100,000 timers of the future with 25 priorities are no work for a
/// node that looks for due jobs, whether its plan is from an empty table or not.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn many_timers_of_the_future_are_not_read() {
    let timers = "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
             due_at, planned_at, priority)
         SELECT gen_random_uuid(), 'timer', gen_random_uuid(), gen_random_uuid(), 1,
             now() + interval '1 hour' + n * interval '1 second',
             now() + interval '1 hour' + n * interval '1 second', n % 25
         FROM generate_series(1, 100000) n;
         INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
             due_at, priority)
         SELECT gen_random_uuid(), 'async', gen_random_uuid(), gen_random_uuid(), 1,
             now() - interval '1 minute', n % 25
         FROM generate_series(1, 50) n";
    let values = |since_oldest| {
        format!(
            "'t', 60000, 8, '{{async,timer}}', 1, '1970-01-01',
             '00000000-0000-0000-0000-000000000000', '{{}}', '{{}}', '{{}}', '{{}}', 2147483647,
             '1970-01-01', '00000000-0000-0000-0000-000000000000', {since_oldest}, {FROM_THE_START}"
        )
    };
    let statements = [values(0), values(9)].map(|values| Prepared {
        types: ACQUIRE_TYPES,
        statement: ACQUIRE,
        values,
    });
    // Nothing is due, and a look does not read more priorities than that.
    let only_timers = "INSERT INTO job (id, kind, process_instance_id, definition_id,
             compiled_format, due_at, planned_at, priority)
         SELECT gen_random_uuid(), 'timer', gen_random_uuid(), gen_random_uuid(), 1,
             now() + interval '1 hour' + n * interval '1 second',
             now() + interval '1 hour' + n * interval '1 second', n % 150
         FROM generate_series(1, 20000) n";
    let all =
        [(timers, true), (timers, false), (only_timers, true)].map(|(large, is_vacuumed)| Small {
            name: format!(
                "only timers: {}, vacuumed: {is_vacuumed}",
                large == only_timers
            ),
            rows: "SELECT".into(),
            large: large.into(),
            is_vacuumed,
        });
    with_jobs(async |pool| {
        for (small, found) in with_old_plans(&pool, &statements, &["job"], &all).await {
            for done in found {
                let (buffers, rows) = (done.buffers, done.rows);
                let plan = done.plan;
                assert!(!plan.contains("Seq Scan"), "{small}: {plan}");
                assert!(
                    buffers < 1_000.0 && rows < 400.0,
                    "{small}: {buffers} buffers, {rows} rows\n{plan}"
                );
            }
        }
    })
    .await;
}

// ---- Schedules (ADR-0077 points 8 and 9) ----

/// A definition with `number` and one job that carries its cycle, which `n/1` has leased.
async fn add_schedule(pool: &Pool, number: u32) {
    let (id, job) = (id(number), id(number + 1));
    sql(
        pool,
        &format!(
            "INSERT INTO deployment (id, name) VALUES ('{id}', 'd');
             INSERT INTO resource VALUES ('{id}', '{id}', 'r', '', '');
             INSERT INTO process_definition (id, key, version, deployment_id, resource_id,
                 compiled, compiled_format) VALUES ('{id}', 'k{number}', 1, '{id}', '{id}', '', 1);
             INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 planned_at, repeat, repeat_from, retries, retry_policy, payload, lock_owner,
                 lock_expires_at)
             VALUES ('{job}', 'timer_start', '{job}', '{id}', 1, '2026-01-01T00:00:00Z',
                 'R/PT1H', '2025-12-31T23:00:00Z', 1, 'R3/PT1M', '{{\"zone\": \"Z\"}}', 'n/1',
                 now() + interval '1 hour')"
        ),
    )
    .await;
}

/// The guard of ADR-0077: a job that writes the next one twice begins no second chain.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_repetition_is_planned_once() {
    with_jobs(async |pool| {
        add_schedule(&pool, 1).await;
        let mut connection = pool.acquire().await.expect("a connection");
        let due = schedule::due(&mut connection, id(2), "n/1", id(1)).await;
        let due = due.expect("a row").expect("a job");
        assert!(due.is_latest);
        assert_eq!(due.cycle.as_deref(), Some("R/PT1H"));
        assert_eq!(due.zone.as_deref(), Some("Z"));
        let other = schedule::due(&mut connection, id(2), "n/2", id(1)).await;
        assert!(other.expect("no error").is_none(), "another lease");

        let next = |n| schedule::Next {
            id: id(n),
            planned_at: "2026-01-01T01:00:00Z".parse().expect("a time"),
            retries: 3,
        };
        for n in [10, 11] {
            // As if the cycle were still there.
            sql(
                &pool,
                &format!(
                    "UPDATE job SET repeat = 'R/PT1H', lost_leases = 7 WHERE id = '{}'",
                    id(2)
                ),
            )
            .await;
            let done = schedule::go_on(&mut connection, id(2), Some(next(n))).await;
            assert_eq!(done.expect("no error"), n == 10, "only the first one");
        }
        let count = "SELECT count(*) FROM job";
        let count: i64 = sqlx::query_scalar(count)
            .fetch_one(&pool)
            .await
            .expect("jobs");
        assert_eq!(count, 2);
        let is_right = "retries = 3 AND repeat = 'R/PT1H' AND lost_leases = 1
            AND repeat_from = '2025-12-31T23:00:00Z' AND payload ->> 'zone' = 'Z'
            AND lock_owner IS NULL AND due_at <= now() AND due_at > planned_at";
        assert_eq!(
            field(&pool, id(10), is_right).await.as_deref(),
            Some("true")
        );
        let is_right = "repeat IS NULL AND lost_leases = 1 AND lock_owner = 'n/1'";
        assert_eq!(field(&pool, id(2), is_right).await.as_deref(), Some("true"));
    })
    .await;
}

/// A start that may take down its node must not do so next to other jobs again and again.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_next_start_runs_alone_until_one_has_worked() {
    let terms = Terms {
        kinds: &["timer_start"],
        ..TERMS
    };
    // This start is a suspect, or an earlier one is stopped or waits.
    for (own, other, is_cleared) in [(1, (0, 0), true), (0, (0, 4), true), (0, (1, 1), false)] {
        with_jobs(async |pool| {
            add_schedule(&pool, 1).await;
            let (retries, lost) = other;
            sql(
                &pool,
                &format!(
                    "UPDATE job SET lost_leases = {own};
                     INSERT INTO job (id, kind, process_instance_id, definition_id, planned_at,
                         retries, lost_leases)
                     VALUES ('{0}', 'timer_start', '{0}', '{1}', now(), {retries}, {lost})",
                    id(3),
                    id(1),
                ),
            )
            .await;
            let mut connection = pool.acquire().await.expect("a connection");
            let next = |n, hour: &str| schedule::Next {
                id: id(n),
                planned_at: format!("2026-01-01T{hour}:00:00Z").parse().expect("a time"),
                retries: 1,
            };
            let done = schedule::go_on(&mut connection, id(2), Some(next(10, "01"))).await;
            assert!(done.expect("no error"));
            let lost = field(&pool, id(10), "lost_leases").await;
            assert_eq!(lost.as_deref(), Some("1"), "{own} {other:?}");
            let (taken, cursor) = (Taken::default(), Cursor::default());
            let found = acquire(&mut connection, terms, 9, taken, cursor).await;
            let found = found.expect("no error");
            assert!(found.jobs.is_empty() && found.suspects);

            schedule::works(&mut connection, id(1))
                .await
                .expect("no error");
            let lost = field(&pool, id(10), "lost_leases").await;
            assert_eq!(lost.as_deref(), Some("0"), "{own} {other:?}");
            // One that waits is still a suspect.
            schedule::end(&mut connection, id(2))
                .await
                .expect("no error");
            let done = schedule::go_on(&mut connection, id(10), Some(next(11, "02"))).await;
            assert!(done.expect("no error"));
            let lost = field(&pool, id(11), "lost_leases").await;
            let expected = if is_cleared { "0" } else { "1" };
            assert_eq!(lost.as_deref(), Some(expected), "{own} {other:?}");
        })
        .await;
    }
}

/// Whoever has lost its lease or finds no job starts nothing: the job is the guard against a
/// second instance.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_the_owner_of_the_job_has_the_turn_to_start() {
    with_jobs(async |pool| {
        add_schedule(&pool, 1).await;
        let mut one = pool.begin().await.expect("a transaction");
        let mut two = pool.begin().await.expect("a transaction");
        let turn = schedule::turn(&mut one, id(2), "n/2").await;
        assert_eq!(turn.expect("no error"), schedule::Turn::Lost);
        let turn = schedule::turn(&mut one, id(2), "n/1").await;
        assert_eq!(turn.expect("no error"), schedule::Turn::Now);
        let turn = schedule::turn(&mut two, id(2), "n/1").await;
        assert_eq!(turn.expect("no error"), schedule::Turn::Busy);
        schedule::end(&mut one, id(2)).await.expect("no error");
        one.commit().await.expect("stored");
        let turn = schedule::turn(&mut two, id(2), "n/1").await;
        assert_eq!(turn.expect("no error"), schedule::Turn::Lost);
    })
    .await;
}

/// The order of the locks is the definition, then its jobs. Who has only a job waits for
/// nobody.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn deployments_starts_retries_and_removals_do_not_lock_each_other_out() {
    with_jobs(async |pool| {
        add_schedule(&pool, 1).await;
        sql(
            &pool,
            &format!(
                "INSERT INTO job (id, kind, process_instance_id, definition_id, planned_at,
                     retries, lost_leases)
                 SELECT ('00000000-0000-0000-0000-0000000001' || lpad(n::text, 2, '0'))::uuid,
                     'timer_start', gen_random_uuid(), '{}', now() - n * interval '1 minute', 0, 4
                 FROM generate_series(1, 12) n",
                id(1)
            ),
        )
        .await;
        let failed = |n: u32| -> Uuid {
            format!("00000000-0000-0000-0000-0000000001{n:02}")
                .parse()
                .expect("an ID")
        };
        // New retries for one, and a start that has worked and clears the others.
        let mut retries = pool.begin().await.expect("a transaction");
        let kinds = &["timer_start"];
        let set = agata_store_pg::job::set_retries(&mut retries, failed(12), 1, kinds, 9).await;
        assert!(matches!(set.expect("no error"), SetRetries::Done(None)));
        let mut start = pool.begin().await.expect("a transaction");
        let turn = schedule::turn(&mut start, id(2), "n/1").await;
        assert_eq!(turn.expect("no error"), schedule::Turn::Now);
        schedule::works(&mut start, id(1)).await.expect("no error");

        // Nobody waits for those, and nothing is removed that they have locked.
        let mut trim = pool.begin().await.expect("a transaction");
        agata_store_pg::job::limit_locks(&mut trim, Duration::from_millis(300))
            .await
            .expect("no error");
        schedule::trim(&mut trim, id(1)).await.expect("no wait");

        // The deployment waits for the definition first, and then for the jobs.
        let deployment = tokio::spawn({
            let pool = pool.clone();
            async move {
                let mut deployment = pool.begin().await.expect("a transaction");
                let old = schedule::lock_old(&mut deployment, &["k1"]).await;
                let old = old.expect("locked");
                let removed = schedule::remove(&mut deployment, &old).await;
                deployment.commit().await.expect("stored");
                removed.expect("no deadlock")
            }
        });
        for waiting in [trim, retries, start] {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!deployment.is_finished());
            waiting.commit().await.expect("stored");
        }
        let removed = deployment.await.expect("no panic");
        assert_eq!((removed.schedules, removed.failed), (1, 11));
        assert_eq!(
            removed.waiting, 2,
            "that of the cycle and that with retries"
        );
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM job")
            .fetch_one(&pool)
            .await
            .expect("a number");
        assert_eq!(left, 0);
    })
    .await;
}

/// The next time of a cycle that nobody can finish must not fill the table.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn starts_that_wait_in_vain_are_removed_and_counted_too() {
    with_jobs(async |pool| {
        add_schedule(&pool, 1).await;
        let add = |from: i32, to: i32, retries: i32| {
            format!(
                "INSERT INTO job (id, kind, process_instance_id, definition_id, planned_at, retries)
                 SELECT gen_random_uuid(), 'timer_start', gen_random_uuid(), '{}',
                     timestamptz '2020-01-01T00:00:00Z' + n * interval '1 second', {retries}
                 FROM generate_series({from}, {to}) n",
                id(1)
            )
        };
        sql(&pool, &add(1, 1_005, 1)).await;
        sql(&pool, &add(2_001, 2_012, 0)).await;
        // Somebody works on the first two of the oldest five, and those stay.
        let of = |n: i32| format!("planned_at = '2020-01-01T00:00:0{n}Z'");
        sql(
            &pool,
            &format!("UPDATE job SET lock_owner = 'y', lock_expires_at = now() WHERE {}", of(1)),
        )
        .await;
        let mut other = pool.begin().await.expect("a transaction");
        let lock = format!("SELECT FROM job WHERE {} FOR UPDATE", of(2));
        sqlx::query(AssertSqlSafe(lock)).execute(&mut *other).await.expect("locked");
        let mut connection = pool.acquire().await.expect("a connection");
        schedule::trim(&mut connection, id(1)).await.expect("no error");
        let counts: (i64, i64, i32) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE retries > 0 AND repeat IS NULL),
                 count(*) FILTER (WHERE retries = 0), (SELECT removed_starts FROM process_definition)
             FROM job",
        )
        .fetch_one(&pool)
        .await
        .expect("counts");
        assert_eq!(counts, (1_002, 10, 5));
        other.rollback().await.expect("free");
        // The number has a limit, and the cycle itself is never removed.
        sql(&pool, "UPDATE process_definition SET removed_starts = 2147483647").await;
        schedule::trim(&mut connection, id(1)).await.expect("no error");
        let kept = field(&pool, id(2), "repeat").await;
        assert_eq!(kept.as_deref(), Some("R/PT1H"));
    })
    .await;
}

/// ADR-0084: nodes of the version before ask only for the kinds that they know.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_earlier_version_leaves_schedules_alone() {
    with_jobs(async |pool| {
        add_schedule(&pool, 1).await;
        sql(
            &pool,
            "UPDATE job SET lock_expires_at = now() - interval '1 hour'",
        )
        .await;
        let mut connection = pool.acquire().await.expect("a connection");
        let row = "md5(job::text)";
        let before = field(&pool, id(2), row).await;
        let known = ["async", "timer"];
        let reclaimed = reclaim(&mut connection, &known, 9, "lost").await;
        assert!(reclaimed.expect("no error").is_empty());
        sql(
            &pool,
            "UPDATE job SET lock_owner = NULL, lock_expires_at = NULL",
        )
        .await;
        let before_free = field(&pool, id(2), row).await;
        assert_ne!(before, before_free);
        let terms = Terms {
            kinds: &known,
            format: 9,
            ..TERMS
        };
        let (taken, cursor) = (Taken::default(), Cursor::default());
        let found = acquire(&mut connection, terms, 9, taken, cursor).await;
        assert!(found.expect("no error").jobs.is_empty());
        let set = set_retries(&mut connection, id(2), 5).await;
        assert_eq!(set.expect("no error"), SetRetries::TooNew);
        assert_eq!(field(&pool, id(2), row).await, before_free);
        // And this one takes it, and says that it has a cycle.
        let terms = Terms {
            kinds: &["timer_start"],
            ..terms
        };
        let found = acquire(&mut connection, terms, 9, taken, cursor).await;
        assert!(found.expect("no error").jobs[0].has_cycle);
    })
    .await;
}

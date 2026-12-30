//! The statements for idempotency keys (ADR-0068 point 5).

mod common;

use std::time::Duration;

use agata_store_pg::external_task::limit_statements;
use agata_store_pg::idempotency::{
    BATCH, DELETE, FIND, KEEP, Kept, Key, delete_expired, find, keep,
};
use agata_store_pg::{Pool, begin, connect, migrate};
use common::{Prepared, Small, with_new_plans, with_old_plans, with_schema};
use sqlx::AssertSqlSafe;

const HASH: [u8; 32] = [7; 32];
const OTHER: [u8; 32] = [8; 32];

/// Not in the order of `jsonb`, which also refuses the character 0.
const ANSWER: &str = r#"{"b": 1,"a":"\u0000 ä"}"#;

fn key<'a>(principal: &'a str, key: &'a str, hash: &'a [u8; 32]) -> Key<'a> {
    Key {
        principal,
        key,
        hash,
    }
}

async fn sql(pool: &Pool, statement: &str) {
    sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
        .execute(pool)
        .await
        .expect("SQL");
}

async fn with_keys(test: impl AsyncFnOnce(Pool)) {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        test(pool.clone()).await;
        pool.close().await;
    })
    .await;
}

async fn kept(pool: &Pool, key: Key<'_>, answer: &str) -> bool {
    let mut connection = pool.acquire().await.expect("a connection");
    let kept = keep(&mut connection, key, 201, answer).await;
    kept.expect("an answer")
}

async fn found(pool: &Pool, principal: &str, key: &str, max: i32) -> Option<Kept> {
    let mut connection = pool.acquire().await.expect("a connection");
    find(&mut connection, principal, key, max)
        .await
        .expect("an answer")
}

async fn count(pool: &Pool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM idempotency_key")
        .fetch_one(pool)
        .await
        .expect("a count")
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_key_belongs_to_its_first_request_until_it_expires() {
    with_keys(async |pool| {
        assert!(kept(&pool, key("a", "k", &HASH), ANSWER).await);
        assert!(!kept(&pool, key("a", "k", &OTHER), "other").await);
        // Somebody else can have the same one.
        assert!(kept(&pool, key("b", "k", &OTHER), "of b").await);

        let first = found(&pool, "a", "k", 1_000).await.expect("the first one");
        assert_eq!(first.hash, HASH);
        assert_eq!(first.status, 201);
        assert_eq!(first.answer.as_deref(), Some(ANSWER), "byte for byte");
        let len = i32::try_from(ANSWER.len()).expect("short");
        let long = found(&pool, "a", "k", len - 1)
            .await
            .expect("the first one");
        assert_eq!((long.len, long.answer), (len, None));
        assert!(found(&pool, "a", "K", 1_000).await.is_none());

        let hours: f64 = sqlx::query_scalar(
            "SELECT extract(epoch FROM min(expires_at) - now())::float8 / 3600 FROM idempotency_key",
        )
        .fetch_one(&pool)
        .await
        .expect("a time");
        assert!((23.9..=24.0).contains(&hours), "{hours}");

        sql(&pool, "UPDATE idempotency_key SET expires_at = now() - interval '1 ms' WHERE principal = 'a'").await;
        assert!(found(&pool, "a", "k", 1_000).await.is_none());
        assert!(kept(&pool, key("a", "k", &OTHER), "second").await);
        let second = found(&pool, "a", "k", 1_000).await.expect("the second one");
        assert_eq!(second.hash, OTHER);
        assert_eq!(second.answer.as_deref(), Some("second"));
        assert!(!kept(&pool, key("a", "k", &HASH), ANSWER).await, "valid again");
        assert!(found(&pool, "b", "k", 1_000).await.is_some());
    })
    .await;
}

/// The second one waits until the first transaction has ended, and only then knows.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_same_key_at_once_is_kept_once() {
    with_keys(async |pool| {
        for is_expired in [false, true] {
            for commits in [true, false] {
                sql(&pool, "TRUNCATE idempotency_key").await;
                if is_expired {
                    assert!(kept(&pool, key("a", "k", &OTHER), "old").await);
                    sql(
                        &pool,
                        "UPDATE idempotency_key SET expires_at = now() - interval '1 s'",
                    )
                    .await;
                }
                let mut connection = pool.acquire().await.expect("a connection");
                let mut first = begin(&mut connection).await.expect("a transaction");
                let one = keep(&mut first, key("a", "k", &HASH), 200, "1").await;
                assert!(one.expect("an answer"));
                let pool_of_second = pool.clone();
                let second = tokio::spawn(async move {
                    kept(&pool_of_second, key("a", "k", &HASH), "2").await
                });
                let waits = async || -> bool {
                    sqlx::query_scalar(
                        "SELECT EXISTS (SELECT FROM pg_stat_activity
                         WHERE wait_event_type = 'Lock' AND query LIKE 'INSERT INTO idempotency_key%'
                             AND datname = current_database())",
                    )
                    .fetch_one(&pool)
                    .await
                    .expect("an answer")
                };
                let start = std::time::Instant::now();
                while !waits().await {
                    assert!(start.elapsed() < Duration::from_secs(30), "it does not wait");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                if commits {
                    first.commit().await.expect("stored");
                } else {
                    first.rollback().await.expect("rolled back");
                }
                let is_second = second.await.expect("no panic");
                assert_eq!(is_second, !commits, "expired: {is_expired}");
                let kept = found(&pool, "a", "k", 10).await.expect("one of them");
                let expected = if commits { "1" } else { "2" };
                assert_eq!(kept.answer.as_deref(), Some(expected));
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn expired_keys_are_deleted_in_batches_and_no_others() {
    with_keys(async |pool| {
        let batch = u64::try_from(BATCH).expect("a number");
        sql(
            &pool,
            &format!(
                "INSERT INTO idempotency_key (principal, key, request_hash, status, answer, expires_at)
                 SELECT 'a', n::text, '', 200, '', now() - n * interval '1 s'
                 FROM generate_series(1, {}) n;
                 INSERT INTO idempotency_key (principal, key, request_hash, status, answer, expires_at)
                 VALUES ('a', 'valid', '', 200, '', now() + interval '1 min')",
                BATCH * 2 + 5
            ),
        )
        .await;
        // Somebody uses the oldest one again, so nobody waits for it.
        let oldest = (BATCH * 2 + 5).to_string();
        let mut connection = pool.acquire().await.expect("a connection");
        let mut user = begin(&mut connection).await.expect("a transaction");
        let again = keep(&mut user, key("a", &oldest, &HASH), 200, "new").await;
        assert!(again.expect("an answer"));

        let mut other = pool.acquire().await.expect("a connection");
        for expected in [batch, batch, 4, 0] {
            let mut transaction = begin(&mut other).await.expect("a transaction");
            limit_statements(&mut transaction, Duration::from_secs(10))
                .await
                .expect("limited");
            let deleted = delete_expired(&mut transaction, BATCH).await.expect("deleted");
            assert_eq!(deleted, expected);
            transaction.commit().await.expect("stored");
        }
        user.commit().await.expect("stored");
        assert_eq!(delete_expired(&mut other, BATCH).await.expect("deleted"), 0);
        assert_eq!(count(&pool).await, 2);
        assert!(found(&pool, "a", &oldest, 10).await.is_some());
        assert!(found(&pool, "a", "valid", 10).await.is_some());
    })
    .await;
}

/// Each statement reads few rows of 100,000, also with a plan from when the table was
/// small. `AGATA_SHOW_PLANS=1` shows the numbers.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_statements_use_the_indexes_of_a_large_table() {
    let rows = |from: u32, to: u32| {
        format!(
            "INSERT INTO idempotency_key (principal, key, request_hash, status, answer, expires_at)
             SELECT 'anonymous', 'key-' || n, sha256(n::text::bytea), 200, repeat('x', 100),
                 now() + (n - 50000) * interval '1 s'
             FROM generate_series({from}, {to}) n"
        )
    };
    let hash = format!("'\\x{}'", "07".repeat(32));
    let mut statements = Vec::new();
    // One that is valid, one that has expired and one that is not there.
    for key in ["key-90000", "key-100", "none"] {
        statements.push(Prepared {
            types: "text, text, integer",
            statement: FIND,
            values: format!("'anonymous', '{key}', 1000"),
        });
        statements.push(Prepared {
            types: "text, text, bytea, smallint, text, integer",
            statement: KEEP,
            values: format!("'anonymous', '{key}', {hash}, 200, '', 24"),
        });
    }
    statements.push(Prepared {
        types: "bigint",
        statement: DELETE,
        values: BATCH.to_string(),
    });
    let mut small = Vec::new();
    for before in [0, 1, 5, 50, 1_000] {
        for is_vacuumed in [true, false] {
            small.push(Small {
                name: format!("{before}, vacuumed: {is_vacuumed}"),
                rows: rows(1, before),
                large: rows(before + 1, 100_000),
                is_vacuumed,
            });
        }
    }
    let show = std::env::var_os("AGATA_SHOW_PLANS").is_some();
    let mut wrong = Vec::new();
    with_keys(async |pool| {
        let tables = ["idempotency_key"];
        let mut all = with_old_plans(&pool, &statements, &tables, &small).await;
        all.push((
            "new plans",
            with_new_plans(&pool, &statements, &tables).await,
        ));
        for (small, found) in all {
            for (n, done) in found.iter().enumerate() {
                let is_delete = n + 1 == statements.len();
                // Deleting reads its batch, and each row again.
                let (buffers, rows) = if is_delete {
                    (8_000.0, 1_100.0)
                } else {
                    (30.0, 2.0)
                };
                let text = format!(
                    "{n} after {small}: {} buffers, {} rows\n{}",
                    done.buffers, done.rows, done.plan
                );
                if show {
                    println!("{text}");
                }
                let is_wrong = done.buffers > buffers
                    || done.rows > rows
                    || done.plan.contains("Seq Scan")
                    || is_delete && !done.plan.contains("idempotency_key_expires");
                if is_wrong {
                    wrong.push(text);
                }
            }
        }
    })
    .await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

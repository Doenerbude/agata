//! What the lists read besides their rows (ADR-0068).

mod common;

use agata_store_pg::list::USER_TASKS;
use agata_store_pg::{connect, migrate};
use common::{Prepared, with_new_plans, with_schema};
use sqlx::AssertSqlSafe;

/// The row behind a page only tells that there are more. Its candidates can be large, and
/// nobody needs them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_candidates_behind_a_page_are_not_read() {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        let id = "00000000-0000-0000-0000-00000000000";
        // The names of the older task cannot be compressed, so they take 1 MB.
        sqlx::raw_sql(AssertSqlSafe(format!(
            "INSERT INTO deployment (id, name) VALUES ('{id}1', 'd');
             INSERT INTO resource (id, deployment_id, name, content, sha256)
             VALUES ('{id}1', '{id}1', 'r', '', '');
             INSERT INTO process_definition
                 (id, key, version, deployment_id, resource_id, compiled, compiled_format)
             VALUES ('{id}1', 'P', 1, '{id}1', '{id}1', '', 1);
             INSERT INTO process_instance (id, definition_id, root_instance_id, state, stuck,
                 variables_size, variables_json_size)
             VALUES ('{id}1', '{id}1', '{id}1', 'active', false, 0, 0);
             INSERT INTO user_task (id, process_instance_id, element_id, definition_id, not_set,
                 candidate_users)
             VALUES ('{id}2', '{id}1', 'e', '{id}1', '{{}}', '{{}}'),
                 ('{id}1', '{id}1', 'e', '{id}1', '{{}}',
                  ARRAY(SELECT gen_random_uuid()::text FROM generate_series(1, 30000)))"
        )))
        .execute(&pool)
        .await
        .expect("two tasks");
        let page = |rows: u32| Prepared {
            types: "uuid, bigint, uuid, bigint",
            statement: USER_TASKS[0],
            values: format!("'ffffffff-ffff-ffff-ffff-ffffffffffff', {rows}, NULL, 100000000"),
        };
        // Each has one more row than entries.
        let read = with_new_plans(&pool, &[page(2), page(3)], &["user_task"]).await;
        assert!(read[0].buffers < 20.0, "{}", read[0].plan);
        assert!(read[1].buffers > 100.0, "{}", read[1].plan);
        pool.close().await;
    })
    .await;
}

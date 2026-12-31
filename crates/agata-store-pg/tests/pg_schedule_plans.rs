//! What the statements for schedules read (ADR-0077). A file of its own, see
//! `pg_list_plans.rs`.

mod common;

use agata_store_pg::schedule::{DUE, LOCK_OLD, NEXT, REMOVE, STARTS, TRIM, TURN, WORKS};
use agata_store_pg::{connect, migrate};
use common::{Prepared, Small, with_new_plans, with_old_plans, with_schema};

const TABLES: [&str; 2] = ["job", "process_definition"];

/// The ID with this number.
fn id(n: &str) -> String {
    format!("('019a0000-0000-7000-8000-' || lpad(to_hex({n}), 12, '0'))::uuid")
}

/// For each `n`, a definition with a schedule and a job of an instance. Definition 1 also has
/// 1,010 starts. The process `many` has 50 versions, of which only one has a job.
fn rows(from: u32, to: u32) -> String {
    let (own, start, other) = (id("n"), id("1000000 + n"), id("2000000 + n"));
    let first = id("1");
    let versions = id("3000000 + n");
    format!(
        "INSERT INTO deployment (id, name) VALUES ({first}, 'd') ON CONFLICT DO NOTHING;
         INSERT INTO resource VALUES ({first}, {first}, 'r', '', '') ON CONFLICT DO NOTHING;
         INSERT INTO process_definition (id, key, version, deployment_id, resource_id,
             compiled, compiled_format)
         SELECT {own}, 'k' || n, 1, {first}, {first}, '', 6 FROM generate_series({from}, {to}) n;
         INSERT INTO process_definition (id, key, version, deployment_id, resource_id,
             compiled, compiled_format)
         SELECT {versions}, 'many', n, {first}, {first}, '', 6
         FROM generate_series({from}, least({to}, 50)) n;
         INSERT INTO job (id, kind, process_instance_id, definition_id, planned_at, due_at,
             repeat, lock_owner, lock_expires_at)
         SELECT {start}, 'timer_start', {start}, {own}, now(), now(), 'R/PT1H', 'x', now()
         FROM generate_series({from}, {to}) n;
         INSERT INTO job (id, kind, process_instance_id, definition_id)
         SELECT {other}, 'async', {other}, {own} FROM generate_series({from}, {to}) n;
         INSERT INTO job (id, kind, process_instance_id, definition_id, planned_at, retries)
         SELECT gen_random_uuid(), 'timer_start', gen_random_uuid(), {first},
             now() - n * interval '1 minute', CASE WHEN n % 60 = 0 THEN 0 ELSE 1 END
         FROM generate_series(1, 1010) n WHERE {from} = 1 AND {to} > 1000;"
    )
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn schedules_are_found_by_index() {
    let of = |n: u32| id(&n.to_string());
    let (first, job) = (of(1), of(1_000_001));
    // With the most rows that each one may read. Those of a schedule are bounded.
    let statements = [
        (LOCK_OLD, "text[]", "'{many,k1,k2}'".to_owned(), 250.0),
        (REMOVE, "uuid[]", format!("ARRAY[{}]", of(2)), 10.0),
        (
            DUE,
            "uuid, text, uuid",
            format!("{job}, 'x', {first}"),
            10.0,
        ),
        (TURN, "uuid, text", format!("{job}, 'x'"), 10.0),
        (STARTS, "uuid", first.clone(), 1_100.0),
        (WORKS, "uuid", first.clone(), 2_200.0),
        (
            NEXT,
            "uuid, uuid, timestamptz, int4",
            format!("{job}, gen_random_uuid(), 'infinity', 1"),
            2_200.0,
        ),
        (
            TRIM,
            "uuid, int4, int4",
            format!("{first}, 10, 1000"),
            5_000.0,
        ),
    ];
    let prepared: Vec<_> = statements
        .iter()
        .map(|(statement, types, values, _)| Prepared {
            types,
            statement,
            values: values.clone(),
        })
        .collect();
    let mut small = Vec::new();
    for before in [0, 1, 5, 50, 1_000] {
        for is_vacuumed in [true, false] {
            small.push(Small {
                name: format!("{before}, vacuumed: {is_vacuumed}"),
                rows: if before == 0 {
                    "SELECT".into()
                } else {
                    rows(1, before)
                },
                large: rows(before + 1, 20_000),
                is_vacuumed,
            });
        }
    }
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        let mut found = with_old_plans(&pool, &prepared, &TABLES, &small).await;
        found.push(("all", with_new_plans(&pool, &prepared, &TABLES).await));
        for (small, found) in found {
            for ((_, _, _, most), done) in statements.iter().zip(found) {
                let is_right = done.rows <= *most && !done.plan.contains("Seq Scan");
                let (rows, plan) = (done.rows, done.plan);
                assert!(is_right, "after {small}: {rows} rows of {most}\n{plan}");
            }
        }
        pool.close().await;
    })
    .await;
}

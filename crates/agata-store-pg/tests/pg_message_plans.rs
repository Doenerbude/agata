//! What a search for the receiver of a message reads (ADR-0078 points 10 and 11). A file of
//! its own, see `pg_list_plans.rs`.

mod common;

use agata_store_pg::message::{Beginning, COUNTS, STILL_FITS, WAITING, receivers_statement};
use agata_store_pg::{begin_read, connect, migrate};
use common::{Prepared, Small, with_new_plans, with_old_plans, with_schema};
use sqlx::{AssertSqlSafe, Row};

/// Instances that wait for the message `paid`.
const ALL: u32 = 100_000;

/// Of `$1` to `$9`.
const TYPES: &str = "text, text, uuid, text[], text[], text[], int8[], int8[], bool[]";

const TABLES: [&str; 5] = [
    "process_instance",
    "element_instance",
    "event_subscription",
    "variable",
    "job",
];

fn id(kind: u32, n: &str) -> String {
    format!("('019a0000-0000-7{kind:03}-8000-' || lpad(to_hex({n}), 12, '0'))::uuid")
}

/// For each `n`, an instance that waits for `paid`. It has the variables `common` and `flag`
/// with the same value in all of them, `rare` with its own, and a longer one. Its element has
/// the variable `item`. The first one also waits for `seldom`.
fn rows(from: u32, to: u32) -> String {
    let (instance, element, other) = (id(1, "n"), id(2, "n"), id(3, "n"));
    let definition = id(0, "1");
    format!(
        "INSERT INTO deployment (id, name) VALUES ({definition}, 'd') ON CONFLICT DO NOTHING;
         INSERT INTO resource VALUES ({definition}, {definition}, 'r', '', '') ON CONFLICT DO NOTHING;
         INSERT INTO process_definition (id, key, version, deployment_id, resource_id, compiled,
             compiled_format)
         VALUES ({definition}, 'P', 1, {definition}, {definition}, '', 9) ON CONFLICT DO NOTHING;
         INSERT INTO process_instance (id, root_instance_id, definition_id, business_key, state, stuck, variables_size, variables_json_size)
         SELECT {instance}, {instance}, {definition}, 'key' || n, 'active', false, 0, 0 FROM generate_series({from}, {to}) n;
         INSERT INTO element_instance (id, process_instance_id, element_id, element_type, kind)
         SELECT {element}, {instance}, 'A', 'receiveTask', 'message'
         FROM generate_series({from}, {to}) n;
         INSERT INTO event_subscription (id, process_instance_id, element_instance_id, kind, name,
             element_id, definition_id)
         SELECT {element}, {instance}, {element}, 'message', 'paid', 'A', {definition}
         FROM generate_series({from}, {to}) n;
         INSERT INTO variable (id, process_instance_id, scope_id, name, type, value, size, json_size)
         SELECT gen_random_uuid(), {instance}, CASE WHEN v.name = 'item' THEN {element} ELSE {instance} END,
             v.name, CASE WHEN jsonb_typeof(v.value) = 'string' THEN 'string' ELSE 'integer' END,
             v.value, 64, octet_length(v.value::text)
         FROM generate_series({from}, {to}) n CROSS JOIN LATERAL (VALUES
             ('common', '1'::jsonb), ('flag', '\"x\"'), ('rare', to_jsonb(n)), ('item', to_jsonb(n)),
             ('text', to_jsonb(repeat('t', 300) || n))) AS v (name, value);
         INSERT INTO element_instance (id, process_instance_id, element_id, element_type, kind)
         SELECT {other}, {instance}, 'B', 'receiveTask', 'message' FROM generate_series(1, 1) n
         WHERE {from} = 1;
         INSERT INTO event_subscription (id, process_instance_id, element_instance_id, kind, name,
             element_id, definition_id)
         SELECT {other}, {instance}, {other}, 'message', 'seldom', 'B', {definition}
         FROM generate_series(1, 1) n WHERE {from} = 1;"
    )
}

/// The values of `$1` to `$9`: what a message for the instance `n` gives.
fn wanted(name: &str, key: Option<&str>, instance: Option<&str>, pairs: &[(&str, &str)]) -> String {
    let text = |text: Option<&str>| text.map_or("NULL".to_owned(), |text| format!("'{text}'"));
    // The last one is local.
    let pairs: Vec<_> = pairs.iter().chain([&("item", "1")]).collect();
    let column = |of: fn(&(&str, &str)) -> String| {
        let all: Vec<_> = pairs.iter().map(|pair| of(pair)).collect();
        format!("ARRAY[{}]", all.join(", "))
    };
    format!(
        "'{name}', {}, {}, {}, {}, {}, {}, {}, {}",
        text(key),
        instance.map_or("NULL".to_owned(), str::to_owned),
        column(|(name, _)| format!("'{name}'")),
        column(|(_, value)| {
            let kind = if value.starts_with('"') {
                "string"
            } else {
                "integer"
            };
            format!("'{kind}'")
        }),
        column(|(_, value)| format!("'{value}'")),
        column(|(_, value)| value.len().to_string()),
        column(|(_, value)| (value.len() + 2).to_string()),
        column(|(name, _)| (*name == "item").to_string()),
    )
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_receiver_is_found_by_index_among_100_000() {
    let types = TYPES;
    let with_variable = format!("{types}, text, text");
    let with_id = format!("{types}, uuid");
    let (first, element) = (id(1, "1"), id(2, "1"));
    let all = [("common", "1"), ("flag", "\"x\""), ("rare", "1")];
    let both = [("common", "1"), ("rare", "1")];
    let counts = |name: &str, limit: u32| {
        format!("'{name}', 'key1', '{{common,flag,rare}}', '{{1,\"\\\"x\\\"\",1}}', {limit}")
    };
    // With the most rows that each one may read.
    let statements: Vec<(&str, &str, String, f64)> = vec![
        (
            COUNTS,
            "text, text, text[], text[], int8",
            counts("paid", 101),
            320.0,
        ),
        (
            COUNTS,
            "text, text, text[], text[], int8",
            counts("paid", 10_001),
            31_000.0,
        ),
        (
            receivers_statement(Beginning::BusinessKey),
            types,
            wanted("paid", Some("key1"), None, &all),
            20.0,
        ),
        (
            receivers_statement(Beginning::Instance),
            types,
            wanted("paid", None, Some(&first), &all),
            20.0,
        ),
        (
            receivers_statement(Beginning::Variable(0)),
            &with_variable,
            format!("{}, 'rare', '1'", wanted("paid", None, None, &both)),
            20.0,
        ),
        // Everything is common, but few wait for the name.
        (
            receivers_statement(Beginning::Name),
            types,
            wanted("seldom", None, None, &[("common", "1")]),
            20.0,
        ),
        (
            STILL_FITS,
            &with_id,
            format!("{}, {element}", wanted("paid", Some("key1"), None, &all)),
            20.0,
        ),
        (
            WAITING,
            "text[], int8",
            "'{paid,seldom,none}', 101".to_owned(),
            110.0,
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
    for before in [0, 1, 50, 2_000] {
        for is_vacuumed in [true, false] {
            small.push(Small {
                name: format!("{before}, vacuumed: {is_vacuumed}"),
                rows: if before == 0 {
                    "SELECT".into()
                } else {
                    rows(1, before)
                },
                large: rows(before + 1, ALL),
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
                println!(
                    "after {small}: {rows} rows of {most}, {} buffers",
                    done.buffers
                );
                assert!(is_right, "after {small}: {rows} rows of {most}\n{plan}");
            }
        }
        pool.close().await;
    })
    .await;
}

/// The index `variable_value` has these numbers. If another version of PostgreSQL gives
/// others, searches find nothing until the index is built again (docs/api.md, "Upgrades").
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_hash_of_a_variable_stays_the_same() {
    let expected: [(&str, &str, i64); 6] = [
        ("a", r#""x""#, 8_842_409_336_662_825_477),
        ("a", "1", -220_335_104_702_820_186),
        ("a", "1.0", -220_335_104_702_820_186),
        ("a", "null", -5_631_385_854_857_219_918),
        ("a", r#"[1, [true, {"k": "v"}]]"#, 5_103_223_618_339_976_814),
        ("größe", r#""x""#, -7_623_578_739_303_762_231),
    ];
    with_schema(async |config| {
        let pool = connect(&config).await.expect("a pool");
        for (name, value, hash) in expected {
            let found: i64 = sqlx::query_scalar(
                "SELECT jsonb_hash_extended($2::text::jsonb, hashtextextended($1, 0))",
            )
            .bind(name)
            .bind(value)
            .fetch_one(&pool)
            .await
            .expect("a hash");
            assert_eq!(found, hash, "{name} {value}");
        }
        pool.close().await;
    })
    .await;
}

/// Each value of the message is read once, however many wait, and a stored one only if it has
/// a size that fits.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_long_value_is_read_once_for_all_candidates() {
    const WAITING: u32 = 300;
    // Too long to stay in the row of its variable.
    let long = "0123456789abcdef".repeat(4_000);
    let statements = [
        (Beginning::Name, TYPES.to_owned(), ""),
        (
            Beginning::Variable(0),
            format!("{TYPES}, text, text"),
            ", 'common', '1'",
        ),
    ];
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        let fill = format!(
            "{};
             ALTER TABLE variable ALTER value SET STORAGE EXTERNAL;
             UPDATE variable SET value = to_jsonb('{long}'::text), json_size = 64002 WHERE name = 'text'",
            rows(1, WAITING)
        );
        sqlx::raw_sql(AssertSqlSafe(fill))
            .execute(&pool)
            .await
            .expect("the rows");
        let mut connection = pool.acquire().await.expect("a connection");
        for (beginning, types, more) in statements {
            let statement = receivers_statement(beginning);
            let explain = format!(
                "PREPARE long ({types}) AS {statement};
                 EXPLAIN (ANALYZE, BUFFERS, VERBOSE, TIMING OFF) EXECUTE long ('paid', NULL, NULL,
                     '{{common,text}}', '{{integer,string}}', ARRAY['1', '\"{long}+\"'],
                     '{{1,64003}}', '{{3,64003}}', '{{f,f}}'{more});
                 DEALLOCATE long"
            );
            let mut transaction = begin_read(&mut connection).await.expect("a transaction");
            let lines = sqlx::raw_sql(AssertSqlSafe(explain))
                .fetch_all(&mut *transaction)
                .await
                .expect("a plan");
            transaction.rollback().await.expect("rolled back");
            let lines = lines.iter().filter_map(|row| row.try_get(0).ok());
            let lines: Vec<String> = lines.collect();
            let plan = lines.join("\n");
            let number = |line: &str, label: &str| -> u32 {
                let rest = line.rsplit_once(label).map_or("0", |(_, rest)| rest);
                let end = rest.find(|c: char| !c.is_ascii_digit());
                rest[..end.unwrap_or(rest.len())].parse().expect("a number")
            };
            // Of the part of the plan to which a line belongs.
            let (mut loops, mut most_checks, mut casts) = (0, 0, 0);
            for line in &lines {
                if line.contains("loops=") {
                    loops = number(line, "loops=");
                    most_checks = most_checks.max(loops);
                }
                // The value that a search begins with is short.
                if line.contains("::jsonb") && !line.contains("jsonb_hash") {
                    assert_eq!(loops, 1, "{line}\n{plan}");
                    casts += 1;
                }
            }
            assert!(casts > 0 && most_checks >= WAITING, "{plan}");
            let buffers = lines.iter().find(|line| line.contains("Buffers: shared"));
            let buffers = buffers.expect("a number of buffers");
            let buffers = number(buffers, "hit=") + number(buffers, "read=");
            // One long value alone has 8.
            assert!(buffers < 12 * WAITING, "{buffers} buffers\n{plan}");
            println!("{buffers} buffers");
        }
        drop(connection);
        pool.close().await;
    })
    .await;
}

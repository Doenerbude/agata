//! What the statements for process definitions read (ADR-0068, #120). In a file of its own,
//! as `pg_list_plans.rs`.

mod common;

use agata_store_pg::definition::{CONTENT, FILE};
use agata_store_pg::list::{DEFINITION, DEFINITIONS, LATEST, PLACE, VERSIONS};
use agata_store_pg::{connect, migrate};
use common::{Done, Prepared, Small, with_new_plans, with_old_plans, with_schema};
use sqlx::Executor;

/// A page, with the row that tells whether there are more.
const PAGE: f64 = 101.0;

const ALL: u32 = 40_000;

/// The truncated ones: a definition belongs to a file.
const TABLES: [&str; 2] = ["resource", "process_definition"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Half are versions of `many`, and the others each have a key of their own.
    Mixed,
    AllOfOne,
    AllDifferent,
    /// As `Mixed`, but nearly all belong to a tenant.
    Tenants,
}

fn id(n: u32) -> String {
    format!("019b0000-0000-7000-8000-{n:012x}")
}

fn rows(from: u32, to: u32, kind: Kind) -> String {
    let id = "('019b0000-0000-7000-8000-' || lpad(to_hex(n), 12, '0'))::uuid";
    let is_many = match kind {
        Kind::AllOfOne => "true",
        Kind::AllDifferent => "false",
        Kind::Mixed | Kind::Tenants => "n % 2 = 0",
    };
    let tenant = match kind {
        Kind::Tenants => "CASE WHEN n > 2 THEN 't' END",
        _ => "NULL",
    };
    let all = format!("generate_series({from}, {to}) n");
    format!(
        "INSERT INTO deployment (id, name) VALUES ('{0}', 'd') ON CONFLICT DO NOTHING;
         INSERT INTO resource SELECT {id}, '{0}', n::text, 'content', '' FROM {all};
         INSERT INTO process_definition (id, key, version, tenant_id, deployment_id, resource_id,
             compiled, compiled_format)
         SELECT {id}, CASE WHEN {is_many} THEN 'many' ELSE 'k' || lpad(n::text, 6, '0') END, n,
             {tenant}, '{0}', {id}, '', 1 FROM {all};",
        self::id(0)
    )
}

/// Every statement reads a bounded number of rows of 40,000 definitions, of which 20,000 are
/// versions of one process, also with a plan that was made for small tables.
/// `AGATA_SHOW_PLANS=1` shows the numbers.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_page_of_definitions_reads_few_rows_of_large_tables() {
    let mut names = Vec::new();
    let mut prepared = Vec::new();
    let mut add = |name: String, types, statement, values: String, most: f64| {
        names.push((name, most));
        prepared.push(Prepared {
            types,
            statement,
            values,
        });
    };
    let (max, min) = (i32::MAX, i32::MIN);
    for (n, order) in ["desc", "asc"].into_iter().enumerate() {
        let first = ["ffffffff-ffff-ffff-ffff-ffffffffffff", &id(0)][n].to_owned();
        for after in [first, id(ALL / 2)] {
            let values = format!("'{after}', {PAGE}, 1025");
            let types = "uuid, bigint, integer";
            add(
                format!("all, {order}, {after}"),
                types,
                DEFINITIONS[n],
                values,
                PAGE,
            );
        }
        let first = [max, min][n].to_string();
        for (key, version) in [
            ("many", &*first),
            ("many", "20000"),
            ("k000001", &first),
            ("none", &first),
        ] {
            let values = format!("'{key}', {PAGE}, 1025, {version}, ''");
            let types = "text, bigint, integer, integer, text";
            let name = format!("versions, {order}, {key} {version}");
            add(name, types, VERSIONS[n], values, PAGE);
        }
        for after in ["NULL", "'k020001'", "'l'", "'many'"] {
            let values = format!("{after}, {PAGE}, 1025");
            // The next key, and its latest version.
            let types = "text, bigint, integer";
            let name = format!("latest, {order}, {after}");
            add(name, types, LATEST[n], values, 2.0 * PAGE + 1.0);
        }
    }
    let one = format!("'{}', 1025", id(40));
    add("one".into(), "uuid, integer", DEFINITION, one.clone(), 1.0);
    let types = "uuid, integer";
    add("content".into(), types, CONTENT, one, 2.0);
    let place = format!("'{}'", id(40));
    add("place".into(), "uuid", PLACE, place, 1.0);
    add("file".into(), "uuid", FILE, format!("'{}'", id(40)), 2.0);

    let mut small = Vec::new();
    for before in [0, 1, 2, 5, 20, 50, 100, 1_000] {
        for kind in [
            Kind::Mixed,
            Kind::AllOfOne,
            Kind::AllDifferent,
            Kind::Tenants,
        ] {
            for is_vacuumed in [true, false] {
                small.push(Small {
                    name: format!("{before} of {kind:?}, vacuumed: {is_vacuumed}"),
                    rows: rows(1, before, kind),
                    large: rows(before + 1, ALL, Kind::Mixed),
                    is_vacuumed,
                });
            }
        }
    }
    let show = std::env::var_os("AGATA_SHOW_PLANS").is_some();
    let mut wrong = Vec::new();
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        // An automatic ANALYZE would make the server forget all plans.
        pool.execute("ALTER TABLE deployment SET (autovacuum_enabled = off)")
            .await
            .expect("no autovacuum");
        let mut found = with_old_plans(&pool, &prepared, &TABLES, &small).await;
        found.push(("all", with_new_plans(&pool, &prepared, &TABLES).await));
        for (small, found) in found {
            for ((name, most), done) in names.iter().zip(found) {
                let Done {
                    plan,
                    buffers,
                    rows,
                } = done;
                if show {
                    println!("{small} | {name}: {rows} rows, {buffers} buffers");
                }
                if rows > *most || buffers > 6.0 * most + 50.0 || plan.contains("Seq Scan") {
                    wrong.push(format!(
                        "after {small}: {name}: {rows} rows of {most}, {buffers} buffers\n{plan}"
                    ));
                }
            }
        }
        pool.close().await;
    })
    .await;
    let count = wrong.len();
    wrong.truncate(4);
    assert!(
        wrong.is_empty(),
        "{count} wrong plans:\n{}",
        wrong.join("\n\n")
    );
}

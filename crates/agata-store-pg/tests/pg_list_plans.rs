//! What the statements of the lists read (ADR-0068). This is a file of its own, because
//! tests that create schemas next to it would make the server forget the old plans.

mod common;

use agata_store_pg::list::*;
use agata_store_pg::read::INSTANCE;
use agata_store_pg::{Pool, connect, migrate};
use common::{Done, Prepared, Small, with_new_plans, with_old_plans, with_schema};
use sqlx::AssertSqlSafe;

/// A page, with the row that tells whether there are more.
const PAGE: f64 = 101.0;

/// The versions of the process `many`.
const VERSIONS: f64 = 50.0;

/// Instances that run, and as many that have ended.
const ALL: u32 = 100_000;

const TABLES: [&str; 6] = [
    "process_instance",
    "hist_process_instance_open",
    "element_instance",
    "user_task",
    "external_task",
    "job",
];

async fn sql(pool: &Pool, statement: String) {
    sqlx::raw_sql(AssertSqlSafe(statement))
        .execute(pool)
        .await
        .expect("SQL");
}

/// The ID with this number. They are in the order of the numbers.
fn id(n: u32) -> String {
    format!("019b0000-0000-7000-8000-{n:012x}")
}

/// The definitions: 0 is the only version of `few`, the others are those of `many`.
fn definition(n: u32) -> String {
    format!("019a0000-0000-7000-8000-{n:012x}")
}

/// What is special about the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mixed,
    /// No job or external task is without retries.
    NothingFailed,
    AllFailed,
    /// All instances belong to one version, and all tasks and jobs to one instance.
    AllOfOne,
    /// Half of the user tasks have candidates and no assignee, and the others an assignee.
    Candidates,
}

/// Adds two instances for each `n` from `from` to `to`: the even ID runs, and the odd one has
/// ended. Each running one has a user task, an external task and a job.
///
/// Almost all belong together: `many`, the business key `same`, the assignee `busy`, the
/// state `completed`, the topic `t`. The others are among the oldest: `few`, `rare`,
/// `terminated`, stuck and unassigned ones. One instance has a tenth of all tasks and jobs,
/// all without retries, and another tenth of the instances has a failed task. A tenth of the
/// user tasks has candidates and no assignee. Between them are the jobs of failed starts, whose
/// instances do not exist: they must not be read for the list of failed instances.
fn rows(from: u32, to: u32, kind: Kind) -> String {
    let id = |n: &str| format!("('019b0000-0000-7000-8000-' || lpad(to_hex({n}), 12, '0'))::uuid");
    let (even, odd) = (id("2 * n"), id("2 * n + 1"));
    let (instance, definition) = match kind {
        Kind::AllOfOne => (id("2"), "1"),
        _ => (
            format!(
                "CASE WHEN n > 20 AND n % 10 = 3 THEN {} ELSE {even} END",
                id("40")
            ),
            "CASE WHEN n <= 3 THEN 0 ELSE 1 + n % 50 END",
        ),
    };
    let definition =
        format!("('019a0000-0000-7000-8000-' || lpad(to_hex({definition}), 12, '0'))::uuid");
    let (failed_task, failed_job) = match kind {
        Kind::NothingFailed => ("false", "false"),
        Kind::AllFailed => ("true", "true"),
        _ => ("n % 10 IN (3, 4)", "n % 10 = 3"),
    };
    let failed_start = kind != Kind::NothingFailed;
    // Whether a task has candidates, and whether nobody.
    let (candidates, nobody) = match kind {
        Kind::Candidates => ("n % 2 = 0", "false"),
        _ => ("n > 6 AND n % 10 = 7", "n <= 3"),
    };
    let business = "CASE WHEN n <= 3 THEN 'rare' ELSE 'same' END";
    let all = format!("generate_series({from}, {to}) n");
    format!(
        "INSERT INTO process_instance (id, definition_id, business_key, root_instance_id, state,
             stuck, variables_size, variables_json_size)
         SELECT {even}, {definition}, {business}, {even}, 'active', n <= 3, 0, 0 FROM {all};
         INSERT INTO hist_process_instance (id, definition_id, definition_key,
             definition_version, business_key, root_instance_id, state, started_at)
         SELECT {even}, {definition}, 'k', 1, {business}, {even}, 'active', now() FROM {all};
         INSERT INTO hist_process_instance (id, definition_id, definition_key,
             definition_version, business_key, root_instance_id, state, started_at, ended_at)
         SELECT {odd}, {definition}, 'k', 1, {business}, {odd},
             CASE WHEN n <= 3 THEN 'terminated' ELSE 'completed' END, now(), now() FROM {all};
         INSERT INTO user_task (id, process_instance_id, element_id, definition_id, assignee,
             candidate_users, candidate_groups, not_set)
         SELECT {even}, {instance}, 'e', {definition},
             CASE WHEN {nobody} OR {candidates} THEN NULL WHEN n <= 6 THEN 'rare'
                 ELSE 'busy' END,
             CASE WHEN {candidates} THEN '{{ann}}'::text[] ELSE '{{}}' END, '{{}}', '{{}}'
         FROM {all};
         INSERT INTO external_task (id, topic, process_instance_id, element_id, definition_id,
             definition_key, retries, not_set)
         SELECT {even}, CASE WHEN n <= 6 THEN 'rare' ELSE 't' END, {instance}, 'e',
             {definition}, 'k', CASE WHEN {failed_task} THEN 0 WHEN n % 2 = 0 THEN 1 END,
             '{{}}'
         FROM {all};
         INSERT INTO job (id, kind, process_instance_id, element_instance_id, definition_id,
             retries)
         SELECT {even}, 'async', {instance}, {even}, {definition},
             CASE WHEN {failed_job} THEN 0 ELSE 3 END
         FROM {all};
         INSERT INTO job (id, kind, process_instance_id, definition_id, planned_at, retries,
             payload)
         SELECT {odd}, 'timer_start', {odd}, {definition}, now() + n * interval '1 second', 0,
             jsonb_build_object('element', 'S')
         FROM {all} WHERE {failed_start};"
    )
}

/// A list with a filter.
struct List {
    name: String,
    statements: &'static [&'static str; 2],
    /// Of the parameters after the first two.
    types: &'static str,
    values: String,
    /// The most rows that it may read.
    most: f64,
}

/// Every list with every filter and allowed combination, with a value that almost all rows
/// have and one that almost none has.
fn lists() -> Vec<List> {
    let mut lists = Vec::new();
    let mut add = |name: &str, statements, types, values: String, most| {
        lists.push(List {
            name: name.into(),
            statements,
            types,
            values,
            most,
        });
    };
    // Each entry is found in one of two tables, and then come its rows in both and its
    // definition.
    let own = 3.0 * PAGE;
    for (state, states) in [
        ("all", "true, '{completed,terminated}'"),
        ("active", "true, '{}'"),
        ("completed", "false, '{completed}'"),
        ("terminated", "false, '{terminated}'"),
    ] {
        let name = |filter: &str| format!("instances, {filter}, {state}");
        let most = 3.0 * PAGE + own;
        add(
            &name("any"),
            &BY_STATE,
            "boolean, text[]",
            states.into(),
            most,
        );
        for key in ["same", "rare", "none"] {
            let values = format!("{states}, '{key}'");
            let types = "boolean, text[], text";
            add(&name(key), &BY_BUSINESS_KEY, types, values, most);
        }
        for n in [0, 1, 99] {
            let values = format!("{states}, '{}'", definition(n));
            let name = name(&format!("definition {n}"));
            let types = "boolean, text[], uuid";
            add(&name, &BY_DEFINITION, types, values, most + 3.0);
        }
        // Each version is looked at once for each table and state, and then at most a page
        // of each one is read.
        for (key, versions) in [("many", VERSIONS), ("few", 1.0), ("none", 0.0)] {
            let values = format!("{states}, '{key}'");
            let types = "boolean, text[], text";
            let most = versions * (4.0 + 3.0 * PAGE) + own;
            add(&name(key), &BY_KEY, types, values, most);
        }
    }
    add("instances, stuck", &STUCK, "", String::new(), PAGE + own);
    // Each step looks at both tables.
    add(
        "instances, failed",
        &FAILED,
        "",
        String::new(),
        3.0 * PAGE + own,
    );

    let (large, small, none) = (id(40), id(4), id(41));
    let instances = [("large", large), ("small", small), ("none", none)];
    // Each task with its definition, and each job also with its element.
    let most = 3.0 * PAGE;
    for (kind, all, of_instance) in [
        (
            "external tasks",
            &EXTERNAL_TASKS,
            &EXTERNAL_TASKS_OF_INSTANCE,
        ),
        (
            "external tasks, failed",
            &FAILED_TASKS,
            &FAILED_TASKS_OF_INSTANCE,
        ),
        ("jobs", &JOBS, &JOBS_OF_INSTANCE),
        ("jobs, failed", &FAILED_JOBS, &FAILED_JOBS_OF_INSTANCE),
    ] {
        add(kind, all, "", String::new(), most);
        for (name, instance) in &instances {
            let name = format!("{kind}, instance {name}");
            add(&name, of_instance, "uuid", format!("'{instance}'"), most);
        }
    }
    for topic in ["t", "rare", "none"] {
        let name = format!("external tasks, failed, topic {topic}");
        add(
            &name,
            &FAILED_TASKS_OF_TOPIC,
            "text",
            format!("'{topic}'"),
            most,
        );
    }
    let user_task = "uuid, bigint";
    add(
        "user tasks",
        &USER_TASKS,
        user_task,
        "NULL, 1000000".into(),
        most,
    );
    add(
        "user tasks, unassigned",
        &UNASSIGNED,
        user_task,
        "NULL, 1000000".into(),
        most,
    );
    for (name, instance) in &instances {
        let name = format!("user tasks, instance {name}");
        let values = format!("'{instance}', 1000000");
        add(&name, &USER_TASKS_OF_INSTANCE, user_task, values, most);
    }
    for user in ["busy", "rare", "none"] {
        let name = format!("user tasks, assignee {user}");
        let values = format!("'{user}', 1000000");
        add(&name, &USER_TASKS_OF_ASSIGNEE, "text, bigint", values, most);
    }
    // Not a list, but it finds an instance in the same two tables. The ID of a late page is
    // that of one.
    add("one instance", &ONE, "", String::new(), 5.0);
    lists
}

/// It needs only the first parameter.
const ONE: [&str; 2] = [INSTANCE; 2];

/// Each statement in both orders, for the first page and for a late one, reads a bounded
/// number of rows of 100,000 instances that run and 100,000 that have ended, also with a
/// plan that was made for small tables. `AGATA_SHOW_PLANS=1` shows the numbers.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_page_reads_few_rows_of_large_tables() {
    let lists = lists();
    let mut names = Vec::new();
    let mut prepared = Vec::new();
    for list in &lists {
        let first = ["ffffffff-ffff-ffff-ffff-ffffffffffff", &id(0)].map(str::to_owned);
        for (order, (statement, first)) in list.statements.iter().zip(first).enumerate() {
            // One that runs, and one that has ended.
            let late = if order == 0 {
                id(ALL / 5)
            } else {
                id(ALL / 5 * 9 + 1)
            };
            for (page, after) in [("first", first), ("late", late)] {
                names.push((
                    list,
                    format!("{}, {}, {page}", list.name, ["desc", "asc"][order]),
                ));
                let more = |text: &str| match text {
                    "" => String::new(),
                    text => format!(", {text}"),
                };
                let types = format!("uuid, bigint{}", more(list.types));
                prepared.push(Prepared {
                    types: types.leak(),
                    statement,
                    values: format!("'{after}', {PAGE}{}", more(&list.values)),
                });
            }
        }
    }
    let show = std::env::var_os("AGATA_SHOW_PLANS").is_some();
    let mut all_small = Vec::new();
    for before in [0, 1, 2, 5, 20, 50, 100, 1_000] {
        for kind in [
            Kind::Mixed,
            Kind::NothingFailed,
            Kind::AllFailed,
            Kind::AllOfOne,
            Kind::Candidates,
        ] {
            for is_vacuumed in [true, false] {
                if before > 0 || kind == Kind::Mixed {
                    all_small.push(Small {
                        name: format!("{before} of {kind:?}, vacuumed: {is_vacuumed}"),
                        rows: rows(1, before, kind),
                        large: rows(before + 1, ALL, Kind::Mixed),
                        is_vacuumed,
                    });
                }
            }
        }
    }
    let mut wrong = Vec::new();
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        let (deployment, resource) = (id(1), id(2));
        sql(
            &pool,
            format!(
                // An automatic ANALYZE would make the server forget all plans.
                "ALTER TABLE process_definition SET (autovacuum_enabled = off);
                 INSERT INTO deployment (id, name) VALUES ('{deployment}', 'd');
                 INSERT INTO resource VALUES ('{resource}', '{deployment}', 'r', '', '');
                 INSERT INTO process_definition (id, key, version, deployment_id,
                     resource_id, compiled, compiled_format)
                 SELECT ('019a0000-0000-7000-8000-' || lpad(to_hex(n), 12, '0'))::uuid,
                     CASE WHEN n = 0 THEN 'few' ELSE 'many' END, n, '{deployment}',
                     '{resource}', '', 1
                 FROM generate_series(0, {VERSIONS}) n;"
            ),
        )
        .await;
        let mut found = with_old_plans(&pool, &prepared, &TABLES, &all_small).await;
        // Plans that know the large tables.
        let new = with_new_plans(&pool, &prepared, &TABLES).await;
        found.push(("all", new));
        for (small, found) in found {
            for ((list, name), done) in names.iter().zip(found) {
                let Done {
                    plan,
                    buffers,
                    rows,
                } = done;
                if show {
                    println!("{small} | {name}: {rows} rows, {buffers} buffers");
                }
                // An index has at most four levels here, and rows of a page are apart.
                if rows > list.most || buffers > 6.0 * list.most + 50.0 || plan.contains("Seq Scan")
                {
                    let most = list.most;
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
    if show {
        for wrong in &wrong {
            println!("WRONG {}", wrong.lines().next().unwrap_or_default());
        }
    }
    wrong.truncate(4);
    assert!(
        wrong.is_empty(),
        "{count} wrong plans:\n{}",
        wrong.join("\n\n")
    );
}

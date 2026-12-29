//! Deploying models and loading their definitions (DEP-1, DEP-2, DEP-6).

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/models.rs"]
mod models;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agata_engine::core::{DecodeError, Definition};
use agata_engine::expr::ExprOptions;
use agata_engine::runtime::{
    DefinitionVersion, Definitions, DeployError, DeploymentOptions, Deployments, LoadError,
    MAX_CACHED_MEMORY, MAX_DEFINITION_MEMORY, NewDeployment,
};
use agata_engine::{Clock, SystemClock};
use agata_model::{ParseOptions, parse_bpmn};
use agata_store_pg::definition::{INSERT, lock_deployments};
use agata_store_pg::{Pool, StoreConfig, connect, migrate};
use database::{forward, plain_connection, with_schema};
use models::{body, deployment, document, file, large, simple};
use sqlx::migrate::Migrate;
use sqlx::{AssertSqlSafe, Connection};
use uuid::Uuid;

/// For what has to happen at some time, also on a busy machine. Only a mistake
/// takes this long.
const PATIENT: Duration = Duration::from_secs(60);

/// Runs a test with all tables and a pool of two connections, both of them open.
async fn with_store(test: impl AsyncFnOnce(Pool, StoreConfig)) {
    with_schema(async |config| {
        let config = StoreConfig {
            max_connections: 2,
            ..config
        };
        migrate(&config).await.expect("the tables");
        let pool = open(&config).await;
        test(pool.clone(), config).await;
        pool.close().await;
    })
    .await;
}

/// A pool with all its connections open, so that no test measures how long it
/// takes to open one.
async fn open(config: &StoreConfig) -> Pool {
    let pool = connect(config).await.expect("a pool");
    let mut all = Vec::new();
    for _ in 0..config.max_connections {
        all.push(pool.acquire().await.expect("a connection"));
    }
    pool
}

fn patient() -> DeploymentOptions {
    DeploymentOptions {
        max_wait: PATIENT,
        ..DeploymentOptions::default()
    }
}

fn node(pool: &Pool) -> Deployments {
    node_with(pool, patient())
}

/// Waits until `count` transactions wait for the lock of deployments.
async fn until_waiting(pool: &Pool, count: i64) {
    until(
        pool,
        count,
        "locktype = 'advisory' AND classid = 174750209
         AND objid = current_schema()::regnamespace::oid",
    )
    .await;
}

/// Waits until `count` locks of this kind are asked for and not there.
async fn until(pool: &Pool, count: i64, lock: &str) {
    let query = format!("SELECT count(*) FROM pg_locks WHERE NOT granted AND {lock}");
    let start = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(AssertSqlSafe(query.clone()))
            .fetch_one(pool)
            .await
            .expect("a number");
        if waiting == count {
            return;
        }
        assert!(
            start.elapsed() < PATIENT,
            "{waiting} instead of {count} wait"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn node_with(pool: &Pool, options: DeploymentOptions) -> Deployments {
    Deployments::new(pool.clone(), Arc::new(SystemClock), options)
}

fn definitions(pool: &Pool) -> Definitions {
    Definitions::new(pool.clone(), ExprOptions::default(), MAX_CACHED_MEMORY)
}

async fn deploy_one(pool: &Pool, xml: &str) -> Uuid {
    let new = deployment(vec![file("f.bpmn", xml)]);
    let deployed = node(pool).deploy(new).await.expect("deployed");
    deployed.definitions[0].id
}

async fn count(pool: &Pool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM deployment), (SELECT count(*) FROM resource),
                (SELECT count(*) FROM process_definition)",
    )
    .fetch_one(pool)
    .await
    .expect("the numbers")
}

/// What the parser and compiler make of a process, without storing it.
fn compiled(xml: &str) -> Definition {
    let mut parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("valid");
    let process = parsed.processes.remove(0);
    let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
    definition
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn files_and_processes_are_stored_and_loaded() {
    with_store(async |pool, _| {
        // A byte order mark and CRLF are part of the original.
        let two = format!(
            "\u{feff}{}",
            document(&[("A", &body("A", "${user}")), ("B", &body("B", "${a.b()}"))])
                .replace('\n', "\r\n")
        );
        let tagged = simple("C").replace(
            "<bpmn:process",
            r#"<bpmn:process name="Näme" camunda:versionTag="v1" camunda:historyTimeToLive="P30D""#,
        );
        let new = deployment(vec![
            file("two.bpmn", two.as_str()),
            file("ordner/ü.bpmn", tagged.as_str()),
        ]);
        let deployed = node(&pool).deploy(new).await.expect("deployed");
        let found: Vec<_> = deployed
            .definitions
            .iter()
            .map(|d| (d.key.as_str(), d.version, d.file.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("A", 1, "two.bpmn"),
                ("B", 1, "two.bpmn"),
                ("C", 1, "ordner/ü.bpmn")
            ]
        );
        assert_eq!(deployed.warnings.len(), 1);
        assert_eq!(deployed.warnings[0].file, "two.bpmn");

        let files: Vec<(String, Vec<u8>, bool)> = sqlx::query_as(
            "SELECT name, content, sha256 = sha256(content) FROM resource
             WHERE deployment_id = $1 ORDER BY id",
        )
        .bind(deployed.id)
        .fetch_all(&pool)
        .await
        .expect("the files");
        assert_eq!(
            files,
            [
                ("two.bpmn".into(), two.into_bytes(), true),
                ("ordner/ü.bpmn".into(), tagged.clone().into_bytes(), true)
            ]
        );
        type Row = (Option<String>, Option<String>, Option<i32>, bool, bool);
        let row: Row = sqlx::query_as(
            "SELECT d.name, d.version_tag, extract(day FROM history_ttl)::int4,
                    d.tenant_id IS NULL AND NOT suspended AND compiled_format = 1,
                    r.name = 'ordner/ü.bpmn' AND d.created_at = p.created_at
                        AND abs(extract(epoch FROM p.created_at - now())) < 60
             FROM process_definition d JOIN resource r ON r.id = d.resource_id
             JOIN deployment p ON p.id = d.deployment_id WHERE d.id = $1",
        )
        .bind(deployed.definitions[2].id)
        .fetch_one(&pool)
        .await
        .expect("the definition");
        assert_eq!(
            row,
            (Some("Näme".into()), Some("v1".into()), Some(30), true, true)
        );

        let loaded = definitions(&pool).get(deployed.definitions[2].id).await;
        assert_eq!(
            loaded.expect("loaded").process(),
            compiled(&tagged).process()
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_file_with_an_error_stores_nothing() {
    with_store(async |pool, _| {
        let new = deployment(vec![
            file("good.bpmn", simple("P")),
            file("bad.bpmn", document(&[("Q", &body("Q", "= 1 +"))])),
        ]);
        let result = node(&pool).deploy(new).await;
        assert!(
            matches!(result, Err(DeployError::Rejected(_))),
            "{result:?}"
        );
        assert_eq!(count(&pool).await, (0, 0, 0));
    })
    .await;
}

/// Finding duplicates is DEP-4, which comes later.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_unchanged_file_is_a_new_version() {
    with_store(async |pool, _| {
        let definitions = definitions(&pool);
        assert_eq!(definitions.latest("P").await.expect("no error"), None);
        let mut last = None;
        for version in 1..=3 {
            let id = deploy_one(&pool, &simple("P")).await;
            // Asked again every time, and other keys do not count.
            deploy_one(&pool, &simple("P2")).await;
            let latest = definitions.latest("P").await.expect("no error");
            assert_eq!(latest, Some(DefinitionVersion { id, version }));
            last = Some(id);
        }
        // One of a tenant is no version of this key, and never the latest.
        sqlx::query("UPDATE process_definition SET tenant_id = 't' WHERE id = $1")
            .bind(last)
            .execute(&pool)
            .await
            .expect("changed");
        let latest = definitions.latest("P").await.expect("no error");
        assert_eq!(latest.map(|d| d.version), Some(2));
        assert_eq!(definitions.latest("P\0").await.expect("no error"), None);
    })
    .await;
}

/// Two nodes with two connections each.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs PostgreSQL"]
async fn deployments_at_once_get_different_versions() {
    with_store(async |pool, config| {
        let other = open(&config).await;
        let options = DeploymentOptions {
            max_waiting: 25,
            ..patient()
        };
        let nodes = [
            node_with(&pool, options.clone()),
            node_with(&other, options),
        ];
        let all: Vec<_> = (0..50)
            .map(|i| {
                let node = nodes[i % 2].clone();
                let new = deployment(vec![
                    file("p", simple("P")),
                    file("q", simple(&format!("Q{}", i % 5))),
                ]);
                tokio::spawn(async move { node.deploy(new).await })
            })
            .collect();
        // Everybody else still gets a connection.
        for _ in 0..20 {
            let ask = sqlx::query("SELECT 1").execute(&pool);
            let answer = tokio::time::timeout(PATIENT, ask).await;
            answer.expect("in time").expect("an answer");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut versions = Vec::new();
        for deployed in all {
            let deployed = deployed.await.expect("no panic").expect("deployed");
            versions.push(deployed.definitions[0].version);
        }
        versions.sort_unstable();
        assert_eq!(versions, (1..=50).collect::<Vec<_>>());
        assert_eq!(count(&pool).await, (50, 100, 100));
        // The IDs and times have the order of the versions.
        let wrong: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM process_definition a JOIN process_definition b
             ON a.key = b.key AND a.version < b.version
                AND (a.id >= b.id OR a.created_at > b.created_at)",
        )
        .fetch_one(&pool)
        .await
        .expect("a number");
        assert_eq!(wrong, 0);
        other.close().await;
    })
    .await;
}

fn one() -> NewDeployment {
    deployment(vec![file("f", simple("P"))])
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn waiting_deployments_need_one_connection_and_have_a_limit() {
    with_store(async |pool, config| {
        let other = open(&config).await;
        let mut holder = other.begin().await.expect("a transaction");
        assert!(
            lock_deployments(&mut holder, PATIENT)
                .await
                .expect("a lock")
        );

        let node = node(&pool);
        // One has its turn, and four wait for theirs.
        let waiting: Vec<_> = (0..5)
            .map(|_| {
                let node = node.clone();
                tokio::spawn(async move { node.deploy(one()).await })
            })
            .collect();
        until_waiting(&other, 1).await;
        let result = node.deploy(one()).await;
        assert!(matches!(result, Err(DeployError::Busy)), "{result:?}");
        // One of two is free, or this waits until the end.
        let free = tokio::time::timeout(PATIENT, pool.acquire()).await;
        drop(free.expect("in time").expect("a connection"));

        holder.rollback().await.expect("free");
        for result in waiting {
            result.await.expect("no panic").expect("deployed");
        }
        // Their places are free again.
        let deployed = node.deploy(one()).await.expect("deployed");
        assert_eq!(deployed.definitions[0].version, 6);
        other.close().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn waiting_has_an_end() {
    with_store(async |pool, config| {
        let other = open(&config).await;
        let mut holder = other.begin().await.expect("a transaction");
        assert!(
            lock_deployments(&mut holder, PATIENT)
                .await
                .expect("a lock")
        );

        let options = DeploymentOptions {
            max_wait: Duration::from_millis(300),
            ..DeploymentOptions::default()
        };
        let result = node_with(&pool, options).deploy(one()).await;
        assert!(matches!(result, Err(DeployError::Busy)), "{result:?}");
        assert_eq!(count(&pool).await, (0, 0, 0));

        // The time limit for statements can be the shorter one.
        let mut transaction = pool.begin().await.expect("a transaction");
        sqlx::raw_sql("SET LOCAL statement_timeout = '1s'")
            .execute(&mut *transaction)
            .await
            .expect("set");
        let locked = lock_deployments(&mut transaction, PATIENT).await;
        assert!(!locked.expect("only too late"));
        transaction.rollback().await.expect("the end");

        holder.rollback().await.expect("free");
        node(&pool).deploy(one()).await.expect("deployed");
        other.close().await;
    })
    .await;
}

/// The limit for waiting does not reach the statements after it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_lock_leaves_no_time_limit_behind() {
    with_store(async |pool, _| {
        let mut transaction = pool.begin().await.expect("a transaction");
        assert!(
            lock_deployments(&mut transaction, PATIENT)
                .await
                .expect("a lock")
        );
        let limit: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
            .fetch_one(&mut *transaction)
            .await
            .expect("a setting");
        assert_eq!(limit, "0");
        transaction.rollback().await.expect("the end");
    })
    .await;
}

/// Something else has locked a table: once the server ends the statement, and
/// once the node does not wait for the server any more.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn storing_has_a_time_limit() {
    with_store(async |pool, config| {
        let options: sqlx::postgres::PgConnectOptions =
            config.database_url.parse().expect("a database URL");
        let options = options.options([
            ("search_path", config.schema.as_str()),
            ("statement_timeout", "1s"),
        ]);
        let short = Pool::connect_with(options).await.expect("a pool");
        let silent = DeploymentOptions {
            max_wait: Duration::from_secs(5),
            max_store: Duration::from_millis(100),
            ..DeploymentOptions::default()
        };
        for node in [node(&short), node_with(&pool, silent)] {
            let mut holder = plain_connection().await;
            let lock = format!("BEGIN; LOCK TABLE {}.resource", config.schema);
            let lock = sqlx::raw_sql(AssertSqlSafe(lock));
            lock.execute(&mut holder).await.expect("locked");
            let result = node.deploy(one()).await;
            assert!(matches!(result, Err(DeployError::Timeout)), "{result:?}");
            holder.close().await.expect("free");
        }
        let deployed = self::node(&pool).deploy(one()).await.expect("deployed");
        assert_eq!(deployed.definitions[0].version, 1, "nothing was stored");
        short.close().await;
    })
    .await;
}

/// A deployment has its turn when the caller gives up.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_caller_that_gives_up_does_not_stop_the_queue() {
    with_store(async |pool, config| {
        let other = open(&config).await;
        let mut holder = other.begin().await.expect("a transaction");
        assert!(
            lock_deployments(&mut holder, PATIENT)
                .await
                .expect("a lock")
        );
        let node = node(&pool);
        // The first one waits for the lock, the second one for its turn.
        let first = node.clone();
        let first = tokio::spawn(async move { first.deploy(one()).await });
        until_waiting(&other, 1).await;
        first.abort();
        let second = tokio::time::timeout(Duration::from_millis(50), node.deploy(one())).await;
        assert!(second.is_err(), "it waits");
        holder.rollback().await.expect("free");
        let deployed = node.deploy(one()).await.expect("deployed");
        assert_eq!(deployed.definitions[0].version, 2);
        other.close().await;
    })
    .await;
}

/// The clock is read under the lock.
struct BrokenClock;

impl Clock for BrokenClock {
    fn now(&self) -> jiff::Timestamp {
        panic!("on purpose")
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_panic_frees_the_lock_and_the_turn() {
    with_store(async |pool, _| {
        let broken = Deployments::new(pool.clone(), Arc::new(BrokenClock), patient());
        for _ in 0..2 {
            let result = broken.deploy(one()).await;
            assert!(matches!(result, Err(DeployError::Lost)), "{result:?}");
        }
        let deployed = node(&pool).deploy(one()).await.expect("deployed");
        assert_eq!(deployed.definitions[0].version, 1);
    })
    .await;
}

/// Neither the deployments of another schema nor migrations wait for these.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_lock_belongs_to_the_schema() {
    with_store(async |pool, _| {
        let mut holder = pool.begin().await.expect("a transaction");
        assert!(
            lock_deployments(&mut holder, PATIENT)
                .await
                .expect("a lock")
        );
        let mut migrating = plain_connection().await;
        let lock = tokio::time::timeout(PATIENT, migrating.lock()).await;
        lock.expect("in time").expect("the lock of sqlx");
        // The lock of sqlx is for the whole database, so others wait for it here.
        migrating.unlock().await.expect("free");
        with_store(async |pool, _| {
            deploy_one(&pool, &simple("P")).await;
        })
        .await;
        holder.rollback().await.expect("free");
    })
    .await;
}

/// The server gets another word instead of `COMMIT`.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_failed_commit_has_an_unknown_result_and_frees_the_lock() {
    with_store(async |pool, config| {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await;
        let listener = listener.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let proxy = tokio::spawn(forward(listener, "COMMIT", "BROKEN"));
        let options: sqlx::postgres::PgConnectOptions =
            config.database_url.parse().expect("a database URL");
        let options = options
            .host("127.0.0.1")
            .port(port)
            .options([("search_path", config.schema.as_str())]);
        let broken = Pool::connect_with(options).await.expect("a pool");
        let new = || deployment(vec![file("f", simple("P"))]);
        let result = node(&broken).deploy(new()).await;
        assert!(
            matches!(result, Err(DeployError::UnknownResult)),
            "{result:?}"
        );
        let deployed = node(&pool).deploy(new()).await.expect("the lock is free");
        assert_eq!(deployed.definitions[0].version, 1);
        proxy.abort();
    })
    .await;
}

/// Under the lock, the number of definitions must not matter.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_next_version_is_found_with_an_index() {
    with_store(async |pool, _| {
        deploy_one(&pool, &simple("P")).await;
        sqlx::query(
            "INSERT INTO process_definition
                 (id, key, version, deployment_id, resource_id, compiled, compiled_format)
             SELECT gen_random_uuid(), 'K' || n % 100, n, deployment_id, resource_id, '', 1
             FROM process_definition, generate_series(1, 20000) n",
        )
        .execute(&pool)
        .await
        .expect("many definitions");
        let mut transaction = pool.begin().await.expect("a transaction");
        for statement in [
            "ANALYZE process_definition".to_owned(),
            "SET LOCAL plan_cache_mode = force_generic_plan".to_owned(),
            format!("PREPARE deploy AS {INSERT}"),
        ] {
            sqlx::raw_sql(AssertSqlSafe(statement))
                .execute(&mut *transaction)
                .await
                .expect("prepared");
        }
        let explain = format!("EXPLAIN EXECUTE deploy ({})", ["NULL"; 14].join(", "));
        let plan: Vec<String> = sqlx::query_scalar(AssertSqlSafe(explain))
            .persistent(false)
            .fetch_all(&mut *transaction)
            .await
            .expect("a plan");
        let plan = plan.join("\n");
        assert!(plan.contains("process_definition_key_version"), "{plan}");
        assert!(!plan.contains("Seq Scan"), "{plan}");
        transaction.rollback().await.expect("the end");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_definition_is_cached_unless_it_is_too_large() {
    with_store(async |pool, _| {
        let id = deploy_one(&pool, &simple("P")).await;
        let cached = definitions(&pool);
        let (first, second) = tokio::join!(cached.get(id), cached.get(id));
        let first = first.expect("loaded");
        assert!(Arc::ptr_eq(&first, &second.expect("loaded")));
        let shared = cached.clone();
        assert!(Arc::ptr_eq(&first, &shared.get(id).await.expect("loaded")));

        // However small it should be, there is room for one of every size that can
        // be deployed.
        let small = Definitions::new(pool.clone(), ExprOptions::default(), 0);
        let first = small.get(id).await.expect("loaded");
        assert!(Arc::ptr_eq(&first, &small.get(id).await.expect("loaded")));

        // One that is stored all the same is used, but not kept.
        store_large(&pool, id, "${user}").await;
        let small = Definitions::new(pool, ExprOptions::default(), 0);
        let first = small.get(id).await.expect("loaded");
        assert!(first.memory() > MAX_DEFINITION_MEMORY);
        let second = small.get(id).await.expect("loaded");
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(first.process(), second.process());
    })
    .await;
}

/// Replaces the definition by one that no deployment accepts.
async fn store_large(pool: &Pool, id: Uuid, assignee: &str) {
    let nodes = large("P", 900_000).replace("${user}", assignee);
    let json = compiled(&document(&[("P", &nodes)]))
        .encode()
        .expect("stored")
        .json;
    sqlx::query("UPDATE process_definition SET compiled = $2 WHERE id = $1")
        .bind(id)
        .bind(json)
        .execute(pool)
        .await
        .expect("changed");
}

/// The zone and other settings of the deployment, not those of this node.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_definition_keeps_the_time_zone_of_its_deployment() {
    with_store(async |pool, _| {
        let mut options = patient();
        options.expressions.default_zone = "Europe/Berlin".parse().expect("a zone");
        options.expressions.strict_expressions = true;
        let zone = options.expressions.default_zone.clone();
        let deployed = node_with(&pool, options)
            .deploy(one())
            .await
            .expect("deployed");
        let mut options = ExprOptions {
            default_zone: "+05:00".parse().expect("a zone"),
            max_total_source: 1,
            ..ExprOptions::default()
        };
        options.limits.max_steps = 77;
        let definitions = Definitions::new(pool, options, MAX_CACHED_MEMORY);
        let id = deployed.definitions[0].id;
        let loaded = definitions.get(id).await.expect("loaded");
        assert_eq!(loaded.options().default_zone, zone);
        assert_eq!(loaded.options().limits.max_steps, 77);
        assert_eq!(loaded.process(), compiled(&simple("P")).process());
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn at_most_two_definitions_are_loaded_at_once() {
    with_store(async |pool, config| {
        let mut ids = Vec::new();
        for _ in 0..4 {
            ids.push(deploy_one(&pool, &simple("P")).await);
        }
        let config = StoreConfig {
            max_connections: 4,
            ..config
        };
        let node = open(&config).await;
        let definitions = definitions(&node);
        let mut holder = plain_connection().await;
        let table = format!("{}.process_definition", config.schema);
        let lock = sqlx::raw_sql(AssertSqlSafe(format!("BEGIN; LOCK TABLE {table}")));
        lock.execute(&mut holder).await.expect("locked");
        let loads: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let definitions = definitions.clone();
                tokio::spawn(async move { definitions.get(id).await })
            })
            .collect();
        let lock = format!("relation = '{table}'::regclass");
        until(&pool, 2, &lock).await;
        // A third one would come now.
        tokio::time::sleep(Duration::from_millis(100)).await;
        until(&pool, 2, &lock).await;
        assert_eq!(node.num_idle(), 2);
        holder.close().await.expect("free");
        for load in loads {
            load.await.expect("no panic").expect("loaded");
        }
        node.close().await;
    })
    .await;
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the log").extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    /// Collects what this thread logs from now on.
    fn start() -> (Self, tracing::subscriber::DefaultGuard) {
        let log = Self::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        (log, tracing::subscriber::set_default(subscriber))
    }

    /// The lines of this level.
    fn lines(&self, level: &str) -> Vec<String> {
        let text = String::from_utf8(self.0.lock().expect("the log").clone()).expect("text");
        let lines = text.lines().filter(|line| line.contains(level));
        lines.map(str::to_owned).collect()
    }
}

/// Changes the stored form of a definition.
async fn change(pool: &Pool, id: Uuid, from: &str, to: &str) {
    let changed = sqlx::query(
        "UPDATE process_definition
         SET compiled = convert_to(replace(convert_from(compiled, 'UTF8'), $2, $3), 'UTF8')
         WHERE id = $1 AND position($2 IN convert_from(compiled, 'UTF8')) > 0",
    )
    .bind(id)
    .bind(from)
    .bind(to)
    .execute(pool)
    .await
    .expect("changed");
    assert_eq!(changed.rows_affected(), 1, "{from}");
}

/// Such as one of a newer version, which this one cannot compile.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_expression_that_does_not_compile_is_logged_once() {
    with_store(async |pool, _| {
        let xml = document(&[("P", &body("P", "= secret_name"))]);
        let id = deploy_one(&pool, &xml).await;
        change(&pool, id, "secret_name\"", "secret_name +\"").await;
        let (log, _guard) = Log::start();
        let cached = definitions(&pool);
        let first = cached.get(id).await.expect("loaded");
        assert!(Arc::ptr_eq(&first, &cached.get(id).await.expect("kept")));
        // One that is loaded again and again is also named once.
        store_large(&pool, id, "= secret_name").await;
        change(&pool, id, "secret_name\"", "secret_name +\"").await;
        let uncached = Definitions::new(pool, ExprOptions::default(), 0);
        for _ in 0..3 {
            uncached.get(id).await.expect("loaded");
        }
        let lines = log.lines("WARN");
        assert_eq!(lines.len(), 2, "one for each node: {lines:#?}");
        let named = [&id.to_string(), "T_P", "feel-syntax", "line 2"];
        assert!(
            named.iter().all(|name| lines[0].contains(*name)),
            "{lines:#?}"
        );
        assert!(!lines[0].contains("secret_name"), "{lines:#?}");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_definition_that_cannot_be_loaded_stops_no_other() {
    with_store(async |pool, _| {
        let good = deploy_one(&pool, &simple("Good")).await;
        let mut broken = Vec::new();
        for _ in 0..6 {
            broken.push(deploy_one(&pool, &simple("P")).await);
        }
        change(&pool, broken[0], "\"timeZone\":\"", "\"timeZone\":\"Mars/").await;
        change(&pool, broken[1], "\"line\"", "\"secret_field\"").await;
        change(&pool, broken[2], "\"key\":\"P\"", "\"key\":\"Q\"").await;
        for (id, assignment) in [
            (broken[3], "compiled_format = 30000"),
            (broken[4], "tenant_id = 't'"),
            // One byte more than the limit.
            (
                broken[5],
                "compiled = convert_to(repeat(' ', 67108865), 'UTF8')",
            ),
        ] {
            let update = format!("UPDATE process_definition SET {assignment} WHERE id = $1");
            let update = sqlx::query(AssertSqlSafe(update)).bind(id);
            update.execute(&pool).await.expect("changed");
        }
        let (log, _guard) = Log::start();
        let definitions = definitions(&pool);
        for _ in 0..2 {
            let mut results = Vec::new();
            for id in &broken {
                results.push(definitions.get(*id).await.expect_err("broken"));
            }
            let cause = |i: usize| match &results[i] {
                LoadError::Unusable { id, cause } => {
                    assert_eq!(*id, broken[i]);
                    &**cause
                }
                other => panic!("{other:?}"),
            };
            assert!(matches!(cause(0), DecodeError::TimeZone(_)));
            assert!(matches!(cause(1), DecodeError::Json { .. }));
            assert!(matches!(cause(2), DecodeError::Damaged(_)));
            assert!(matches!(cause(3), DecodeError::Format { format: 30_000 }));
            assert!(matches!(results[4], LoadError::Tenant(id) if id == broken[4]));
            assert!(matches!(
                cause(5),
                DecodeError::TooLarge { len: 67_108_865 }
            ));
            definitions.get(good).await.expect("still works");
            for result in &results {
                let shown = format!("{result} {result:?}");
                assert!(!shown.contains("secret"), "{shown}");
            }
        }
        let unknown = definitions.get(Uuid::nil()).await;
        assert!(matches!(unknown, Err(LoadError::NotFound(_))));

        let lines = log.lines("ERROR");
        assert_eq!(lines.len(), 6, "each one once: {lines:#?}");
        assert!(lines[4].contains("tenant"), "{lines:#?}");
        assert!(lines[1].contains(&broken[1].to_string()), "{lines:#?}");
        assert!(!lines[1].contains("secret"), "{lines:#?}");

        // An error is not kept.
        change(&pool, broken[0], "Mars/", "").await;
        definitions.get(broken[0]).await.expect("repaired");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_lock_of_a_node_that_is_gone_is_free() {
    with_store(async |pool, _| {
        let id = deploy_one(&pool, &simple("P")).await;
        let mut killer = plain_connection().await;
        let mut held = pool.begin().await.expect("a transaction");
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *held)
            .await
            .expect("a number");
        assert!(lock_deployments(&mut held, PATIENT).await.expect("a lock"));
        sqlx::query("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .execute(&mut killer)
            .await
            .expect("ended");
        let deployed = node(&pool).deploy(one()).await.expect("deployed");
        assert_eq!(deployed.definitions[0].version, 2);
        definitions(&pool).get(id).await.expect("loaded");
        drop(held);
        killer.close().await.expect("closed");
    })
    .await;
}

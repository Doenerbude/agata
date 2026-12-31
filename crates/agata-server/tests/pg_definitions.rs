//! Process definitions in the REST API (API-2, ADR-0068, #120).

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use agata_engine::runtime::CommandOptions;
use agata_server::http::limits::Limits;
use common::*;
use serde_json::{Value, json};
use sqlx::Connection;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};

const LIST: &str = "/process-definitions";

const BODY: &str = r#"<bpmn:startEvent id="S"/>"#;

const MIB: usize = 1024 * 1024;

fn ids(page: &Value) -> Vec<String> {
    let items = page["items"].as_array().expect("a list");
    items.iter().map(|item| text(&item["id"])).collect()
}

/// The key and the version of each entry.
fn versions(items: &[Value]) -> Vec<(String, i64)> {
    let version = |item: &Value| item["version"].as_i64().expect("a number");
    let items = items.iter();
    items
        .map(|item| (text(&item["key"]), version(item)))
        .collect()
}

fn pairs(expected: &[(&str, i64)]) -> Vec<(String, i64)> {
    let expected = expected.iter();
    expected
        .map(|(key, version)| ((*key).to_owned(), *version))
        .collect()
}

impl Test {
    async fn deploy_as(&self, key: &str) -> String {
        let body = deployment(&document(key, BODY));
        text(&self.post("/deployments", &body).await.ok(201)["definitions"][0]["id"])
    }

    /// The entries of all pages of this size, with something done after each page.
    async fn walk(&self, path: &str, limit: usize, mut then: impl AsyncFnMut()) -> Vec<Value> {
        let (mut all, mut after) = (Vec::new(), String::new());
        loop {
            let mark = if path.contains('?') { '&' } else { '?' };
            let page = self.get(&format!("{path}{mark}limit={limit}{after}")).await;
            let mut page = page.ok(200);
            all.append(page["items"].as_array_mut().expect("a list"));
            assert!(all.len() < 3_000, "{path} has no end");
            match page.get("next") {
                Some(next) => after = format!("&after={}", text(next)),
                None => return all,
            }
            then().await;
        }
    }

    async fn all(&self, path: &str) -> Vec<Value> {
        self.walk(path, 100, async || {}).await
    }

    /// Adds definitions without a model: `$n` in the key and the version is a number from 1
    /// to `count`.
    async fn add(&self, key: &str, version: &str, count: u32) {
        self.sql(&format!(
            "INSERT INTO process_definition (id, key, version, deployment_id, resource_id,
                 compiled, compiled_format)
             SELECT gen_random_uuid(), {key}, {version}, r.deployment_id, r.id, '', 1
             FROM (SELECT * FROM resource LIMIT 1) r, generate_series(1, {count}) n"
        ))
        .await;
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn definitions_are_listed_with_all_versions_or_only_the_latest() {
    with_server(async |test| {
        assert_eq!(test.all(LIST).await, [json!(null); 0]);
        assert_eq!(test.all(&format!("{LIST}?latest=true")).await.len(), 0);
        let model = document("order", BODY).replace(
            "id=\"order\"",
            "id=\"order\" name=\"Größe &lt;b&gt;\" camunda:versionTag=\"v 1\"",
        );
        let deployed = test.post("/deployments", &deployment(&model)).await.ok(201);
        let first = text(&deployed["definitions"][0]["id"]);
        let other = test.deploy_as("invoice").await;
        let second = test.deploy_as("order").await;

        let all = test.all(LIST).await;
        let expected = pairs(&[("order", 2), ("invoice", 1), ("order", 1)]);
        assert_eq!(versions(&all), expected);
        assert_eq!(all[2]["id"], first.as_str());
        let oldest = test.all(&format!("{LIST}?order=asc")).await;
        assert_eq!(oldest.iter().rev().cloned().collect::<Vec<_>>(), all);

        let of_key = test.all(&format!("{LIST}?key=order")).await;
        assert_eq!(versions(&of_key), pairs(&[("order", 2), ("order", 1)]));
        let of_key = test.all(&format!("{LIST}?key=order&order=asc")).await;
        assert_eq!(versions(&of_key), pairs(&[("order", 1), ("order", 2)]));
        assert_eq!(test.all(&format!("{LIST}?key=Order")).await.len(), 0);

        // By key, from A to Z if nobody says something else.
        let latest = test.all(&format!("{LIST}?latest=true")).await;
        assert_eq!(versions(&latest), pairs(&[("invoice", 1), ("order", 2)]));
        assert_eq!(latest[0]["id"], other.as_str());
        assert_eq!(latest[1]["id"], second.as_str());
        let asc = test.all(&format!("{LIST}?latest=true&order=asc")).await;
        assert_eq!(asc, latest);
        let desc = test.all(&format!("{LIST}?latest=true&order=desc")).await;
        assert_eq!(desc.into_iter().rev().collect::<Vec<_>>(), latest);

        // One is the same as in a list, and says when its timer starts it.
        for item in &all {
            let one = format!("{LIST}/{}", text(&item["id"]));
            let mut expected = item.clone();
            expected["nextStartAt"] = json!(null);
            expected["removedStarts"] = json!(0);
            expected["messages"] = json!([]);
            expected["moreMessages"] = json!(false);
            assert_eq!(test.get(&one).await.ok(200), expected);
        }
        let one = &all[2];
        let created: String = sqlx::query_scalar(
            "SELECT to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS')
             FROM process_definition ORDER BY id LIMIT 1",
        )
        .fetch_one(&test.pool)
        .await
        .expect("a time");
        assert!(text(&one["createdAt"]).starts_with(&created), "{one}");
        let expected = json!({
            "id": first, "key": "order", "version": 1, "name": "Größe <b>",
            "versionTag": "v 1", "deploymentId": deployed["id"], "startable": true,
            "createdAt": one["createdAt"],
        });
        assert_eq!(*one, expected);
        assert_eq!(all[0]["name"], Value::Null);
        assert_eq!(all[0]["versionTag"], Value::Null);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn what_is_not_there_is_an_error() {
    with_server(async |test| {
        for path in ["", "/xml"] {
            test.get(&format!("{LIST}/{NOBODY}{path}"))
                .await
                .problem(404, "no-such-definition");
            test.get(&format!("{LIST}/1{path}"))
                .await
                .problem(400, "malformed-request");
        }
        for (query, code) in [
            ("key=a&latest=true", "filters-not-supported"),
            ("latest=false", "malformed-request"),
            ("latest=", "malformed-request"),
            ("key=", "malformed-request"),
            ("key=a%00", "malformed-request"),
            (&format!("key={}", "a".repeat(256)), "malformed-request"),
            ("version=1", "malformed-request"),
            ("limit=0", "malformed-request"),
            ("limit=101", "malformed-request"),
            ("order=name", "malformed-request"),
        ] {
            let answer = test.get(&format!("{LIST}?{query}")).await;
            answer.problem(400, code);
        }
    })
    .await;
}

/// A reader of the latest versions sees every process once, whatever is deployed between
/// two pages: a new version of one that was read, of one that was not, and a new process.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn pages_have_every_definition_once_while_others_are_deployed() {
    with_server(async |test| {
        let keys = ["a", "b", "c", "d", "e", "f", "g", "h"];
        for key in keys {
            test.deploy_as(key).await;
        }
        for order in ["asc", "desc"] {
            let mut n = 0;
            let deploy_all = async || {
                for key in keys {
                    test.deploy_as(key).await;
                }
                n += 1;
                test.deploy_as(&format!("new-{order}-{n}")).await;
            };
            let path = format!("{LIST}?latest=true&order={order}");
            let seen = test.walk(&path, 3, deploy_all).await;
            let seen: Vec<_> = seen.iter().map(|item| text(&item["key"])).collect();
            let once: BTreeSet<_> = seen.iter().cloned().collect();
            assert_eq!(once.len(), seen.len(), "{order}: none twice: {seen:?}");
            for key in keys {
                assert!(once.contains(key), "{order}: {key} was there: {seen:?}");
            }
            assert!(n >= 2, "{n} pages");

            for path in [
                format!("{LIST}?order={order}"),
                format!("{LIST}?key=a&order={order}"),
            ] {
                let there = test.all(&path).await;
                let seen = test.walk(&path, 2, async || _ = test.deploy_as("a").await);
                let seen = ids(&json!({"items": seen.await}));
                let once: BTreeSet<_> = seen.iter().cloned().collect();
                assert_eq!(once.len(), seen.len(), "{path}: none twice");
                for id in ids(&json!({"items": there})) {
                    assert!(once.contains(&id), "{path}: {id} was there");
                }
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn many_keys_and_many_versions_come_in_pages() {
    with_server(async |test| {
        test.deploy_as("order").await;
        test.add("'many'", "n", 1_000).await;
        test.add("'k' || n", "1", 1_000).await;
        for (query, count) in [("", 2_001), ("key=many", 1_000), ("latest=true", 1_002)] {
            for order in ["asc", "desc"] {
                let path = format!("{LIST}?order={order}&{query}");
                let page = test.get(&path).await.ok(200);
                assert_eq!(ids(&page).len(), 50, "{path}");
                let all = test.all(&path).await;
                let once: BTreeSet<_> = ids(&json!({"items": all})).into_iter().collect();
                assert_eq!((all.len(), once.len()), (count, count), "{path}");
                let versions = versions(&all);
                if query == "key=many" {
                    let mut numbers: Vec<_> = versions.iter().map(|(_, n)| *n).collect();
                    if order == "desc" {
                        numbers.reverse();
                    }
                    assert_eq!(numbers, (1..=1_000).collect::<Vec<_>>());
                } else if query == "latest=true" {
                    let many = versions.iter().find(|(key, _)| key == "many");
                    assert_eq!(many.expect("the process").1, 1_000);
                }
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_cursor_belongs_to_its_filter_and_needs_its_definition() {
    with_server(async |test| {
        for key in ["a", "a", "a", "b", "c"] {
            test.deploy_as(key).await;
        }
        let queries = ["order=desc", "key=a", "key=b", "latest=true", "order=asc"];
        for query in ["order=desc", "key=a", "latest=true"] {
            let path = format!("{LIST}?limit=1&{query}");
            let next = text(&test.get(&path).await.ok(200)["next"]);
            for other in queries {
                let answer = test.get(&format!("{LIST}?{other}&after={next}")).await;
                if other == query {
                    answer.ok(200);
                } else {
                    answer.problem(400, "invalid-cursor");
                }
            }
            // The same place, but of a definition that is gone or belongs to another key.
            // The order of all definitions needs only the ID.
            let b: String =
                sqlx::query_scalar("SELECT id::text FROM process_definition WHERE key = 'b'")
                    .fetch_one(&test.pool)
                    .await
                    .expect("an ID");
            for id in [NOBODY, &b] {
                let place = format!("{}{}", &next[..18], id.replace('-', ""));
                let answer = test.get(&format!("{path}&after={place}")).await;
                match (query, id) {
                    ("order=desc", _) => _ = answer.ok(200),
                    ("latest=true", id) if id != NOBODY => _ = answer.ok(200),
                    _ => _ = answer.problem(400, "invalid-cursor"),
                }
            }
        }
    })
    .await;
}

/// What this node cannot run is there all the same, and hides nothing.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn definitions_that_this_node_cannot_run_are_listed() {
    with_server(async |test| {
        let model = document("a", BODY).replace("id=\"a\"", "id=\"a\" name=\"Name\"");
        let mut a = Vec::new();
        for _ in 0..4 {
            let deployed = test.post("/deployments", &deployment(&model)).await.ok(201);
            a.push(text(&deployed["definitions"][0]["id"]));
        }
        let tenant = test.deploy_as("t").await;
        test.deploy_as("z").await;
        test.sql(&format!(
            "UPDATE process_definition SET compiled_format = 99 WHERE id = '{}';
             UPDATE process_definition SET compiled = 'damaged' WHERE id = '{}';
             UPDATE process_definition SET tenant_id = '{SECRET}', version_tag = '{SECRET}'
             WHERE id IN ('{}', '{tenant}')",
            a[1], a[0], a[3]
        ))
        .await;
        let versions_of = async |query: &str| versions(&test.all(&format!("{LIST}?{query}")).await);
        for order in ["asc", "desc"] {
            assert_eq!(versions_of(&format!("order={order}")).await.len(), 6);
            assert_eq!(versions_of(&format!("order={order}&key=a")).await.len(), 4);
            // The latest one that a start by key takes. One of a tenant does not hide it.
            let mut latest = versions_of(&format!("order={order}&latest=true")).await;
            latest.sort();
            assert_eq!(latest, pairs(&[("a", 3), ("t", 1), ("z", 1)]));
        }
        let one = async |id: &str| test.get(&format!("{LIST}/{id}")).await.ok(200);
        assert_eq!(one(&a[2]).await["startable"], true);
        assert_eq!(one(&a[1]).await["startable"], false);
        assert_eq!(one(&a[1]).await["name"], "Name");
        // Only loading it tells that it is damaged.
        assert_eq!(one(&a[0]).await["startable"], true);
        for id in [&a[3], &tenant] {
            let one = one(id).await;
            assert_eq!(one["startable"], false);
            assert_eq!(
                (&one["name"], &one["versionTag"]),
                (&Value::Null, &Value::Null)
            );
            test.get(&format!("{LIST}/{id}/xml"))
                .await
                .problem(503, "node-cannot-run");
        }
        // Everything that `startable` says is so.
        for id in &a {
            let start = test
                .post("/process-instances", &json!({"definitionId": id}))
                .await;
            assert_eq!(start.status == 201, *id == a[2], "{start:?}");
        }
        // The file of the others is as good as ever.
        for id in &a[..2] {
            assert_eq!(test.get(&format!("{LIST}/{id}/xml")).await.body, model);
        }

        // A row that cannot be read is left out, and the pages go on behind it.
        test.sql(&format!(
            "UPDATE process_definition SET created_at = 'infinity' WHERE id = '{}'",
            a[2]
        ))
        .await;
        for (query, count) in [("order=desc", 5), ("key=a", 3), ("latest=true", 2)] {
            for limit in [1, 2, 100] {
                let path = format!("{LIST}?{query}");
                let seen = test.walk(&path, limit, async || {}).await;
                assert_eq!(seen.len(), count, "{query}, {limit}");
            }
        }
        test.get(&format!("{LIST}/{}", a[2]))
            .await
            .problem(500, "internal-error");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn long_names_are_cut() {
    with_server(async |test| {
        let long = format!("x{}", "ä".repeat(30_000));
        let model =
            document("long", BODY).replace("id=\"long\"", &format!("id=\"long\" name=\"{long}\""));
        for _ in 0..50 {
            test.post("/deployments", &deployment(&model)).await.ok(201);
        }
        let page = test.get(LIST).await;
        assert!(page.body.len() < MIB / 4, "{}", page.body.len());
        let page = page.ok(200);
        let mut items = page["items"].as_array().expect("a list").clone();
        assert_eq!(items.len(), 50);
        items.push(test.get(&format!("{LIST}/{}", ids(&page)[0])).await.ok(200));
        for item in items {
            let name = text(&item["name"]);
            assert!(name.len() <= 1024 && name.len() > 1000, "{}", name.len());
            assert!(long.starts_with(name.strip_suffix('…').expect("a mark")));
        }
        // Exactly as long as it may be.
        let whole = "y".repeat(1_024);
        test.sql(&format!(
            "UPDATE process_definition SET version_tag = '{whole}'"
        ))
        .await;
        let page = test.get(LIST).await.ok(200);
        assert_eq!(page["items"][0]["versionTag"], whole.as_str());
    })
    .await;
}

/// The file comes back byte for byte, and as nothing that a browser would run or show.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_xml_is_the_file_that_was_deployed() {
    with_server(async |test| {
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<!-- Größe 🗺 -->\n\n{}\r\n\t ",
            document("a", BODY).replace(
                "</bpmn:definitions>",
                r#"<bpmn:process id="b" isExecutable="true"><bpmn:startEvent id="T"/></bpmn:process></bpmn:definitions>"#
            )
        );
        for (name, header) in [
            ("order.bpmn", "attachment; filename=\"order.bpmn\""),
            ("shop/order.bpmn20.xml", "attachment; filename=\"order.bpmn\""),
            ("page.html", "attachment; filename=\"page.html.bpmn\""),
            (
                "Größe \"1\"; x=y.bpmn",
                "attachment; filename=\"gr__e _1__ x=y.bpmn\"; filename*=utf-8''gr%c3%b6%c3%9fe%20_1__%20x%3dy.bpmn",
            ),
            ("..", "attachment; filename=\"process.bpmn\""),
        ] {
            let files = json!([{"name": name, "content": xml}]);
            let body = json!({"name": "test", "files": files});
            let deployed = test.post("/deployments", &body).await.ok(201);
            // Both processes are in the same file.
            for definition in deployed["definitions"].as_array().expect("a list") {
                let path = format!("{LIST}/{}/xml", text(&definition["id"]));
                let answer = test.get(&path).await;
                assert_eq!((answer.status, &answer.body), (200, &xml));
                let has = |line: &str| answer.head.lines().any(|header| header == line);
                assert!(has(NOSNIFF), "{}", answer.head);
                assert!(has("content-type: application/octet-stream"), "{}", answer.head);
                let header = header.to_lowercase();
                assert!(has(&format!("content-disposition: {header}")), "{}", answer.head);
                assert!(has(&format!("content-length: {}", xml.len())), "{}", answer.head);
            }
        }
        // A name that no deployment accepts cannot add a header either.
        test.sql("UPDATE resource SET name = E'a\\r\\nSet-Cookie: b=c\\u202e.bpmn'")
            .await;
        let id = ids(&test.get(LIST).await.ok(200)).remove(0);
        let answer = test.get(&format!("{LIST}/{id}/xml")).await;
        assert_eq!((answer.status, &answer.body), (200, &xml));
        assert!(!answer.head.contains("\nset-cookie"), "{}", answer.head);
        assert!(!answer.head.contains("%e2%80%ae"), "{}", answer.head);
    })
    .await;
}

/// The lists and files of one client are read one after another, and others can read, too.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_client_reads_one_file_at_a_time() {
    let limits = Limits {
        wait: Duration::from_secs(60),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        let id = test.deploy_as("a").await;
        let mut holder = test.pool.acquire().await.expect("a connection");
        let mut held = holder.begin().await.expect("a transaction");
        sqlx::raw_sql("LOCK TABLE resource IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *held)
            .await
            .expect("locked");
        let waiting = async || -> i64 {
            sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks
                 WHERE NOT granted AND relation = 'resource'::regclass",
            )
            .fetch_one(&test.pool)
            .await
            .expect("a number")
        };
        let file = request("GET", &format!("/api/v1{LIST}/{id}/xml"), "", "");
        let mut clients = Vec::new();
        for _ in 0..6 {
            let mut client = TcpStream::connect(test.address)
                .await
                .expect("a connection");
            client.write_all(file.as_bytes()).await.expect("sent");
            clients.push(client);
        }
        until("a file is read", async || waiting().await == 1).await;
        for _ in 0..5 {
            let socket = TcpSocket::new_v4().expect("a socket");
            let address = "127.0.0.2:0".parse().expect("an address");
            socket.bind(address).expect("an address");
            let mut other = socket.connect(test.address).await.expect("a connection");
            let list = request("GET", &format!("/api/v1{LIST}"), "", "");
            other.write_all(list.as_bytes()).await.expect("sent");
            let mut answer = String::new();
            other.read_to_string(&mut answer).await.expect("an answer");
            assert_eq!(ids(&parse(&answer).ok(200)).len(), 1);
            assert_eq!(waiting().await, 1, "one file at a time");
        }
        // Those that are gone leave nothing behind.
        clients.truncate(3);
        held.rollback().await.expect("free");
        for mut client in clients {
            let mut answer = String::new();
            client.read_to_string(&mut answer).await.expect("an answer");
            assert_eq!(parse(&answer).body, document("a", BODY));
        }
        assert_eq!(test.all(LIST).await.len(), 1);
    })
    .await;
}

/// A client that takes its time holds memory, which counts, but neither its turn nor a
/// connection.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_slow_reader_only_holds_memory() {
    let limits = Limits {
        wait: Duration::from_secs(2),
        answers: (96 * MIB, 96 * MIB),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        let id = test.deploy_as("a").await;
        // More than the buffers of a connection take.
        let large = 16 * MIB;
        test.sql(&format!(
            "UPDATE resource SET content = convert_to(repeat('x', {large}), 'UTF8')"
        ))
        .await;
        let path = format!("{LIST}/{id}/xml");
        let file = request("GET", &format!("/api/v1{path}"), "", "");
        let mut slow = Vec::new();
        for _ in 0..2 {
            let mut client = TcpStream::connect(test.address)
                .await
                .expect("a connection");
            client.write_all(file.as_bytes()).await.expect("sent");
            let mut start = [0; 100];
            client.read_exact(&mut start).await.expect("a start");
            slow.push((client, start));
            // The turn is free again, and so are the places for reading.
            assert_eq!(test.all(LIST).await.len(), 1);
        }
        // Reading a third one needs more than what is left of 96 MiB.
        test.get(&path).await.problem(503, "busy");
        for (mut client, start) in slow {
            let mut rest = Vec::new();
            client.read_to_end(&mut rest).await.expect("the rest");
            let whole = [&start[..], &rest].concat();
            let whole = parse(&String::from_utf8(whole).expect("UTF-8"));
            assert_eq!((whole.status, whole.body.len()), (200, large));
        }
        let answer = test.get(&path).await;
        assert_eq!((answer.status, answer.body.len()), (200, large));
    })
    .await;
}

/// While a download waits for room, its client can read lists. A client that leaves in the
/// middle of its download makes room.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_download_that_waits_for_room_does_not_stop_lists() {
    let limits = Limits {
        wait: Duration::from_secs(10),
        answers: (96 * MIB, 96 * MIB),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        let id = test.deploy_as("a").await;
        let large = 16 * MIB;
        test.sql(&format!(
            "UPDATE resource SET content = convert_to(repeat('x', {large}), 'UTF8')"
        ))
        .await;
        let file = request("GET", &format!("/api/v1{LIST}/{id}/xml"), "", "");
        let send = async || {
            let mut client = TcpStream::connect(test.address)
                .await
                .expect("a connection");
            client.write_all(file.as_bytes()).await.expect("sent");
            client
        };
        let mut slow = Vec::new();
        for _ in 0..2 {
            let mut client = send().await;
            client.read_exact(&mut [0; 100]).await.expect("a start");
            slow.push(client);
        }
        let mut waiting = send().await;
        for _ in 0..50 {
            assert_eq!(test.all(LIST).await.len(), 1);
        }
        slow.pop();
        let mut answer = String::new();
        waiting.read_to_string(&mut answer).await.expect("a file");
        let answer = parse(&answer);
        assert_eq!((answer.status, answer.body.len()), (200, large));
    })
    .await;
}

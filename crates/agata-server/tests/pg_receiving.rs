//! Messages over the REST API to whatever waits for them (ENG-5, ENG-6, ENG-7, MSG-1,
//! MSG-5, API-4; ADR-0078). The rules in the core are in `core_receiving.rs`.

mod common;

use agata_engine::EngineConfig;
use agata_engine::runtime::CommandOptions;
use agata_server::http::limits::Limits;
use agata_store_pg::StoreConfig;
use common::database::with_schema;
use common::*;
use serde_json::{Value, json};
use tokio::task::JoinSet;

/// `body` in a process `P`, with a message for each of the names. Their IDs are `M0` and so on.
fn receiving(names: &[&str], body: &str) -> String {
    let messages: String = names
        .iter()
        .enumerate()
        .map(|(n, name)| format!(r#"<bpmn:message id="M{n}" name="{name}"/>"#))
        .collect();
    let process = "<bpmn:process ";
    document("P", body).replace(process, &format!("{messages}{process}"))
}

/// The receive task `A` waits with the input `item`, and then the user task `N`.
fn task() -> String {
    let body = r#"<bpmn:startEvent id="S"/><bpmn:receiveTask id="A" messageRef="M0"><bpmn:extensionElements><camunda:inputOutput>
        <camunda:inputParameter name="item">= of</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:receiveTask>
    <bpmn:userTask id="N"/><bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/><bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="N"/>"#;
    receiving(&["paid"], body)
}

/// The user task `A` with an event `B` for the message `stop`, which leads to the user task
/// `L`.
fn with_event(attributes: &str) -> String {
    let body = format!(
        r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/><bpmn:boundaryEvent id="B" attachedToRef="A" {attributes}><bpmn:messageEventDefinition messageRef="M0"/></bpmn:boundaryEvent>
    <bpmn:userTask id="L"/><bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/><bpmn:sequenceFlow id="f2" sourceRef="B" targetRef="L"/>"#
    );
    receiving(&["stop"], &body)
}

impl Test {
    async fn deploy_xml(&self, xml: &str) -> String {
        let deployed = self.post("/deployments", &deployment(xml)).await.ok(201);
        text(&deployed["definitions"][0]["id"])
    }

    async fn start_with(&self, business_key: &str, variables: Value) -> String {
        let body =
            json!({"definitionKey": "P", "businessKey": business_key, "variables": variables});
        text(&self.post("/process-instances", &body).await.ok(201)["id"])
    }

    async fn send(&self, message: &Value) -> Answer {
        self.post("/messages", message).await
    }

    /// The elements at which the instance waits.
    async fn at(&self, id: &str) -> Vec<String> {
        let instance = self.instance(id).await;
        let waiting = instance["waiting"].as_array().expect("a list").iter();
        let mut waiting: Vec<_> = waiting.map(|w| text(&w["elementId"])).collect();
        waiting.sort();
        waiting
    }

    async fn variables(&self, id: &str) -> Value {
        let path = format!("/process-instances/{id}/variables?values=true");
        self.get(&path).await.ok(200)["variables"].clone()
    }

    async fn cancel_all(&self) {
        let list = self
            .get("/process-instances?state=active&limit=100")
            .await
            .ok(200);
        for item in list["items"].as_array().expect("a list") {
            let path = format!("/process-instances/{}/cancel", text(&item["id"]));
            self.post(&path, &json!({})).await.ok(200);
        }
    }

    async fn number(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.pool)
            .await
            .expect("a number")
    }
}

fn node(config: &StoreConfig) -> EngineConfig {
    EngineConfig {
        database_url: config.database_url.clone(),
        schema: config.schema.clone(),
        max_connections: 8,
        ..EngineConfig::default()
    }
}

/// Two servers with one database.
async fn with_two(test: impl AsyncFnOnce(&Test, &Test)) {
    with_schema(async |config| {
        let (one, other) = (node(&config), node(&config));
        run(config.clone(), one, Limits::default(), async |one| {
            run(config.clone(), other, Limits::default(), async |other| {
                test(&one, &other).await;
            })
            .await;
        })
        .await;
    })
    .await;
}

fn values(pairs: &[(&str, Value)]) -> Value {
    let pairs = pairs.iter();
    pairs
        .map(|(name, value)| ((*name).to_owned(), json!({"value": value})))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

enum Who {
    Nobody,
    Several,
    /// By number.
    One(usize),
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn exactly_one_that_fits_everything_receives_it() {
    use Who::{Nobody, One, Several};

    with_server(async |test| {
        test.deploy_xml(&task()).await;
        let message = |more: Value| {
            let mut message = json!({"name": "paid"});
            let fields = message.as_object_mut().expect("an object");
            fields.extend(more.as_object().expect("an object").clone());
            message
        };
        let of = |pairs: &[(&str, &str)]| {
            let pairs: Vec<_> = pairs.iter().map(|(n, v)| (*n, json!(v))).collect();
            values(&pairs)
        };
        // `ID0` is the ID of the first instance.
        let cases = [
            (json!({}), Several),
            (json!({"name": " paid "}), Several),
            (json!({"name": "Paid"}), Nobody),
            (json!({"businessKey": "B"}), One(1)),
            (json!({"businessKey": "A"}), Several),
            (json!({"businessKey": "C"}), Nobody),
            (json!({"processInstanceId": "ID0"}), One(0)),
            (
                json!({"processInstanceId": "ID0", "businessKey": "B"}),
                Nobody,
            ),
            (json!({"processInstanceId": NOBODY}), Nobody),
            (
                json!({"correlationVariables": of(&[("customer", "bob")])}),
                One(2),
            ),
            (
                json!({"correlationVariables": of(&[("customer", "ada")])}),
                Several,
            ),
            (
                json!({"correlationVariables": of(&[("customer", "eve")])}),
                Nobody,
            ),
            (
                json!({"correlationVariables": of(&[("customer", "ada"), ("of", "y")])}),
                One(1),
            ),
            (
                json!({"correlationVariables": of(&[("customer", "bob"), ("of", "y")])}),
                Nobody,
            ),
            (
                json!({"businessKey": "A", "correlationVariables": of(&[("customer", "ada")])}),
                One(0),
            ),
            // Of the scope only, and of the instance only.
            (
                json!({"correlationVariables": of(&[("item", "y")])}),
                Nobody,
            ),
            (
                json!({"processInstanceId": "ID1", "correlationVariables": of(&[("item", "y")])}),
                Nobody,
            ),
            (
                json!({"localCorrelationVariables": of(&[("item", "y")])}),
                One(1),
            ),
            (
                json!({"localCorrelationVariables": of(&[("of", "y")])}),
                Nobody,
            ),
            (
                json!({"localCorrelationVariables": of(&[("item", "x")])}),
                Several,
            ),
            (
                json!({
                    "processInstanceId": "ID2", "businessKey": "A",
                    "correlationVariables": of(&[("customer", "bob"), ("of", "x")]),
                    "localCorrelationVariables": of(&[("item", "x")]),
                }),
                One(2),
            ),
            (
                json!({
                    "processInstanceId": "ID2", "businessKey": "A",
                    "correlationVariables": of(&[("customer", "bob"), ("of", "x")]),
                    "localCorrelationVariables": of(&[("item", "y")]),
                }),
                Nobody,
            ),
        ];
        for (case, who) in cases {
            let mut ids = Vec::new();
            for (key, customer, of_item) in
                [("A", "ada", "x"), ("B", "ada", "y"), ("A", "bob", "x")]
            {
                let variables = of(&[("customer", customer), ("of", of_item)]);
                ids.push(test.start_with(key, variables).await);
            }
            let mut sent = message(case).to_string();
            for (n, id) in ids.iter().enumerate() {
                sent = sent.replace(&format!("ID{n}"), id);
            }
            let answer = test.post_text("/messages", &sent).await;
            let receiver = match who {
                Nobody => {
                    answer.problem(404, "no-receiver");
                    None
                }
                Several => {
                    let problem = answer.problem(409, "several-receivers").to_string();
                    assert!(ids.iter().all(|id| !problem.contains(id)), "{problem}");
                    None
                }
                One(number) => {
                    let expected = json!({"result": "received", "processInstanceId": ids[number],
                        "state": "active", "stuck": false});
                    assert_eq!(answer.ok(200), expected, "{sent}");
                    Some(number)
                }
            };
            for (n, id) in ids.iter().enumerate() {
                let expected = if receiver == Some(n) { "N" } else { "A" };
                assert_eq!(test.at(id).await, [expected], "{sent}");
            }
            test.cancel_all().await;
            assert_eq!(
                test.number("SELECT count(*) FROM event_subscription").await,
                0
            );
        }
    })
    .await;
}

/// `1` is `1.0`, but not `"1"`; a `null` needs a variable.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn values_are_equal_with_their_types() {
    with_server(async |test| {
        test.deploy_xml(&receiving(
            &["paid"],
            r#"<bpmn:startEvent id="S"/><bpmn:intermediateCatchEvent id="A"><bpmn:messageEventDefinition messageRef="M0"/></bpmn:intermediateCatchEvent>
               <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>"#,
        ))
        .await;
        let date = |kind: &str| json!({"type": kind, "value": "2026-01-02"});
        let long = "x".repeat(300);
        let stored = [
            r#"{"value": 1}"#.to_owned(),
            r#"{"value": "1"}"#.into(),
            r#"{"value": null}"#.into(),
            r#"{"value": {"a": [1, null], "b": "x"}}"#.into(),
            r#"{"value": true}"#.into(),
            date("date").to_string(),
            date("string").to_string(),
            r#"{"type": "decimal", "value": "12345678901234567890.5"}"#.into(),
            json!({"value": long}).to_string(),
        ];
        let sent = [
            r#"{"value": 1.0}"#.to_owned(),
            r#"{"value": "1"}"#.into(),
            r#"{"value": null}"#.into(),
            r#"{"value": {"a": [1.0, null], "b": "x"}}"#.into(),
            r#"{"value": true}"#.into(),
            date("date").to_string(),
            r#"{"value": "2026-01-02"}"#.into(),
            r#"{"type": "decimal", "value": "12345678901234567890.5"}"#.into(),
            json!({"value": long}).to_string(),
        ];
        // One without the variable.
        test.start(json!({})).await;
        let mut ids = Vec::new();
        for value in &stored {
            let body = format!(r#"{{"definitionKey": "P", "variables": {{"v": {value}}}}}"#);
            let started = test.post_text("/process-instances", &body).await.ok(201);
            ids.push(text(&started["id"]));
        }
        let message = |value: &str| {
            format!(r#"{{"name": "paid", "correlationVariables": {{"v": {value}}}}}"#)
        };
        for other in [
            r#"{"value": 2}"#,
            r#"{"value": "true"}"#,
            r#"{"value": {"a": [1, 0], "b": "x"}}"#,
            r#"{"value": {"a": [1, null]}}"#,
            r#"{"value": ""}"#,
        ] {
            let answer = test.post_text("/messages", &message(other)).await;
            answer.problem(404, "no-receiver");
        }
        for (value, id) in sent.iter().zip(&ids) {
            let answer = test.post_text("/messages", &message(value)).await;
            assert_eq!(answer.ok(200)["processInstanceId"], id.as_str(), "{value}");
        }
    })
    .await;
}

/// The variables of a message are those of the process, and local ones never are.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_brings_variables() {
    with_server(async |test| {
        test.deploy_xml(&task()).await;
        let id = test
            .start(json!({"of": {"value": "x"}, "v": {"value": 1}}))
            .await;
        let message = json!({"name": "paid",
            "variables": {"v": {"value": 2}, "new": {"value": [1, "a"]}},
            "localVariables": {"mine": {"value": SECRET}}});
        test.send(&message).await.ok(200);
        let variables = test.variables(&id).await;
        let names: Vec<_> = variables.as_object().expect("an object").keys().collect();
        assert_eq!(names, ["new", "of", "v"]);
        assert_eq!(variables["v"]["value"], 2);
        assert_eq!(variables["new"]["value"], json!([1, "a"]));
        assert_eq!(test.number("SELECT count(*) FROM variable").await, 3);
        let state = "SELECT count(*) FROM hist_element_instance WHERE element_id = 'A'
             AND element_type = 'receiveTask' AND state = 'completed'";
        assert_eq!(test.number(state).await, 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_event_starts_a_path_for_each_message_or_ends_its_activity() {
    with_two(async |one, other| {
        one.deploy_xml(&with_event(r#"cancelActivity="false""#))
            .await;
        let id = one.start(json!({})).await;
        let stop = json!({"name": "stop", "processInstanceId": id});
        // All at once, by both servers. Nothing gets lost.
        let mut sent = JoinSet::new();
        for n in 0..12 {
            let address = if n % 2 == 0 { one } else { other }.address;
            let message = request("POST", "/api/v1/messages", "", &stop.to_string());
            sent.spawn(async move { raw(address, message.as_bytes()).await });
        }
        for answer in sent.join_all().await {
            answer.ok(200);
        }
        let mut expected = vec!["A", "B"];
        expected.extend(["L"; 12]);
        assert_eq!(one.at(&id).await, expected);
        let events = "SELECT count(DISTINCT id) FROM hist_element_instance WHERE element_id = 'B'";
        assert_eq!(one.number(events).await, 12);
        one.cancel_all().await;

        one.deploy_xml(&with_event("")).await;
        let id = other.start(json!({})).await;
        other.send(&json!({"name": "stop"})).await.ok(200);
        assert_eq!(one.at(&id).await, ["L"]);
        other
            .send(&json!({"name": "stop"}))
            .await
            .problem(404, "no-receiver");
    })
    .await;
}

/// Many rounds, because either can be faster. Never both, and never nobody.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_one_of_two_at_the_same_time_is_the_first() {
    with_two(async |one, other| {
        let body = r#"<bpmn:startEvent id="S"/><bpmn:receiveTask id="A" messageRef="M0"/><bpmn:userTask id="N"/>
            <bpmn:boundaryEvent id="B" attachedToRef="A"><bpmn:messageEventDefinition messageRef="M1"/></bpmn:boundaryEvent><bpmn:userTask id="L"/>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/><bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="N"/><bpmn:sequenceFlow id="f3" sourceRef="B" targetRef="L"/>"#;
        one.deploy_xml(&receiving(&["paid", "stop"], body)).await;
        let check = |a: &Answer, b: &Answer| match (a.status, b.status) {
            (200, _) => {
                assert_eq!(b.status, 404, "{b:?}");
                true
            }
            _ => {
                assert_eq!((a.status, b.status), (404, 200), "{a:?} {b:?}");
                false
            }
        };
        for round in 0..30 {
            let key = format!("k{round}");
            let id = one.start_with(&key, json!({})).await;
            let paid = json!({"name": "paid", "businessKey": key});
            // The same one twice, and two different ones for one receiver.
            let second = json!({"name": if round % 2 == 0 { "paid" } else { "stop" }, "businessKey": key});
            let (a, b) = tokio::join!(one.send(&paid), other.send(&second));
            let expected = if check(&a, &b) || round % 2 == 0 { "N" } else { "L" };
            assert_eq!(one.at(&id).await, [expected]);
        }

        // The same with the completion of the task to which the event is attached.
        one.deploy_xml(&with_event("")).await;
        for round in 0..30 {
            let key = format!("t{round}");
            let id = one.start_with(&key, json!({})).await;
            let waiting = one.instance(&id).await["waiting"].clone();
            let mut waiting = waiting.as_array().expect("a list").iter();
            let task = waiting.find(|w| w["elementId"] == "A").expect("the task");
            let complete = format!("/user-tasks/{}/complete", text(&task["id"]));
            let stop = json!({"name": "stop", "businessKey": key});
            let nothing = json!({});
            let (a, b) = tokio::join!(one.post(&complete, &nothing), other.send(&stop));
            let state = one.instance(&id).await["state"].clone();
            if check(&a, &b) {
                assert_eq!(state, "completed");
            } else {
                assert_eq!((state, one.at(&id).await), (json!("active"), vec!["L".to_owned()]));
            }
        }
    })
    .await;
}

/// A transaction that holds the instance changes a variable after the search has found it.
/// Then the message goes to whom it fits now.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_receiver_that_does_not_fit_any_more_is_not_changed() {
    with_schema(async |config| {
        let settings = node(&config);
        run(config, settings, Limits::default(), async |test| {
            test.deploy_xml(&task()).await;
            for has_other in [false, true] {
                let fits = json!({"of": {"value": "x"}, "customer": {"value": "ada"}});
                let first = test.start_with("k", fits).await;
                let second = json!({"of": {"value": "x"}, "customer": {"value": "bob"}});
                let second = test.start_with("k", second).await;
                let mut holder = test.pool.begin().await.expect("a transaction");
                let change = |id: &str, customer: &str| {
                    format!(
                        "UPDATE variable SET value = '\"{customer}\"'
                         WHERE scope_id = '{id}' AND name = 'customer';"
                    )
                };
                let mut sql = format!(
                    "SELECT FROM process_instance WHERE id = '{first}' FOR UPDATE; {}",
                    change(&first, "eve")
                );
                if has_other {
                    sql += &change(&second, "ada");
                }
                sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                    .execute(&mut *holder)
                    .await
                    .expect("held");
                let looked = "SELECT idx_scan FROM pg_stat_user_indexes
                     WHERE schemaname = current_schema()
                         AND indexrelname = 'event_subscription_pkey'";
                let before = test.number(looked).await;
                let commit = async {
                    // Only a command that has found the receiver looks for it by its ID.
                    until("it waits for the instance", async || {
                        test.number(looked).await > before
                    })
                    .await;
                    holder.commit().await.expect("changed");
                };
                let message = json!({"name": "paid",
                    "correlationVariables": {"customer": {"value": "ada"}}});
                let (answer, ()) = tokio::join!(test.send(&message), commit);
                if has_other {
                    assert_eq!(answer.ok(200)["processInstanceId"], second.as_str());
                    assert_eq!(test.at(&second).await, ["N"]);
                } else {
                    answer.problem(404, "no-receiver");
                    assert_eq!(test.at(&second).await, ["A"]);
                }
                assert_eq!(test.at(&first).await, ["A"]);
                test.cancel_all().await;
            }
        })
        .await;
    })
    .await;
}

/// A limit of three stands for the 10,000 of the default.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_a_message_whose_values_are_all_common_has_too_many_candidates() {
    let commands = CommandOptions {
        max_message_candidates: 3,
        ..CommandOptions::default()
    };
    with_limits(Limits::default(), commands, async |test| {
        test.deploy_xml(&task()).await;
        let start = async |rare: &str| {
            let variables = json!({"of": {"value": "x"}, "common": {"value": 1}, "rare": {"value": rare}});
            test.start_with("many", variables).await
        };
        let mut ids = Vec::new();
        for n in 0..5 {
            ids.push(start(&format!("r{n}")).await);
        }
        let too_many = [
            json!({}),
            json!({"businessKey": "many"}),
            json!({"correlationVariables": {"common": {"value": 1}}}),
            json!({"businessKey": "many", "localCorrelationVariables": {"item": {"value": "none"}}}),
            // Too long for the index, so nothing can begin with it.
            json!({"correlationVariables": {"common": {"value": "x".repeat(300)}}}),
        ];
        let named = |mut message: Value| {
            message["name"] = "paid".into();
            message
        };
        for message in too_many {
            let problem = test.send(&named(message)).await.problem(422, "too-many-candidates");
            assert!(text(&problem["detail"]).contains("More than 3"), "{problem}");
        }
        let definition = async || {
            let page = test.get("/process-definitions?key=P").await.ok(200);
            let id = text(&page["items"][0]["id"]);
            test.get(&format!("/process-definitions/{id}")).await.ok(200)
        };
        let expected = json!([{"name": "paid", "waiting": 3, "moreWaiting": true}]);
        assert_eq!(definition().await["messages"], expected);

        // A rare one is enough, in both orders, and so is the ID.
        for (id, message) in [
            (&ids[0], r#"{"rare": {"value": "r0"}, "common": {"value": 1}}"#),
            (&ids[1], r#"{"common": {"value": 1}, "rare": {"value": "r1"}}"#),
        ] {
            let message = format!(r#"{{"name": "paid", "businessKey": "many", "correlationVariables": {message}}}"#);
            let answer = test.post_text("/messages", &message).await;
            assert_eq!(answer.ok(200)["processInstanceId"], id.as_str());
        }
        for n in 5..8 {
            ids.push(start(&format!("r{n}")).await);
        }
        let by_id = named(json!({"processInstanceId": ids[2]}));
        test.send(&by_id).await.ok(200);

        // The variable is common, but few wait for the name.
        while test.number("SELECT count(*) FROM event_subscription").await > 1 {
            let path = "SELECT process_instance_id::text FROM event_subscription ORDER BY id LIMIT 1";
            let id: String = sqlx::query_scalar(path).fetch_one(&test.pool).await.expect("one");
            test.send(&named(json!({"processInstanceId": id}))).await.ok(200);
        }
        let common = named(json!({"correlationVariables": {"common": {"value": 1}}}));
        test.send(&common).await.ok(200);
        assert_eq!(definition().await["messages"][0], json!({"name": "paid", "waiting": 0, "moreWaiting": false}));
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_api_shows_who_waits_for_which_message() {
    with_server(async |test| {
        let body = r#"<bpmn:startEvent id="S"/><bpmn:receiveTask id="A" messageRef="M0"/>
            <bpmn:boundaryEvent id="B" attachedToRef="A" cancelActivity="false"><bpmn:messageEventDefinition messageRef="M1"/></bpmn:boundaryEvent>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>"#;
        let definition = test.deploy_xml(&receiving(&["paid-${order}", "stop"], body)).await;
        let id = test.start(json!({"order": {"value": "7"}})).await;
        let mut waiting = test.instance(&id).await["waiting"].clone();
        let list = waiting.as_array_mut().expect("a list");
        list.sort_by_key(|w| text(&w["elementId"]));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["waitsFor"], "message");
        assert_eq!(list[0]["messageName"], "paid-7");
        assert_eq!(list[0]["elementType"], "receiveTask");
        assert_eq!(list[1]["messageName"], "stop");
        assert_eq!(list[1]["attachedTo"], list[0]["id"]);
        let details = test.get(&format!("/process-definitions/{definition}")).await.ok(200);
        let expected = json!([{"name": "stop", "waiting": 1, "moreWaiting": false}]);
        assert_eq!((&details["messages"], &details["moreMessages"]), (&expected, &json!(false)));

        // A node of an older version knows neither, and says so.
        test.sql("UPDATE process_definition SET compiled_format = 99").await;
        let older = test.deploy_xml(&task()).await;
        test.sql(&format!("UPDATE process_definition SET compiled_format = 99 WHERE id = '{older}'")).await;
        let details = test.get(&format!("/process-definitions/{older}")).await.ok(200);
        assert_eq!((&details["startable"], &details["messages"]), (&json!(false), &Value::Null));
    })
    .await;
}

/// It must neither take the message nor say that nobody waits.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_leaves_what_it_does_not_know_alone() {
    with_schema(async |config| {
        let settings = node(&config);
        run(config.clone(), settings, Limits::default(), async |test| {
            test.deploy_xml(&task()).await;
            let id = test.start(json!({"of": {"value": "x"}})).await;
            test.sql("UPDATE process_instance SET required_format = 99")
                .await;
            let paid = json!({"name": "paid"});
            test.send(&paid).await.problem(503, "node-cannot-run");
            assert_eq!(test.at(&id).await, ["A"]);
            test.sql("UPDATE process_instance SET required_format = NULL")
                .await;
            test.send(&paid).await.ok(200);
        })
        .await;
    })
    .await;
}

/// Whoever waits still waits.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_process_that_cannot_go_on_keeps_waiting() {
    with_server(async |test| {
        let body = r#"<bpmn:startEvent id="S"/><bpmn:intermediateCatchEvent id="A"><bpmn:messageEventDefinition messageRef="M0"/></bpmn:intermediateCatchEvent><bpmn:userTask id="N"/>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
            <bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="N"><bpmn:conditionExpression>= ok</bpmn:conditionExpression></bpmn:sequenceFlow>"#;
        test.deploy_xml(&receiving(&["paid"], body)).await;
        let id = test.start(json!({})).await;
        let bad = json!({"name": "paid", "localVariables": {"ok": {"value": SECRET}}});
        let answer = test.send(&bad).await;
        let problem = answer.problem(422, "execution-failed");
        assert_eq!(problem["elementId"], "A");
        assert!(!answer.body.contains(SECRET));
        assert_eq!(test.at(&id).await, ["A"]);
        // The condition sees the local variable.
        let good = json!({"name": "paid", "localVariables": {"ok": {"value": true}}});
        test.send(&good).await.ok(200);
        assert_eq!(test.at(&id).await, ["N"]);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_that_could_never_arrive_is_refused() {
    with_server(async |test| {
        test.deploy_xml(&task()).await;
        test.start(json!({"of": {"value": "x"}})).await;
        let long = "m".repeat(257);
        for name in ["", "  ", &long, "a\u{0}"] {
            let answer = test.send(&json!({"name": name})).await;
            answer.problem(400, "invalid-message-name");
        }
        let many: serde_json::Map<_, _> =
            (0..51).map(|n| (format!("v{n}"), json!({"value": n}))).collect();
        let fifty = |many: &serde_json::Map<_, _>| {
            many.clone().into_iter().take(50).collect::<serde_json::Map<String, Value>>()
        };
        for body in [
            json!({}),
            json!({"name": 1}),
            json!({"name": "paid", "all": true}),
            json!({"name": "paid", "processInstanceId": "x"}),
            json!({"name": "paid", "correlationVariables": many, "localCorrelationVariables": fifty(&many)}),
        ] {
            test.send(&body).await.problem(400, "malformed-request");
        }
        // One less is allowed.
        let most = json!({"name": "paid", "correlationVariables": fifty(&many), "localCorrelationVariables": fifty(&many)});
        test.send(&most).await.problem(404, "no-receiver");
        for key in ["", "a\u{0}", &"k".repeat(5_000)] {
            let answer = test.send(&json!({"name": "paid", "businessKey": key})).await;
            answer.problem(400, "invalid-business-key");
        }
        for name in ["", "a\u{0}", &"n".repeat(5_000)] {
            for field in ["correlationVariables", "localCorrelationVariables", "variables", "localVariables"] {
                let body = json!({"name": "paid", field: {name: {"value": 1}}});
                test.send(&body).await.problem(400, "invalid-variable");
            }
        }
        let answer = test.send(&json!({"name": "paid", "correlationVariables": {"d": {"type": "date", "value": SECRET}}})).await;
        answer.problem(400, "invalid-variable");
        assert!(!answer.body.contains(SECRET));
        assert_eq!(test.number("SELECT count(*) FROM event_subscription").await, 1);
    })
    .await;
}

/// There is always one that fits, but whenever the message has found it, it changes: the test
/// holds both instances, and lets one go only together with a swap of their values.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_whose_receiver_always_changes_ends_in_time() {
    let commands = CommandOptions {
        max_wait: std::time::Duration::from_millis(500),
        ..CommandOptions::default()
    };
    with_limits(Limits::default(), commands, async |test| {
        test.deploy_xml(&task()).await;
        let mut ids = Vec::new();
        for customer in ["ada", "bob"] {
            let variables = json!({"of": {"value": "x"}, "customer": {"value": customer}});
            ids.push(test.start(variables).await);
        }
        let hold = async |id: &str| {
            let mut holder = test.pool.begin().await.expect("a transaction");
            let lock = format!("SELECT FROM process_instance WHERE id = '{id}' FOR UPDATE");
            sqlx::raw_sql(sqlx::AssertSqlSafe(lock))
                .execute(&mut *holder)
                .await
                .expect("held");
            holder
        };
        let mut holders = [hold(&ids[0]).await, hold(&ids[1]).await];
        let swap = async {
            for n in (0..ids.len()).cycle() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                sqlx::query(
                    r#"UPDATE variable SET value = CASE value WHEN '"ada"' THEN '"bob"'::jsonb
                        ELSE '"ada"' END WHERE name = 'customer'"#,
                )
                .execute(&mut *holders[n])
                .await
                .expect("swapped");
                let next = test.pool.begin().await.expect("a transaction");
                std::mem::replace(&mut holders[n], next)
                    .commit()
                    .await
                    .expect("changed");
                holders[n] = hold(&ids[n]).await;
            }
        };
        let message =
            json!({"name": "paid", "correlationVariables": {"customer": {"value": "ada"}}});
        tokio::select! {
            answer = test.send(&message) => { answer.problem(503, "busy"); }
            () = swap => unreachable!("it never ends"),
        }
        drop(holders);
        for id in &ids {
            assert_eq!(test.at(id).await, ["A"]);
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_definition_shows_only_some_of_its_messages() {
    let commands = CommandOptions {
        max_message_candidates: 1,
        ..CommandOptions::default()
    };
    with_limits(Limits::default(), commands, async |test| {
        for count in [20, 21] {
            let names: Vec<_> = (0..count).map(|n| format!("m{n:02}")).collect();
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            let mut body = r#"<bpmn:startEvent id="S"/><bpmn:sequenceFlow id="f" sourceRef="S" targetRef="R0"/>"#.to_owned();
            for n in 0..count {
                body += &format!(r#"<bpmn:receiveTask id="R{n}" messageRef="M{n}"/>"#);
                if n > 0 {
                    body += &format!(r#"<bpmn:sequenceFlow id="f{n}" sourceRef="R{}" targetRef="R{n}"/>"#, n - 1);
                }
            }
            let id = test.deploy_xml(&receiving(&names, &body)).await;
            test.start(json!({})).await;
            let shown = test.get(&format!("/process-definitions/{id}")).await.ok(200);
            assert_eq!(shown["messages"].as_array().expect("a list").len(), 20);
            assert_eq!(shown["moreMessages"], count > 20);
            // The second round is the second instance that waits.
            let first = json!({"name": "m00", "waiting": 1, "moreWaiting": count > 20});
            assert_eq!(shown["messages"][0], first);
        }
    })
    .await;
}

/// The plans of `pg_message_plans.rs` are those of the server: a connection that has read whole
/// tables while they were small would go on with it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_search_never_reads_a_whole_table() {
    const TIMES: i64 = 10;
    with_server(async |test| {
        let definition = test.deploy_xml(&task()).await;
        test.start(json!({})).await;
        test.sql("VACUUM ANALYZE event_subscription").await;
        let pool = test.engine.pool();
        // Scans of the table by all connections of the server, which report them now.
        let scans = async || {
            let mut connections = Vec::new();
            while let Some(mut connection) = pool.try_acquire() {
                sqlx::query("SELECT pg_stat_force_next_flush()")
                    .execute(&mut *connection)
                    .await
                    .expect("flushed");
                connections.push(connection);
            }
            drop(connections);
            let scans = "SELECT seq_scan, idx_scan FROM pg_stat_user_tables
                WHERE relid = 'event_subscription'::regclass";
            let scans = sqlx::query_as::<_, (i64, i64)>(scans);
            scans.fetch_one(&test.pool).await.expect("numbers")
        };
        let before = scans().await;
        for _ in 0..TIMES {
            let message = json!({"name": "paid", "businessKey": "nobody"});
            test.send(&message).await.problem(404, "no-receiver");
            test.get(&format!("/process-definitions/{definition}"))
                .await
                .ok(200);
        }
        until("all scans are reported", async || {
            let (all, by_index) = scans().await;
            assert!(
                all - before.0 < TIMES,
                "{} scans of the whole table",
                all - before.0
            );
            by_index - before.1 >= 2 * TIMES
        })
        .await;
    })
    .await;
}

/// As with lists, those of one client take turns.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_search_waits_for_the_turn_of_its_client() {
    let limits = Limits {
        wait: std::time::Duration::from_millis(10),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy_xml(&task()).await;
        test.start(json!({})).await;
        // So the first search lasts.
        let mut transaction = test.pool.begin().await.expect("a transaction");
        sqlx::query("LOCK TABLE event_subscription")
            .execute(&mut *transaction)
            .await
            .expect("locked");
        let waiting = "SELECT count(*) FROM pg_locks
            WHERE NOT granted AND relation = 'event_subscription'::regclass";
        let message = json!({"name": "paid"});
        let first = async { test.send(&message).await.ok(200) };
        let second = async {
            until("the first one searches", async || {
                test.number(waiting).await == 1
            })
            .await;
            test.send(&message).await.problem(503, "busy");
            assert_eq!(test.number(waiting).await, 1);
            transaction.rollback().await.expect("rolled back");
        };
        tokio::join!(first, second);
    })
    .await;
}

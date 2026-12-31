//! Send tasks and message events with an implementation over the REST API (ENG-3,
//! ENG-5, ENG-6): a worker does them as any external task.

mod common;

use common::*;
use serde_json::{Value, json};

/// A send task with a deadline, a message throw event and a message end event, beside
/// a user task.
const SENDING: &str = r#"<bpmn:startEvent id="S"/>
    <bpmn:parallelGateway id="Split"/>
    <bpmn:sendTask id="Task" camunda:type="external" camunda:topic="mail"/>
    <bpmn:boundaryEvent id="Late" attachedToRef="Task"><bpmn:timerEventDefinition><bpmn:timeDuration>P1D</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:boundaryEvent>
    <bpmn:intermediateThrowEvent id="Throw"><bpmn:messageEventDefinition camunda:type="external" camunda:topic="mail"/></bpmn:intermediateThrowEvent>
    <bpmn:endEvent id="End"><bpmn:messageEventDefinition camunda:class="com.acme.Mail"/></bpmn:endEvent>
    <bpmn:userTask id="User"/>
    <bpmn:sequenceFlow id="f0" sourceRef="S" targetRef="Split"/>
    <bpmn:sequenceFlow id="f1" sourceRef="Split" targetRef="Task"/>
    <bpmn:sequenceFlow id="f2" sourceRef="Split" targetRef="User"/>
    <bpmn:sequenceFlow id="f3" sourceRef="Task" targetRef="Throw"/>
    <bpmn:sequenceFlow id="f4" sourceRef="Throw" targetRef="End"/>"#;

impl Test {
    /// The elements at which the instance waits, with their types.
    async fn waiting(&self, id: &str) -> Vec<(String, String)> {
        let instance = self.instance(id).await;
        let waiting = instance["waiting"].as_array().expect("a list");
        let mut waiting: Vec<_> = waiting
            .iter()
            .map(|w| (text(&w["elementId"]), text(&w["elementType"])))
            .collect();
        waiting.sort();
        waiting
    }

    /// A worker does the only task of the topic, which belongs to this element.
    async fn work(&self, topic: &str, element: &str) -> Value {
        let body = json!({"workerId": "w", "maxTasks": 9,
            "topics": [{"topic": topic, "lockDuration": 600_000}]});
        let answer = self.post("/external-tasks/fetch-and-lock", &body).await;
        let tasks = answer.ok(200)["tasks"].clone();
        let [task] = tasks.as_array().expect("a list").as_slice() else {
            panic!("one task: {tasks}");
        };
        assert_eq!(task["elementId"], element);
        let path = format!("/external-tasks/{}/complete", text(&task["id"]));
        self.post(&path, &json!({"workerId": "w"})).await.ok(200)
    }

    async fn rows(&self, table_and_condition: &str) -> i64 {
        let count = format!("SELECT count(*) FROM {table_and_condition}");
        sqlx::query_scalar(sqlx::AssertSqlSafe(count))
            .fetch_one(&self.pool)
            .await
            .expect("a count")
    }
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |(a, b): &(&str, &str)| ((*a).to_owned(), (*b).to_owned());
    rows.iter().map(owned).collect()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_worker_sends_the_messages() {
    with_server(async |test| {
        test.deploy(SENDING).await;
        let id = test.start(json!({})).await;
        let user = ("User", "userTask");
        assert_eq!(
            test.waiting(&id).await,
            pairs(&[("Late", "boundaryEvent"), ("Task", "sendTask"), user])
        );
        // Nodes that do not know the new elements leave the task alone.
        assert_eq!(test.rows("external_task WHERE compiled_format = 8").await, 1);

        test.work("mail", "Task").await;
        assert_eq!(
            test.waiting(&id).await,
            pairs(&[("Throw", "intermediateThrowEvent"), user])
        );
        test.work("mail", "Throw").await;
        assert_eq!(
            test.waiting(&id).await,
            pairs(&[("End", "endEvent"), user])
        );
        let done = test.work("com.acme.Mail", "End").await;
        assert_eq!(done["state"], "active", "the user task is still open");

        // One entry for each element, ended.
        for (element, element_type) in [
            ("Task", "sendTask"),
            ("Throw", "intermediateThrowEvent"),
            ("End", "endEvent"),
        ] {
            let entries = format!(
                "hist_element_instance WHERE element_id = '{element}' AND element_type = '{element_type}'"
            );
            assert_eq!(test.rows(&entries).await, 1, "{element}");
            let ended = format!("{entries} AND state = 'completed'");
            assert_eq!(test.rows(&ended).await, 1, "{element}");
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_waiting_end_event_can_be_canceled() {
    with_server(async |test| {
        let body = r#"<bpmn:startEvent id="S"/>
            <bpmn:endEvent id="End"><bpmn:messageEventDefinition camunda:type="external" camunda:topic="mail"/></bpmn:endEvent>
            <bpmn:sequenceFlow id="f0" sourceRef="S" targetRef="End"/>"#;
        test.deploy(body).await;
        let id = test.start(json!({})).await;
        let path = format!("/process-instances/{id}/cancel");
        let canceled = test.post(&path, &json!({})).await.ok(200);
        assert_eq!(canceled["state"], "terminated");
        assert_eq!(test.rows("external_task").await, 0);
        let entries = "hist_element_instance WHERE element_id = 'End'";
        assert_eq!(test.rows(entries).await, 1);
        let ended = format!("{entries} AND state = 'canceled' AND ended_at IS NOT NULL");
        assert_eq!(test.rows(&ended).await, 1);
    })
    .await;
}

/// The history says which expression was `null`, as for a service task.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_priority_that_is_null_is_in_the_history() {
    with_server(async |test| {
        let body = r#"<bpmn:startEvent id="S"/>
            <bpmn:sendTask id="Task" camunda:type="external" camunda:topic="mail" camunda:taskPriority="${x}"/>
            <bpmn:endEvent id="End"><bpmn:messageEventDefinition camunda:type="external" camunda:topic="mail" camunda:taskPriority="${y}"/></bpmn:endEvent>
            <bpmn:sequenceFlow id="f0" sourceRef="S" targetRef="Task"/>
            <bpmn:sequenceFlow id="f1" sourceRef="Task" targetRef="End"/>"#;
        test.deploy(body).await;
        test.start(json!({"x": {"value": null}, "y": {"value": null}}))
            .await;
        test.work("mail", "Task").await;
        let not_set: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT element_id, expression FROM hist_warning WHERE source = 'field_not_set'
             ORDER BY element_id",
        )
        .fetch_all(&test.pool)
        .await
        .expect("the warnings");
        let expected = [("End", "${y}"), ("Task", "${x}")];
        assert_eq!(
            not_set,
            expected.map(|(element, of)| (element.into(), Some(of.into())))
        );
    })
    .await;
}

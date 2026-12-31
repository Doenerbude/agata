//! Sending messages in the core: send tasks, message throw events and message end
//! events with an implementation wait for a worker (ENG-3, ENG-5, ENG-6).

mod common;

use std::collections::BTreeMap;

use agata_engine::core::{
    Cause, Command, Definition, HistoryEvent, InstanceState, Kind, Outcome, RowChange, Start,
};
use agata_engine::variable::{Variable, VariableValue};
use common::{INSTANCE, definition, flows, run, steps};
use uuid::Uuid;

const EXTERNAL: &str = r#"camunda:type="external" camunda:topic="mail""#;

fn send_task(id: &str) -> String {
    format!(r#"<bpmn:sendTask id="{id}" {EXTERNAL}/>"#)
}

fn event(tag: &str, id: &str, settings: &str) -> String {
    format!(
        r#"<bpmn:{tag} id="{id}" {settings}><bpmn:messageEventDefinition {EXTERNAL}/></bpmn:{tag}>"#
    )
}

fn throw(id: &str) -> String {
    event("intermediateThrowEvent", id, "")
}

fn end(id: &str) -> String {
    event("endEvent", id, "")
}

fn model(elements: &str, pairs: &str) -> Definition {
    definition(&format!(
        r#"<bpmn:startEvent id="S"/>{elements}{}"#,
        flows(pairs)
    ))
}

fn text(value: &str) -> Variable {
    let limits = agata_feel::Limits::default();
    Variable::new(VariableValue::String(value.into()), &limits).expect("a valid value")
}

fn start(definition: &Definition) -> Outcome {
    let state = InstanceState::new(INSTANCE);
    run(definition, state, Command::Start(Start::default())).expect("the process starts")
}

fn find(definition: &Definition, state: &InstanceState, element: &str) -> Uuid {
    let idx = definition.process().by_id[element];
    let mut found = state.elements.iter().filter(|(_, row)| row.element == idx);
    *found.next().unwrap_or_else(|| panic!("{element}")).0
}

/// A worker completes the task of `element`.
fn complete(definition: &Definition, state: &InstanceState, element: &str) -> Outcome {
    let command = Command::CompleteExternalTask {
        element_instance: find(definition, state, element),
        variables: BTreeMap::from([("sent".to_owned(), text("yes"))]),
        local_variables: BTreeMap::from([("receipt".to_owned(), text("r1"))]),
    };
    run(definition, state.clone(), command).expect("the task is completed")
}

fn topic(definition: &Definition, outcome: &Outcome, element: &str) -> String {
    let id = find(definition, &outcome.state, element);
    assert_eq!(outcome.state.elements[&id].kind, Kind::ExternalTask);
    match &outcome.changes.external_tasks[&id] {
        RowChange::Insert(row) => row.topic.clone(),
        change => panic!("no new task: {change:?}"),
    }
}

#[test]
fn each_one_waits_for_a_worker_and_goes_on_when_it_is_done() {
    let elements = format!("{}{}{}", send_task("Task"), throw("Throw"), end("End"));
    let definition = model(&elements, "S>Task Task>Throw Throw>End");

    let mut outcome = start(&definition);
    assert_eq!(steps(&definition, &outcome), "start +S -S +Task !Task");
    for (element, after) in [
        ("Task", "sent= receipt= - +Throw !Throw"),
        ("Throw", "- +End !End"),
        ("End", "- end"),
    ] {
        assert!(outcome.state.is_running());
        assert_eq!(topic(&definition, &outcome, element), "mail");
        outcome = complete(&definition, &outcome.state, element);
        let steps = steps(&definition, &outcome);
        assert!(steps.ends_with(after), "{element}: {steps}");
    }
    assert!(!outcome.state.is_running());
    assert!(outcome.state.elements.is_empty());
}

/// The variables that a worker sets locally stay at the task.
#[test]
fn local_variables_of_the_worker_end_with_the_element() {
    for elements in [send_task("M"), throw("M"), end("M")] {
        let next = r#"<bpmn:userTask id="N"/>"#;
        let is_end = elements.starts_with("<bpmn:endEvent");
        // A path beside keeps the instance, so that its variables can be seen.
        let pairs = if is_end {
            "S>Split Split>M Split>N"
        } else {
            "S>Split Split>M M>N"
        };
        let elements = format!(r#"<bpmn:parallelGateway id="Split"/>{elements}{next}"#);
        let definition = model(&elements, pairs);
        let outcome = start(&definition);
        let outcome = complete(&definition, &outcome.state, "M");
        let names: Vec<&str> = outcome
            .state
            .variables
            .keys()
            .map(|k| k.1.as_str())
            .collect();
        assert_eq!(names, ["sent"], "{elements}");
    }
}

/// An end event that waits keeps the instance; the other paths go on.
#[test]
fn the_instance_ends_only_after_the_worker() {
    let elements = format!(
        r#"<bpmn:parallelGateway id="Split"/>{}<bpmn:userTask id="U"/><bpmn:endEvent id="E"/>"#,
        end("M")
    );
    let definition = model(&elements, "S>Split Split>M Split>U U>E");

    let outcome = start(&definition);
    let command = Command::CompleteUserTask {
        element_instance: find(&definition, &outcome.state, "U"),
        variables: BTreeMap::new(),
    };
    let outcome = run(&definition, outcome.state, command).expect("U is completed");
    assert!(outcome.state.is_running());
    assert!(outcome.stuck.is_none());

    let outcome = complete(&definition, &outcome.state, "M");
    assert!(!outcome.state.is_running());
}

#[test]
fn a_join_waits_for_a_throw_event_and_a_send_task() {
    let elements = format!(
        r#"<bpmn:parallelGateway id="Split"/>{}{}<bpmn:parallelGateway id="J"/><bpmn:userTask id="N"/>"#,
        throw("A"),
        send_task("B")
    );
    let definition = model(&elements, "S>Split Split>A Split>B A>J B>J J>N");

    let outcome = start(&definition);
    let outcome = complete(&definition, &outcome.state, "A");
    assert!(steps(&definition, &outcome).ends_with("- +J"));
    let outcome = complete(&definition, &outcome.state, "B");
    find(&definition, &outcome.state, "N");
}

#[test]
fn a_terminate_end_event_and_cancel_remove_the_waiting_task() {
    for waits in [send_task("M"), throw("M"), end("M")] {
        let is_end = waits.starts_with("<bpmn:endEvent");
        let elements = format!(
            r#"<bpmn:parallelGateway id="Split"/>{waits}<bpmn:userTask id="U"/><bpmn:endEvent id="T"><bpmn:terminateEventDefinition/></bpmn:endEvent>"#
        );
        let mut pairs = "S>Split Split>M Split>U U>T".to_owned();
        if !is_end {
            pairs.push_str(" M>T");
        }
        let definition = model(&elements, &pairs);
        let started = start(&definition);
        let task = find(&definition, &started.state, "M");

        let command = Command::CompleteUserTask {
            element_instance: find(&definition, &started.state, "U"),
            variables: BTreeMap::new(),
        };
        let terminated = run(&definition, started.state.clone(), command).expect("U is completed");
        let canceled = run(&definition, started.state, Command::Cancel).expect("canceled");
        for outcome in [terminated, canceled] {
            assert_eq!(outcome.changes.external_tasks[&task], RowChange::Delete);
            assert!(!outcome.state.is_running());
            let canceled = outcome.history.iter().filter(
                |event| matches!(event, HistoryEvent::ElementCanceled { id, .. } if *id == task),
            );
            assert_eq!(canceled.count(), 1, "{waits}");
        }
    }
}

/// An end event that waits, with async boundaries: a job before the task and one
/// after it.
#[test]
fn async_boundaries_of_an_end_event_surround_the_task() {
    let settings = r#"camunda:asyncBefore="true" camunda:asyncAfter="true""#;
    let definition = model(&event("endEvent", "M", settings), "S>M");

    let mut outcome = start(&definition);
    let id = find(&definition, &outcome.state, "M");
    assert!(matches!(
        outcome.state.elements[&id].kind,
        Kind::AsyncBefore { .. }
    ));
    let command = Command::ContinueAsync {
        element_instance: id,
    };
    outcome = run(&definition, outcome.state, command).expect("continued");
    topic(&definition, &outcome, "M");
    outcome = complete(&definition, &outcome.state, "M");
    let id = find(&definition, &outcome.state, "M");
    assert!(matches!(
        outcome.state.elements[&id].kind,
        Kind::AsyncAfter { flow: None }
    ));
    let command = Command::ContinueAsync {
        element_instance: id,
    };
    outcome = run(&definition, outcome.state, command).expect("continued");
    assert!(!outcome.state.is_running());
}

/// Without an implementation, a throw event does not wait, so a loop has to end
/// at the limit (NFR-15).
#[test]
fn a_loop_through_an_event_without_an_implementation_ends_at_the_limit() {
    let passes = |id: &str| {
        format!(
            r#"<bpmn:intermediateThrowEvent id="{id}"><bpmn:messageEventDefinition/></bpmn:intermediateThrowEvent>"#
        )
    };
    let definition = model(&format!("{}{}", passes("M"), passes("N")), "S>M M>N N>M");
    let state = InstanceState::new(INSTANCE);
    let error = run(&definition, state, Command::Start(Start::default())).expect_err("a limit");
    assert!(matches!(
        error.cause,
        Cause::TooManyElements { max: 10_000 }
    ));

    // With one, it waits in every round.
    let definition = model(&format!("{}{}", throw("M"), passes("N")), "S>M M>N N>M");
    let outcome = start(&definition);
    let outcome = complete(&definition, &outcome.state, "M");
    assert_eq!(topic(&definition, &outcome, "M"), "mail");
}

/// Inputs are set for the worker, also at an end event; outputs run when it is done.
#[test]
fn mappings_work_as_at_a_service_task() {
    let io = |outputs: &str| {
        format!(
            r#"<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="to">me</camunda:inputParameter>{outputs}</camunda:inputOutput></bpmn:extensionElements>"#
        )
    };
    let output = r#"<camunda:outputParameter name="done">${receipt}</camunda:outputParameter>"#;
    let elements = format!(
        r#"<bpmn:intermediateThrowEvent id="A">{}<bpmn:messageEventDefinition {EXTERNAL}/></bpmn:intermediateThrowEvent><bpmn:endEvent id="B">{}<bpmn:messageEventDefinition {EXTERNAL}/></bpmn:endEvent>"#,
        io(output),
        io("")
    );
    let definition = model(&elements, "S>A A>B");

    let outcome = start(&definition);
    assert_eq!(steps(&definition, &outcome), "start +S -S +A to= !A");
    let outcome = complete(&definition, &outcome.state, "A");
    let steps = steps(&definition, &outcome);
    assert!(
        steps.ends_with("sent= receipt= done= - +B to= !B"),
        "{steps}"
    );
}

/// A deadline at a send task works as at any external task.
#[test]
fn a_boundary_timer_of_a_send_task_fires() {
    let late = r#"<bpmn:boundaryEvent id="Late" attachedToRef="M"><bpmn:timerEventDefinition><bpmn:timeDuration>PT1H</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:boundaryEvent>"#;
    let elements = format!(
        r#"{}{late}<bpmn:userTask id="N"/><bpmn:userTask id="L"/>"#,
        send_task("M")
    );
    let definition = model(&elements, "S>M M>N Late>L");

    let outcome = start(&definition);
    let task = find(&definition, &outcome.state, "M");
    let event = find(&definition, &outcome.state, "Late");
    let command = Command::FireTimer {
        element_instance: event,
        due: None,
    };
    let outcome = run(&definition, outcome.state, command).expect("the timer fires");
    assert_eq!(outcome.changes.external_tasks[&task], RowChange::Delete);
    find(&definition, &outcome.state, "L");
}

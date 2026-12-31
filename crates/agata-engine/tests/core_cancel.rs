//! Canceling a part of an instance (ENG-7, ENG-8, ADR-0079, ADR-0081). The random
//! processes of `core_random.rs` cancel any part at any time; here are the cases that
//! must never change.

mod common;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, HistoryEvent, InstanceState, Kind, Outcome,
    RowChange, Start,
};
use agata_engine::variable::{Variable, VariableValue};
use common::{INSTANCE, cancel_part, definition, flows, run, steps};
use uuid::Uuid;

/// Nothing may be written.
static NOTHING: LazyLock<CommandLimits> = LazyLock::new(|| CommandLimits {
    max_elements: 0,
    max_written: 0,
    max_waiting: 0,
    max_instance_variables: 0,
    ..CommandLimits::default()
});

fn process(body: &str, pairs: &str) -> Definition {
    let flows = flows(pairs);
    definition(&format!(
        r#"<bpmn:startEvent id="S"/>{body}<bpmn:endEvent id="E"/>{flows}"#
    ))
}

fn user_tasks(ids: &[&str]) -> String {
    let task = |id: &&str| format!(r#"<bpmn:userTask id="{id}"/>"#);
    ids.iter().map(task).collect()
}

fn started(definition: &Definition) -> InstanceState {
    let start = Command::Start(Start {
        variables: [("kept".into(), number(1))].into(),
        ..Start::default()
    });
    let started = run(definition, InstanceState::new(INSTANCE), start);
    started.expect("it starts").state
}

fn number(value: i64) -> Variable {
    let limits = agata_feel::Limits::default();
    Variable::new(VariableValue::Integer(value), &limits).expect("a valid value")
}

/// The only element instance at `element`.
fn at(definition: &Definition, state: &InstanceState, element: &str) -> Uuid {
    let idx = definition.process().by_id[element];
    let mut found = state.elements.iter().filter(|(_, e)| e.element == idx);
    let (id, _) = found.next().expect("it waits");
    assert_eq!(found.next(), None, "several wait at {element}");
    *id
}

fn complete(definition: &Definition, state: &InstanceState, element: &str) -> Command {
    Command::CompleteUserTask {
        element_instance: at(definition, state, element),
        variables: BTreeMap::new(),
    }
}

/// The names of all that waits, sorted.
fn waiting(definition: &Definition, state: &InstanceState) -> Vec<String> {
    let elements = state.elements.values();
    let mut names: Vec<_> = elements
        .map(|e| definition.process().element(e.element).id.clone())
        .collect();
    names.sort();
    names
}

fn deleted<T>(rows: &BTreeMap<Uuid, RowChange<T>>) -> Vec<Uuid> {
    let is_deleted = |change: &RowChange<T>| matches!(change, RowChange::Delete);
    assert!(rows.values().all(is_deleted), "more than deleted");
    rows.keys().copied().collect()
}

fn sorted<const N: usize>(mut ids: [Uuid; N]) -> [Uuid; N] {
    ids.sort();
    ids
}

fn canceled(outcome: &Outcome) -> Vec<Uuid> {
    let id = |event: &HistoryEvent| match event {
        HistoryEvent::ElementCanceled { id } | HistoryEvent::BoundaryCanceled { id, .. } => *id,
        other => panic!("only canceled, not {other:?}"),
    };
    outcome.history.iter().map(id).collect()
}

/// A task with a variable, an external task in it, an async boundary in that, and a timer
/// that is attached to it: all of them go, under any limits. The other task goes on.
#[test]
fn a_part_goes_with_everything_in_it_and_attached_to_it() {
    let body = user_tasks(&["A", "B"])
        + r#"<bpmn:serviceTask id="X" camunda:type="external" camunda:topic="t"/>
        <bpmn:task id="W" camunda:asyncBefore="true"/>
        <bpmn:intermediateCatchEvent id="T"><bpmn:timerEventDefinition>
        <bpmn:timeDuration>PT1M</bpmn:timeDuration></bpmn:timerEventDefinition>
        </bpmn:intermediateCatchEvent>"#;
    let definition = process(&body, "S>A S>B S>X S>W S>T A>E B>E X>E W>E T>E");
    let mut state = started(&definition);
    let [a, x, w, t] = ["A", "X", "W", "T"].map(|id| at(&definition, &state, id));
    state.elements.get_mut(&x).expect("X").parent = Some(a);
    state.elements.get_mut(&w).expect("W").parent = Some(x);
    state.elements.get_mut(&t).expect("T").attached_to = Some(a);
    for id in [a, x] {
        state.variables.insert((id, "v".into()), number(2));
    }

    let part = cancel_part(&definition, state.clone(), a, &NOTHING).expect("canceled");
    assert_eq!(canceled(&part), sorted([a, x, w, t]));
    let changes = &part.changes;
    assert_eq!(deleted(&changes.elements), sorted([a, x, w, t]));
    assert_eq!(deleted(&changes.user_tasks), [a]);
    assert_eq!(deleted(&changes.external_tasks), [x]);
    assert_eq!(deleted(&changes.jobs), sorted([w, t]));
    let variables: Vec<_> = changes.variables.keys().map(|(scope, _)| *scope).collect();
    assert_eq!(variables, sorted([a, x]));
    assert_eq!(changes.instance, None);
    assert_eq!(waiting(&definition, &part.state), ["B"]);
    let left: Vec<_> = part.state.variables.keys().cloned().collect();
    assert_eq!(left, [(INSTANCE, "kept".to_owned())]);
    let command = complete(&definition, &part.state, "B");
    let done = run(&definition, part.state, command).expect("it goes on");
    assert_eq!(steps(&definition, &done), "- +E -E end");

    // Something inside goes alone.
    let part = cancel_part(&definition, state, w, &NOTHING).expect("canceled");
    assert_eq!(canceled(&part), [w]);
    assert_eq!(waiting(&definition, &part.state), ["A", "B", "T", "X"]);
}

/// A terminate end event cancels what is in its scope. The scope stays, and so do what is
/// attached to it and everything outside of it.
#[test]
fn terminate_cancels_only_its_scope() {
    let body = user_tasks(&["A", "B", "C", "D", "O"])
        + r#"<bpmn:endEvent id="T"><bpmn:terminateEventDefinition/></bpmn:endEvent>"#;
    let definition = process(&body, "S>A S>B S>C S>D S>O A>T B>E C>E D>E O>E");
    let mut state = started(&definition);
    let [scope, a, b, c, d] = ["O", "A", "B", "C", "D"].map(|id| at(&definition, &state, id));
    state.elements.get_mut(&a).expect("A").parent = Some(scope);
    state.elements.get_mut(&b).expect("B").parent = Some(scope);
    state.elements.get_mut(&c).expect("C").parent = Some(b);
    state.elements.get_mut(&d).expect("D").attached_to = Some(scope);
    let command = complete(&definition, &state, "A");
    let outcome = run(&definition, state, command).expect("it goes on");
    let started: Vec<_> = outcome
        .history
        .iter()
        .filter_map(|event| match event {
            HistoryEvent::ElementStarted { parent, .. } => Some(*parent),
            _ => None,
        })
        .collect();
    assert_eq!(started, [Some(scope)]);
    assert_eq!(steps(&definition, &outcome), "- x x +T -T");
    assert_eq!(waiting(&definition, &outcome.state), ["D", "O"]);
}

/// The path to B has not started when the terminate end event does, and never will.
#[test]
fn terminate_drops_the_paths_that_have_not_started_in_its_scope() {
    let body = user_tasks(&["A", "B", "O"])
        + r#"<bpmn:endEvent id="T"><bpmn:terminateEventDefinition/></bpmn:endEvent>"#;
    let definition = process(&body, "S>A S>O A>T A>B B>E O>E");
    let mut state = started(&definition);
    let [scope, a] = ["O", "A"].map(|id| at(&definition, &state, id));
    state.elements.get_mut(&a).expect("A").parent = Some(scope);
    let command = complete(&definition, &state, "A");
    let outcome = run(&definition, state, command).expect("it goes on");
    assert_eq!(steps(&definition, &outcome), "- +T -T");
    assert_eq!(waiting(&definition, &outcome.state), ["O"]);
}

/// A round of a join that is canceled takes the paths that have arrived with it, and no
/// other ones: the next round then waits for the same flows as before.
#[test]
fn a_canceled_round_of_a_join_does_not_count() {
    let body = user_tasks(&["A", "B", "C"]) + r#"<bpmn:parallelGateway id="J"/>"#;
    let definition = process(&body, "S>A S>B S>C A>A A>J B>J C>J J>E");
    let mut state = started(&definition);
    let mut round = None;
    for _ in 0..2 {
        let command = complete(&definition, &state, "A");
        state = run(&definition, state, command).expect("it goes on").state;
        let join = definition.process().by_id["J"];
        let mut joins = state.elements.iter().filter(|(_, e)| e.element == join);
        round = round.or_else(|| joins.next().map(|(id, _)| *id));
    }
    let part = cancel_part(&definition, state, round.expect("a round"), &NOTHING);
    let mut state = part.expect("canceled").state;
    assert_eq!(waiting(&definition, &state), ["A", "B", "C", "J"]);
    for (task, expected) in [("B", "-"), ("C", "- - +E -E")] {
        let command = complete(&definition, &state, task);
        let outcome = run(&definition, state, command).expect("it goes on");
        assert_eq!(steps(&definition, &outcome), expected, "{task}");
        state = outcome.state;
    }
}

/// If only joins are left, the instance is stuck, and if nothing is left, it ends.
#[test]
fn without_the_part_an_instance_is_stuck_or_ends() {
    let body = user_tasks(&["A", "B"]) + r#"<bpmn:parallelGateway id="J"/>"#;
    let definition = process(&body, "S>A S>B A>J B>J J>E");
    let state = started(&definition);
    let command = complete(&definition, &state, "A");
    let state = run(&definition, state, command).expect("it goes on").state;
    let task = at(&definition, &state, "B");
    let stuck = cancel_part(&definition, state, task, &NOTHING).expect("canceled");
    let joins = stuck.stuck.expect("stuck").joins;
    assert_eq!(joins.len(), 1);
    let ended = cancel_part(&definition, stuck.state, joins[0].id, &NOTHING).expect("canceled");
    assert_eq!(steps(&definition, &ended), "x end");
    let end = ended.end.expect("an end");
    assert!(!end.canceled, "nobody has canceled the instance");
    assert_eq!(end.variables, [("kept".to_owned(), number(1))].into());
}

/// Whoever removes an element and forgets what is in it or attached to it gets an error,
/// and the instance stays as it was.
#[test]
fn a_forgotten_child_is_an_error() {
    let definition = process(&user_tasks(&["A", "B"]), "S>A S>B A>E B>E");
    let state = started(&definition);
    let [a, b] = ["A", "B"].map(|id| at(&definition, &state, id));
    for attached in [false, true] {
        let mut state = state.clone();
        let inner = state.elements.get_mut(&b).expect("B");
        if attached {
            inner.attached_to = Some(a);
        } else {
            inner.parent = Some(a);
        }
        let command = complete(&definition, &state, "A");
        let error = run(&definition, state, command).expect_err("B would be left");
        assert!(
            matches!(error.cause, Cause::LeftBehind(id) if id == b),
            "{error}"
        );
        assert_eq!(error.element.as_deref(), Some("B"));
    }
}

#[test]
fn only_what_waits_can_be_canceled() {
    let definition = process(&user_tasks(&["A"]), "S>A A>E");
    let state = started(&definition);
    let unknown = Uuid::from_u128(u128::MAX);
    let error = cancel_part(&definition, state, unknown, &NOTHING).expect_err("unknown");
    assert!(matches!(error.cause, Cause::NoSuchElementInstance(id) if id == unknown));
    let ended = InstanceState::new(INSTANCE);
    let error = cancel_part(&definition, ended, unknown, &NOTHING).expect_err("not running");
    assert!(matches!(error.cause, Cause::NotRunning));
}

/// The depth is no recursion, and each element is looked at once.
#[test]
fn a_part_can_be_large_and_deep() {
    let definition = process(&user_tasks(&["A", "B"]), "S>A S>B A>E B>E");
    let mut state = started(&definition);
    let [a, b] = ["A", "B"].map(|id| at(&definition, &state, id));
    let row = state.elements[&b].clone();
    // A chain of 10,000, each in the one before it.
    let mut outer = a;
    for n in 0..10_000_u128 {
        let id = Uuid::from_u128(u128::MAX - n);
        let mut inner = row.clone();
        inner.parent = Some(outer);
        assert_eq!(inner.kind, Kind::UserTask);
        state.elements.insert(id, inner);
        outer = id;
    }
    let part = cancel_part(&definition, state, a, &NOTHING).expect("canceled");
    assert_eq!(part.history.len(), 10_001);
    assert_eq!(waiting(&definition, &part.state), ["B"]);
}

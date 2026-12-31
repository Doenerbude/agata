//! Async boundaries (ENG-10; ADR-0056, ADR-0058 points 5 and 7, ADR-0059).

mod common;

use std::collections::BTreeMap;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, ElementInstance, ExecutionError, Field,
    HistoryEvent, InstanceState, Kind, Outcome, RowChange, Start,
};
use agata_engine::expr::ExprOptions;
use agata_engine::variable::{Variable, VariableValue};
use agata_model::model::FlowIdx;
use common::{INSTANCE, definition, flows, parse_process, run, run_with, steps};
use uuid::Uuid;

const S: &str = r#"<bpmn:startEvent id="S"/>"#;
const BEFORE: &str = r#"camunda:asyncBefore="true""#;
const AFTER: &str = r#"camunda:asyncAfter="true""#;
const BOTH: &str = r#"camunda:asyncBefore="true" camunda:asyncAfter="true""#;

fn number(value: i64) -> Variable {
    Variable::new(
        VariableValue::Integer(value),
        &agata_feel::Limits::default(),
    )
    .expect("a valid value")
}

fn numbers(values: &[(&str, i64)]) -> BTreeMap<String, Variable> {
    values
        .iter()
        .map(|(name, value)| ((*name).to_owned(), number(*value)))
        .collect()
}

/// An element with the input `i` and the output `o`, both from expressions.
fn with_io(kind: &str, id: &str, attributes: &str, input: &str, output: &str) -> String {
    format!(
        r#"<bpmn:{kind} id="{id}" {attributes}><bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="i">{input}</camunda:inputParameter><camunda:outputParameter name="o">{output}</camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:{kind}>"#
    )
}

fn element(kind: &str, id: &str, attributes: &str) -> String {
    format!(r#"<bpmn:{kind} id="{id}" {attributes}/>"#)
}

fn flow(id: &str, from: &str, to: &str, condition: &str) -> String {
    format!(
        r#"<bpmn:sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}"><bpmn:conditionExpression>{condition}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
    )
}

fn try_start(definition: &Definition, limits: &CommandLimits) -> Result<Outcome, ExecutionError> {
    let start = Start {
        variables: numbers(&[("n", 5)]),
        ..Start::default()
    };
    let state = InstanceState::new(INSTANCE);
    run_with(definition, state, Command::Start(start), limits)
}

fn start(definition: &Definition) -> Outcome {
    try_start(definition, &CommandLimits::default()).expect("the process starts")
}

fn go_on(element_instance: Uuid) -> Command {
    Command::ContinueAsync { element_instance }
}

fn resume(definition: &Definition, state: &InstanceState, id: Uuid) -> Outcome {
    run(definition, state.clone(), go_on(id)).expect("it goes on")
}

/// What waits, in the order of the IDs: `>A` before `A`, `A>` after it without a
/// flow, `A>f` after it with the flow `f`, `A` for a task.
fn waits(definition: &Definition, state: &InstanceState) -> String {
    let process = definition.process();
    let shown: Vec<_> = state
        .elements
        .values()
        .map(|instance| {
            assert_eq!(instance.parent, None);
            let id = &process.element(instance.element).id;
            match &instance.kind {
                Kind::AsyncBefore { .. } => format!(">{id}"),
                Kind::AsyncAfter { flow: None } => format!("{id}>"),
                Kind::AsyncAfter { flow: Some(flow) } => {
                    format!("{id}>{}", process.flow(*flow).id)
                }
                _ => id.clone(),
            }
        })
        .collect();
    shown.join(" ")
}

/// The ID of what waits at this place in the list of [`waits`].
fn nth(state: &InstanceState, place: usize) -> Uuid {
    *state.elements.keys().nth(place).expect("it waits")
}

fn only(state: &InstanceState) -> Uuid {
    assert_eq!(state.elements.len(), 1);
    nth(state, 0)
}

/// Runs the process and continues the first boundary until the end. The steps
/// of the commands, with `|` between them.
fn all_steps(body: &str) -> String {
    let definition = definition(body);
    let mut outcome = start(&definition);
    let mut all = vec![steps(&definition, &outcome)];
    while outcome.state.is_running() {
        outcome = resume(&definition, &outcome.state, nth(&outcome.state, 0));
        all.push(steps(&definition, &outcome));
    }
    all.join(" | ")
}

fn names(state: &InstanceState) -> Vec<&str> {
    state
        .variables
        .keys()
        .map(|(_, name)| name.as_str())
        .collect()
}

#[test]
fn inputs_run_only_after_the_boundary_before() {
    let body = format!(
        "{S}{}{}",
        with_io("task", "A", BEFORE, "= n + 1", "= i"),
        flows("S>A")
    );
    let definition = definition(&body);
    let first = start(&definition);
    assert_eq!(steps(&definition, &first), "start n= +S -S");
    assert_eq!(waits(&definition, &first.state), ">A");
    assert_eq!(names(&first.state), ["n"]);
    let id = only(&first.state);
    let row = ElementInstance {
        element: definition.process().by_id["A"],
        parent: None,
        attached_to: None,
        kind: Kind::AsyncBefore {
            arrived_by: Some(FlowIdx(0)),
        },
    };
    assert_eq!(
        first.changes.elements,
        [(id, RowChange::Insert(row))].into()
    );

    let second = resume(&definition, &first.state, id);
    assert_eq!(steps(&definition, &second), "+A i= o= -A end");
    assert_eq!(second.changes.elements, [(id, RowChange::Delete)].into());
    assert_eq!(second.state, InstanceState::new(INSTANCE));
}

#[test]
fn every_token_waits_on_its_own_before() {
    let body = format!(
        "{S}{}{}{}",
        element("task", "A", ""),
        element("task", "B", BEFORE),
        flows("S>A S>B A>B")
    );
    let definition = definition(&body);
    let state = start(&definition).state;
    assert_eq!(waits(&definition, &state), ">B >B");
    let by: Vec<_> = state.elements.values().map(|e| e.kind.clone()).collect();
    // The path through A comes first.
    let arrived = |flow| Kind::AsyncBefore {
        arrived_by: Some(FlowIdx(flow)),
    };
    assert_eq!(by, [arrived(2), arrived(1)]);
    // In any order, and the instance ends with the last one.
    let second = resume(&definition, &state, nth(&state, 1));
    assert_eq!(steps(&definition, &second), "+B -B");
    assert_eq!(second.state.elements.len(), 1);
    let third = resume(&definition, &second.state, only(&second.state));
    assert_eq!(steps(&definition, &third), "+B -B end");
}

/// ADR-0058 points 5 and 7: result, conditions, outputs, scope, boundary.
#[test]
fn every_chosen_flow_waits_on_its_own_after() {
    let body = format!(
        "{S}{}{}{}{}{}{}{}{}",
        with_io("task", "A", AFTER, "= 1", "= 0"),
        element("task", "X", ""),
        element("task", "Y", ""),
        element("task", "Z", ""),
        flows("S>A"),
        flow("x", "A", "X", "= n = 5"),
        flow("y", "A", "Y", "= n = 6"),
        // The input is gone after the boundary.
        flow("z", "A", "Z", "= i = 1"),
    );
    let definition = definition(&body);
    let first = start(&definition);
    assert_eq!(steps(&definition, &first), "start n= +S -S +A i= o= -A");
    assert_eq!(waits(&definition, &first.state), "A>x A>z");
    assert_eq!(names(&first.state), ["n", "o"]);

    // The conditions would not hold any more.
    let mut state = first.state;
    let key = (INSTANCE, "n".to_owned());
    state.variables.insert(key, number(6)).expect("n is there");
    let second = resume(&definition, &state, nth(&state, 1));
    assert_eq!(steps(&definition, &second), "+Z -Z");
    assert_eq!(waits(&definition, &second.state), "A>x");
    let third = resume(&definition, &second.state, only(&second.state));
    assert_eq!(steps(&definition, &third), "+X -X end");
}

#[test]
fn an_activity_without_outgoing_flows_waits_once_after() {
    let body = format!(
        "{S}{}{}",
        with_io("task", "A", AFTER, "= 1", "= i"),
        flows("S>A")
    );
    let definition = definition(&body);
    let first = start(&definition);
    // The outputs do not wait (ADR-0058, consequences).
    assert_eq!(steps(&definition, &first), "start n= +S -S +A i= o= -A");
    assert_eq!(waits(&definition, &first.state), "A>");
    let second = resume(&definition, &first.state, only(&first.state));
    assert_eq!(steps(&definition, &second), "end");
    assert_eq!(second.state, InstanceState::new(INSTANCE));
}

#[test]
fn every_kind_of_element_can_have_boundaries() {
    for kind in ["task", "manualTask", "intermediateThrowEvent"] {
        let body = |attributes| {
            format!(
                "{S}{}{}{}",
                element(kind, "A", attributes),
                element("endEvent", "E", ""),
                flows("S>A A>E")
            )
        };
        for (attributes, expected) in [
            (BEFORE, "start n= +S -S | +A -A +E -E end"),
            // The old name of `asyncBefore`.
            (
                r#"camunda:async="true""#,
                "start n= +S -S | +A -A +E -E end",
            ),
            (AFTER, "start n= +S -S +A -A | +E -E end"),
            (BOTH, "start n= +S -S | +A -A | +E -E end"),
        ] {
            assert_eq!(
                all_steps(&body(attributes)),
                expected,
                "{kind} {attributes}"
            );
        }
    }
    let end = format!("{S}{}{}", element("endEvent", "E", BOTH), flows("S>E"));
    assert_eq!(all_steps(&end), "start n= +S -S | +E -E | end");
}

/// The instance has started, with its variables, and waits.
#[test]
fn a_start_event_can_have_boundaries() {
    let body = format!(
        "{}{}{}",
        element(
            "startEvent",
            "S",
            &format!(r#"{BOTH} camunda:initiator="who""#)
        ),
        element("task", "A", ""),
        flows("S>A")
    );
    let definition = definition(&body);
    let first = start(&definition);
    assert_eq!(steps(&definition, &first), "start who= n=");
    assert!(first.changes.instance.is_some());
    let kinds: Vec<_> = first.state.elements.values().map(|e| &e.kind).collect();
    assert_eq!(kinds, [&Kind::AsyncBefore { arrived_by: None }]);
    let again = run(
        &definition,
        first.state.clone(),
        Command::Start(Start::default()),
    )
    .expect_err("it runs");
    assert!(matches!(again.cause, Cause::AlreadyStarted), "{again}");
    assert_eq!(all_steps(&body), "start who= n= | +S -S | +A -A end");
}

#[test]
fn an_exclusive_gateway_keeps_its_flow() {
    let body = format!(
        "{S}{}{}{}{}{}{}",
        element("exclusiveGateway", "G", BOTH),
        element("task", "X", ""),
        element("task", "Y", ""),
        flows("S>G"),
        flow("x", "G", "X", "= n = 6"),
        flow("y", "G", "Y", "= n = 5"),
    );
    assert_eq!(all_steps(&body), "start n= +S -S | +G -G | +Y -Y end");
}

/// The boundaries and the task between them have an ID each.
#[test]
fn a_user_task_can_have_both_boundaries() {
    let body = format!(
        "{S}{}{}",
        with_io("userTask", "A", BOTH, "= n + 1", "= r + i"),
        flows("S>A")
    );
    let definition = definition(&body);
    let first = start(&definition);
    assert!(first.changes.user_tasks.is_empty());
    let before = only(&first.state);

    let second = resume(&definition, &first.state, before);
    assert_eq!(steps(&definition, &second), "+A i= !A");
    assert_eq!(waits(&definition, &second.state), "A");
    let task = only(&second.state);
    assert_eq!(second.changes.elements[&before], RowChange::Delete);
    assert!(matches!(
        second.history[0],
        HistoryEvent::ElementStarted { id, .. } if id == task
    ));

    let done = Command::CompleteUserTask {
        element_instance: task,
        variables: numbers(&[("r", 1)]),
    };
    let third = run(&definition, second.state, done).expect("it goes on");
    assert_eq!(waits(&definition, &third.state), "A>");
    assert_eq!(names(&third.state), ["n", "o", "r"]);
    assert_eq!(
        third.history.last(),
        Some(&HistoryEvent::ElementEnded { id: task })
    );
    let after = only(&third.state);
    assert!(before != task && task != after && after != before);
    let last = resume(&definition, &third.state, after);
    assert_eq!(steps(&definition, &last), "end");
}

/// Each round is a command of its own, so the limits start anew (ADR-0059).
#[test]
fn a_loop_over_a_boundary_has_no_end() {
    let limits = CommandLimits {
        max_elements: 2,
        max_waiting: 1,
        ..CommandLimits::default()
    };
    for attributes in [BEFORE, AFTER] {
        let body = format!(
            "{S}{}{}{}",
            element("task", "A", attributes),
            element("task", "B", ""),
            flows("S>A A>B B>A")
        );
        let definition = definition(&body);
        let mut state = try_start(&definition, &limits).expect("it waits").state;
        for _ in 0..5 {
            let id = only(&state);
            let outcome = run_with(&definition, state, go_on(id), &limits).expect("it waits");
            assert_eq!(outcome.changes.elements.len(), 2);
            state = outcome.state;
        }
    }
}

/// An element counts once: in the command that enters it.
#[test]
fn a_boundary_before_is_not_an_element_that_is_entered() {
    let body = format!("{S}{}{}", element("task", "A", BEFORE), flows("S>A"));
    let definition = definition(&body);
    let limits = |max_elements| CommandLimits {
        max_elements,
        ..CommandLimits::default()
    };
    let state = try_start(&definition, &limits(1)).expect("only S").state;
    let id = only(&state);
    let error = run_with(&definition, state.clone(), go_on(id), &limits(0)).expect_err("A counts");
    assert!(matches!(error.cause, Cause::TooManyElements { max: 0 }));
    run_with(&definition, state, go_on(id), &limits(1)).expect("only A");
}

/// ADR-0059: a boundary waits like a task, and its row counts.
#[test]
fn boundaries_count_towards_the_limits() {
    let targets: String = ["A", "B", "C"]
        .iter()
        .map(|id| element("task", id, BEFORE))
        .collect();
    let before = format!("{S}{targets}{}", flows("S>A S>B S>C"));
    let after = format!(
        "{}{}{}",
        element("startEvent", "S", AFTER),
        targets.replace(BEFORE, ""),
        flows("S>A S>B S>C")
    );
    for (body, element) in [(before, "C"), (after, "S")] {
        let definition = definition(&body);
        let waiting = |max_waiting| CommandLimits {
            max_waiting,
            ..CommandLimits::default()
        };
        try_start(&definition, &waiting(3)).expect("just enough");
        let error = try_start(&definition, &waiting(2)).expect_err("too many");
        assert_eq!(error.element.as_deref(), Some(element));
        assert!(matches!(error.cause, Cause::TooManyWaiting { max: 2 }));

        // The instance and `n`, each as a row and a step, with one byte for the
        // name; S starts and ends; three boundaries, each with a job.
        let size = 12 * 64 + 2;
        let written = |max_written| CommandLimits {
            max_written,
            ..CommandLimits::default()
        };
        try_start(&definition, &written(size)).expect("just enough");
        let error = try_start(&definition, &written(size - 1)).expect_err("too much");
        assert!(matches!(error.cause, Cause::TooMuchWritten { .. }));
    }
}

#[test]
fn only_a_boundary_can_be_continued() {
    let body = format!(
        "{S}{}{}{}",
        element("userTask", "A", ""),
        element("task", "B", BEFORE),
        flows("S>A S>B")
    );
    let definition = definition(&body);
    let state = start(&definition).state;
    let (task, boundary) = (nth(&state, 0), nth(&state, 1));
    let fails = |state: &InstanceState, command| {
        run(&definition, state.clone(), command).expect_err("it cannot go on")
    };
    let error = fails(&state, go_on(task));
    assert_eq!(
        error.to_string(),
        "element 'A': the element does not wait as an async boundary"
    );
    let done = Command::CompleteUserTask {
        element_instance: boundary,
        variables: BTreeMap::new(),
    };
    assert!(matches!(fails(&state, done).cause, Cause::WrongKind { .. }));

    let next = resume(&definition, &state, boundary).state;
    for (state, id) in [
        (&state, Uuid::from_u128(99)),
        (&state, INSTANCE),
        (&next, boundary),
    ] {
        let error = fails(state, go_on(id));
        assert!(matches!(error.cause, Cause::NoSuchElementInstance(_)));
        assert_eq!(error.element, None);
    }
    let new = InstanceState::new(INSTANCE);
    assert!(matches!(
        fails(&new, go_on(boundary)).cause,
        Cause::NotRunning
    ));
}

/// A flow from one boundary to the next: the second one keeps the flow.
#[test]
fn a_boundary_after_leads_to_a_boundary_before() {
    let body = format!(
        "{S}{}{}{}",
        element("task", "A", AFTER),
        element("task", "B", BEFORE),
        flows("S>A A>B")
    );
    let definition = definition(&body);
    let state = start(&definition).state;
    let outcome = resume(&definition, &state, only(&state));
    assert_eq!(steps(&definition, &outcome), "");
    assert_eq!(waits(&definition, &outcome.state), ">B");
    let arrived_by = Some(FlowIdx(1));
    let waiting = &outcome.state.elements[&only(&outcome.state)];
    assert_eq!(waiting.kind, Kind::AsyncBefore { arrived_by });
}

/// A state of another process ends with an error, not with a panic.
#[test]
fn a_boundary_of_another_process_is_not_continued() {
    let body = format!("{S}{}{}", element("task", "A", AFTER), flows("S>A A>A"));
    let state = start(&definition(&body)).state;
    let id = only(&state);
    // The first has no such element, the second no such flow, and in the third
    // the flow leaves another element.
    let two = format!("{S}{}", element("task", "A", ""));
    for other in [
        S.to_owned(),
        format!("{two}{}", flows("S>A")),
        format!("{two}{}", flows("S>A S>A")),
    ] {
        let error = run(&definition(&other), state.clone(), go_on(id)).expect_err("another one");
        assert!(
            matches!(error.cause, Cause::NoSuchElementInstance(_)),
            "{error}"
        );
    }
    // Without a flow, although the element has one: the path would be lost.
    let last = format!("{S}{}{}", element("task", "A", AFTER), flows("S>A"));
    let state = start(&definition(&last)).state;
    let error = run(&definition(&body), state.clone(), go_on(only(&state)));
    let error = error.expect_err("another one");
    assert!(
        matches!(error.cause, Cause::NoSuchElementInstance(_)),
        "{error}"
    );
}

/// ADR-0056 point 3: the boundary still waits and can be continued again.
#[test]
fn a_failure_after_the_boundary_keeps_it() {
    let body = |attributes: &str| {
        format!(
            "{S}{}{}{}{}{}",
            element("task", "A", attributes),
            element("exclusiveGateway", "G", ""),
            flows("S>A A>G"),
            flow("x", "G", "A", "= n = 6"),
            flow("y", "G", "A", "= n = 7"),
        )
    };
    for attributes in [BEFORE, AFTER] {
        let definition = definition(&body(attributes));
        let mut state = start(&definition).state;
        let id = only(&state);
        for _ in 0..2 {
            let error = run(&definition, state.clone(), go_on(id)).expect_err("no flow matches");
            assert_eq!(error.element.as_deref(), Some("G"));
            assert!(matches!(error.cause, Cause::NoMatchingFlow), "{error}");
        }
        let key = (INSTANCE, "n".to_owned());
        state.variables.insert(key, number(6)).expect("n is there");
        resume(&definition, &state, id);
    }
}

/// What the job of the only boundary has: its attempts and the text of its cycle.
fn job(outcome: &Outcome) -> (u32, &str) {
    let jobs: Vec<_> = outcome.changes.jobs.values().collect();
    let [RowChange::Insert(job)] = jobs[..] else {
        panic!("not one new job: {jobs:?}");
    };
    (job.retry_cycle.attempts(), job.retry_cycle.as_str())
}

fn with_cycle(kind: &str, attributes: &str, cycle: &str) -> String {
    format!(
        r#"{S}<bpmn:{kind} id="A" {attributes}><bpmn:extensionElements><camunda:failedJobRetryTimeCycle>{cycle}</camunda:failedJobRetryTimeCycle></bpmn:extensionElements></bpmn:{kind}>{}"#,
        flows("S>A")
    )
}

/// ADR-0066 point 5: the cycle is evaluated when the job is created, before and
/// after the element.
#[test]
fn every_boundary_has_a_job_with_its_retry_cycle() {
    let plain = definition(&format!(
        "{S}{}{}",
        element("task", "A", BEFORE),
        flows("S>A")
    ));
    let first = start(&plain);
    assert_eq!(job(&first), (3, "PT10S,PT1M"), "the default");
    let id = only(&first.state);
    assert_eq!(first.changes.jobs.keys().copied().collect::<Vec<_>>(), [id]);
    let last = resume(&plain, &first.state, id);
    assert_eq!(last.changes.jobs[&id], RowChange::Delete);

    let limits = CommandLimits {
        default_retry_cycle: "R7/PT1H".parse().expect("a cycle"),
        ..CommandLimits::default()
    };
    let other = try_start(&plain, &limits).expect("it starts");
    assert_eq!(job(&other), (7, "R7/PT1H"));

    for attributes in [BEFORE, AFTER] {
        for (cycle, expected) in [
            ("R5/PT1M", (5, "R5/PT1M")),
            (" PT1M, PT2M ", (3, "PT1M, PT2M")),
            (r#"= "R" + string(n) + "/PT1M""#, (5, "R5/PT1M")),
            ("= if n = 5 then null else 1", (3, "PT10S,PT1M")),
        ] {
            let definition = definition(&with_cycle("task", attributes, cycle));
            assert_eq!(job(&start(&definition)), expected, "{attributes} {cycle}");
        }
    }
}

/// ADR-0066 point 5: the default of the caller is for elements without a cycle and for
/// those whose cycle is `null`; that of an element wins.
#[test]
fn the_default_cycle_of_the_limits_is_only_for_elements_without_one() {
    let limits = CommandLimits {
        default_retry_cycle: "R7/PT1H".parse().expect("a cycle"),
        ..CommandLimits::default()
    };
    for (cycle, expected) in [
        ("R5/PT1M", (5, "R5/PT1M")),
        ("= null", (7, "R7/PT1H")),
        ("${null}", (7, "R7/PT1H")),
    ] {
        let definition = definition(&with_cycle("task", BEFORE, cycle));
        let outcome = try_start(&definition, &limits).expect("it starts");
        assert_eq!(job(&outcome), expected, "{cycle}");
    }
}

/// The default can be long, and every job stores it.
#[test]
fn a_default_cycle_counts_in_what_a_command_writes() {
    let definition = definition(&format!(
        "{S}{}{}",
        element("task", "A", BEFORE),
        flows("S>A")
    ));
    let long = ["PT1M"; 200].join(",");
    let limits = |cycle: &str| CommandLimits {
        default_retry_cycle: cycle.parse().expect("a cycle"),
        max_written: 1_000,
        ..CommandLimits::default()
    };
    try_start(&definition, &limits("PT1M")).expect("a short one fits");
    let problem = try_start(&definition, &limits(&long)).expect_err("too much");
    assert!(
        format!("{problem:?}").contains("TooMuchWritten"),
        "{problem:?}"
    );
}

/// ADR-0073: when the task is created, not when its path comes to the boundary.
#[test]
fn a_name_behind_a_boundary_has_the_variables_of_its_task() {
    let definition = definition(&format!(
        "{S}{}{}{}",
        element("userTask", "A", ""),
        element("userTask", "B", &format!(r#"{BEFORE} name="${{n}}""#)),
        flows("S>A S>B")
    ));
    let first = start(&definition);
    assert_eq!(first.changes.user_tasks.len(), 1);
    let place = first
        .state
        .elements
        .values()
        .position(|e| e.kind == Kind::UserTask);
    let user_task = nth(&first.state, place.expect("a task"));
    let done = Command::CompleteUserTask {
        element_instance: user_task,
        variables: numbers(&[("n", 9)]),
    };
    let second = run(&definition, first.state, done).expect("it goes on");
    let third = resume(&definition, &second.state, only(&second.state));
    let [RowChange::Insert(row)] = &third.changes.user_tasks.values().collect::<Vec<_>>()[..]
    else {
        panic!("{:?}", third.changes);
    };
    assert_eq!(row.name.as_deref(), Some("9"));
}

#[test]
fn a_retry_cycle_that_is_null_is_in_the_history() {
    let definition = definition(&with_cycle("task", BEFORE, "= null"));
    let first = start(&definition);
    assert_eq!(steps(&definition, &first), "start n= +S -S ~retry cycle");
    let id = only(&first.state);
    let not_set = |event: &HistoryEvent| matches!(event, HistoryEvent::FieldNotSet { id: found, .. } if *found == id);
    assert!(first.history.iter().any(not_set));
}

#[test]
fn a_retry_cycle_with_a_mistake_is_an_error_of_the_command() {
    for cycle in [
        "= n",
        "= missing",
        r#"= "often""#,
        r#"= "P366D""#,
        r#"= ",""#,
        r#"= "PT1M,R3/PT1M""#,
        "${missing}",
    ] {
        for attributes in [BEFORE, AFTER] {
            let definition = definition(&with_cycle("task", attributes, cycle));
            let error = try_start(&definition, &CommandLimits::default()).expect_err(cycle);
            assert_eq!(error.element.as_deref(), Some("A"));
            assert!(matches!(error.cause, Cause::Field { .. }), "{error}");
        }
    }
}

/// The warnings of the retry cycle of the only new job.
fn cycle_warnings(outcome: &Outcome) -> Vec<String> {
    let of_field = |event: &HistoryEvent| match event {
        HistoryEvent::FieldWarnings { warnings, .. } => warnings.clone(),
        _ => Vec::new(),
    };
    outcome
        .history
        .iter()
        .flat_map(of_field)
        .map(|w| w.message)
        .collect()
}

/// JOB-5: the result of an expression follows the rules of a literal.
#[test]
fn a_retry_cycle_of_an_expression_that_is_changed_is_a_warning() {
    const SHORT: &str = "a pause shorter than 1 second is 1 second";
    const MANY: &str = "there are at most 10000 attempts";
    for (cycle, attempts, warnings) in [
        ("R0/PT1M", 1, &[][..]),
        ("PT1M,,,", 2, &[]),
        ("R/PT1M", 10_000, &[MANY]),
        ("R10001/PT1M", 10_000, &[MANY]),
        ("PT0S", 2, &[SHORT]),
        ("PT1M,,PT5M", 4, &[SHORT]),
        ("R/PT0S", 10_000, &[MANY, SHORT]),
    ] {
        for attributes in [BEFORE, AFTER] {
            let body = with_cycle("task", attributes, &format!(r#"= "{cycle}""#));
            let outcome = start(&definition(&body));
            assert_eq!(job(&outcome), (attempts, cycle));
            let found = cycle_warnings(&outcome);
            let expected: Vec<_> = warnings
                .iter()
                .map(|text| format!("failedJobRetryTimeCycle: {text}"))
                .collect();
            assert_eq!(found, expected, "{cycle}");
        }
        // The deployment has warned of a literal.
        let literal = start(&definition(&with_cycle("task", BEFORE, cycle)));
        assert_eq!(job(&literal), (attempts, cycle));
        assert_eq!(cycle_warnings(&literal), [""; 0], "{cycle}");
    }
}

/// The local variables of the element are not there before it starts, and gone after
/// it has ended.
#[test]
fn a_retry_cycle_sees_only_the_variables_of_the_instance() {
    let body = with_cycle(
        "task",
        AFTER,
        r#"= if i = null then "R2/PT1M" else "R9/PT1M""#,
    );
    let input = r#"<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="i">= 1</camunda:inputParameter></camunda:inputOutput>"#;
    let body = body.replace("<bpmn:extensionElements>", input);
    let definition = definition(&body);
    let error = try_start(&definition, &CommandLimits::default());
    // `i` is unknown, which FEEL compares as `null`.
    assert_eq!(job(&error.expect("it starts")), (2, "R2/PT1M"));
}

/// Starts `S`, then `A` with a boundary before and after it. `process` and `own` are
/// attributes of the process and of `A`.
fn start_with_priorities(process: &str, own: &str) -> Result<Outcome, ExecutionError> {
    let input = io_input("inner", "= 1");
    let body = format!(
        r#"{S}<bpmn:task id="A" {BOTH} {own}>{input}</bpmn:task>{}"#,
        flows("S>A")
    );
    let (definition, _) =
        Definition::new(parse_process(process, &body), &ExprOptions::default()).expect("valid");
    let first = try_start(&definition, &CommandLimits::default())?;
    let last = resume(&definition, &first.state, only(&first.state));
    // It is evaluated again for each job, with the variables of the instance.
    assert_eq!(priority(&first), priority(&last));
    Ok(last)
}

fn io_input(name: &str, value: &str) -> String {
    format!(
        r#"<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="{name}">{value}</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements>"#
    )
}

/// That of the only new job.
fn priority(outcome: &Outcome) -> i32 {
    let mut new = outcome.changes.jobs.values().filter_map(|job| match job {
        RowChange::Insert(job) => Some(job.priority),
        _ => None,
    });
    let priority = new.next().expect("a new job");
    assert_eq!(new.next(), None);
    priority
}

fn not_set(outcome: &Outcome) -> Vec<Field> {
    let fields = outcome.history.iter().filter_map(|event| match event {
        HistoryEvent::FieldNotSet { field, .. } => Some(*field),
        _ => None,
    });
    fields.collect()
}

/// JOB-6, ADR-0075: as in Camunda 7.24.0 (`DefaultPriorityProvider.determinePriority`),
/// but `null` falls back to the process, and there to 0.
#[test]
fn a_job_has_the_priority_of_its_element_or_else_of_its_process() {
    const OWN: Field = Field::JobPriority;
    const PROCESS: Field = Field::ProcessJobPriority;
    for (process, own, expected, fields) in [
        (None, None, 0, &[][..]),
        (Some("7"), None, 7, &[]),
        (Some("7"), Some("3"), 3, &[]),
        (None, Some("-2147483648"), i32::MIN, &[]),
        (None, Some("= n + 1"), 6, &[]),
        (None, Some("${n}"), 5, &[]),
        (Some("${n * 2}"), None, 10, &[]),
        (Some("= n"), Some("= null"), 5, &[OWN]),
        (Some("7"), Some("${null}"), 7, &[OWN]),
        (None, Some("= null"), 0, &[OWN]),
        (Some("= null"), None, 0, &[PROCESS]),
        (Some("${null}"), Some("= null"), 0, &[OWN, PROCESS]),
        // It is not evaluated if the element has a priority.
        (Some("= missing"), Some("3"), 3, &[]),
    ] {
        let attribute = |value: Option<&str>| {
            value.map_or_else(String::new, |v| format!(r#"camunda:jobPriority="{v}""#))
        };
        let outcome = start_with_priorities(&attribute(process), &attribute(own))
            .unwrap_or_else(|error| panic!("{process:?}, {own:?}: {error}"));
        assert_eq!(priority(&outcome), expected, "{process:?}, {own:?}");
        assert_eq!(not_set(&outcome), fields, "{process:?}, {own:?}");
    }
}

#[test]
fn a_mistake_in_the_priority_of_a_job_names_the_element() {
    for (value, message) in [
        (
            "= missing",
            "the expression reads a variable that does not exist",
        ),
        (
            "${missing}",
            "the expression reads a variable that does not exist",
        ),
        // The inputs of the element are not there before it starts.
        (
            "= inner",
            "the expression reads a variable that does not exist",
        ),
        ("= 1 / 0", "expected a number, but got null"),
        (
            "= 1.5",
            "the priority is not a whole number from -2147483648 to 2147483647",
        ),
        (
            "${2147483648}",
            "the priority is not a whole number from -2147483648 to 2147483647",
        ),
        (
            "high",
            "the priority is not a whole number from -2147483648 to 2147483647",
        ),
    ] {
        let attribute = format!(r#"camunda:jobPriority="{value}""#);
        for (process, own, field) in [
            ("", attribute.as_str(), "job priority"),
            (attribute.as_str(), "", "job priority of the process"),
        ] {
            let error = start_with_priorities(process, own).expect_err(value);
            assert_eq!(
                error.to_string(),
                format!("element 'A': the {field} cannot be used: {message}")
            );
        }
    }
}

/// ADR-0059: a priority is work like any other field.
#[test]
fn the_priority_of_a_job_counts_for_the_limits_of_a_command() {
    let start = |own: &str, max_command_steps| {
        let task = element("task", "A", &format!("{BEFORE} {own}"));
        let options = ExprOptions {
            max_command_steps,
            ..ExprOptions::default()
        };
        let process = parse_process("", &format!("{S}{task}{}", flows("S>A")));
        let (definition, _) = Definition::new(process, &options).expect("valid");
        try_start(&definition, &CommandLimits::default())
    };
    let own = r#"camunda:jobPriority="= count(for i in 1..1000 return i)""#;
    start("", 500).expect("without a priority, it fits");
    let error = start(own, 500).expect_err("too much work");
    assert_eq!(error.element.as_deref(), Some("A"));
    let outcome = start(own, 1_000_000).expect("it fits");
    assert_eq!(priority(&outcome), 1000);
}

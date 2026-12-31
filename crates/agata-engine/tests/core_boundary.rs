//! Boundary events with a timer in the core (ENG-7, ADR-0077, ADR-0079).

mod common;

use std::collections::BTreeMap;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, DueCycle, ElementInstance, Field, HistoryEvent,
    InstanceState, JobKind, JobRow, Kind, Outcome, Repeat, RowChange, Start,
};
use agata_engine::expr::ExprOptions;
use agata_engine::variable::{Variable, VariableValue};
use common::{INSTANCE, NOW, definition, flows, parse, run, run_with, steps};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

const EXTERNAL: &str = r#"camunda:type="external" camunda:topic="t""#;

fn at(text: &str) -> Timestamp {
    text.parse().expect("a timestamp")
}

/// An event `id` at `A` with this time.
fn event(id: &str, attributes: &str, tag: &str, time: &str) -> String {
    format!(
        r#"<bpmn:boundaryEvent id="{id}" attachedToRef="A" {attributes}><bpmn:timerEventDefinition><bpmn:{tag}>{time}</bpmn:{tag}></bpmn:timerEventDefinition></bpmn:boundaryEvent>"#
    )
}

/// An event `B` after an hour, which leads to the user task `L`. The activity `A` leads
/// to the user task `N`.
fn hour(attributes: &str) -> String {
    event("B", attributes, "timeDuration", "PT1H")
}

const BESIDE: &str = r#"cancelActivity="false""#;

/// A service task `A` with these attributes and extensions, and its `events`.
fn process(attributes: &str, extensions: &str, events: &str) -> Definition {
    definition(&format!(
        r#"<bpmn:startEvent id="S"/>
<bpmn:serviceTask id="A" {EXTERNAL} {attributes}><bpmn:extensionElements>{extensions}</bpmn:extensionElements></bpmn:serviceTask>{events}
<bpmn:userTask id="N"/><bpmn:userTask id="L"/>{}"#,
        flows("S>A A>N B>L")
    ))
}

fn text(value: &str) -> Variable {
    let limits = agata_feel::Limits::default();
    Variable::new(VariableValue::String(value.into()), &limits).expect("a valid value")
}

fn start(definition: &Definition) -> Outcome {
    let start = Start {
        variables: BTreeMap::from([("d".to_owned(), text("PT2H"))]),
        ..Start::default()
    };
    let state = InstanceState::new(INSTANCE);
    run(definition, state, Command::Start(start)).expect("the process starts")
}

/// What waits, by the ID of its element.
fn waiting(definition: &Definition, state: &InstanceState) -> Vec<String> {
    let id = |row: &ElementInstance| definition.process().element(row.element).id.clone();
    state.elements.values().map(id).collect()
}

fn find(definition: &Definition, state: &InstanceState, element: &str) -> Uuid {
    let idx = definition.process().by_id[element];
    let mut found = state.elements.iter().filter(|(_, row)| row.element == idx);
    *found.next().unwrap_or_else(|| panic!("{element}")).0
}

fn job(outcome: &Outcome, id: Uuid) -> &JobRow {
    match &outcome.changes.jobs[&id] {
        RowChange::Insert(row) => row,
        change => panic!("no new job: {change:?}"),
    }
}

/// Fires `id` as the shell does, with the cycle of its job from `outcome`.
fn fire(outcome: &Outcome, id: Uuid) -> Command {
    let row = job(outcome, id);
    let JobKind::Timer { at, repeat, .. } = &row.kind else {
        panic!("{row:?}");
    };
    let due = repeat.clone().map(|repeat| DueCycle {
        repeat,
        planned_at: *at,
        retry_cycle: row.retry_cycle.clone(),
        priority: row.priority,
    });
    Command::FireTimer {
        element_instance: id,
        due,
    }
}

fn complete(id: Uuid) -> Command {
    Command::CompleteExternalTask {
        element_instance: id,
        variables: BTreeMap::new(),
        local_variables: BTreeMap::new(),
    }
}

/// The history does not show an event before it fires.
#[test]
fn an_event_waits_beside_its_activity() {
    let definition = process("", "", &hour(""));
    let outcome = start(&definition);
    assert_eq!(steps(&definition, &outcome), "start d= +S -S +A !A");
    let state = &outcome.state;
    let (a, b) = (find(&definition, state, "A"), find(&definition, state, "B"));
    assert_eq!(state.elements[&b].kind, Kind::Timer);
    assert_eq!(state.elements[&b].attached_to, Some(a));
    assert_eq!(state.elements[&b].parent, state.elements[&a].parent);
    let kind = JobKind::Timer {
        at: at("2026-01-15T13:00:00Z"),
        pause: SignedDuration::ZERO,
        repeat: None,
    };
    assert_eq!(job(&outcome, b).kind, kind);
}

#[test]
fn an_interrupting_event_ends_its_activity_and_goes_on() {
    let output = r#"<camunda:inputOutput><camunda:inputParameter name="i">1</camunda:inputParameter><camunda:outputParameter name="o">= missing + 1</camunda:outputParameter></camunda:inputOutput>"#;
    let events = hour("") + &event("Later", "", "timeDuration", "PT2H");
    let definition = process("", output, &events);
    let first = start(&definition);
    let (a, b) = (
        find(&definition, &first.state, "A"),
        find(&definition, &first.state, "B"),
    );
    let command = fire(&first, b);
    let last = run(&definition, first.state, command).expect("it fires");
    // The outputs do not run, and the other event has never started.
    assert_eq!(steps(&definition, &last), "x +B -B +L !L");
    assert_eq!(last.history[0], HistoryEvent::ElementCanceled { id: a });
    assert_eq!(waiting(&definition, &last.state), ["L"]);
    assert_eq!(last.changes.external_tasks[&a], RowChange::Delete);
    assert_eq!(last.changes.jobs.len(), 2);
    assert!(last.changes.jobs.values().all(|c| *c == RowChange::Delete));
    let names: Vec<_> = last.state.variables.keys().map(|key| &*key.1).collect();
    assert_eq!(names, ["d"]);

    // Whoever comes later finds nothing.
    let error = run(&definition, last.state, complete(a)).unwrap_err();
    assert!(matches!(error.cause, Cause::NoSuchElementInstance(id) if id == a));
}

#[test]
fn an_event_that_does_not_interrupt_begins_a_path_beside_its_activity() {
    let definition = process("", "", &hour(BESIDE));
    let first = start(&definition);
    let (a, b) = (
        find(&definition, &first.state, "A"),
        find(&definition, &first.state, "B"),
    );
    let command = fire(&first, b);
    let second = run(&definition, first.state, command).expect("it fires");
    assert_eq!(steps(&definition, &second), "+B -B +L !L");
    assert_eq!(waiting(&definition, &second.state), ["A", "L"]);
    let last = run(&definition, second.state, complete(a)).expect("it goes on");
    assert_eq!(waiting(&definition, &last.state), ["L", "N"]);
}

/// The completion takes the events with it, and they leave no trace in the history.
#[test]
fn the_end_of_the_activity_ends_its_events() {
    for both in ["", r#"camunda:asyncAfter="true""#] {
        let definition = process(
            both,
            "",
            &(hour("") + &event("R", BESIDE, "timeCycle", "R/PT5M")),
        );
        let first = start(&definition);
        let (a, b) = (
            find(&definition, &first.state, "A"),
            find(&definition, &first.state, "B"),
        );
        assert_eq!(first.state.elements.len(), 3);
        let late = fire(&first, b);
        let next = run(&definition, first.state, complete(a)).expect("it goes on");
        let expected = if both.is_empty() { "- +N !N" } else { "-" };
        assert_eq!(steps(&definition, &next), expected);
        assert_eq!(next.state.elements.len(), 1);
        let error = run(&definition, next.state, late).unwrap_err();
        assert!(matches!(error.cause, Cause::NoSuchElementInstance(_)));
    }
}

/// With an async boundary before the activity, its deadline begins behind it.
#[test]
fn the_time_begins_behind_the_async_boundary_before() {
    let definition = process(r#"camunda:asyncBefore="true""#, "", &hour(""));
    let first = start(&definition);
    assert_eq!(waiting(&definition, &first.state), ["A"]);
    assert_eq!(first.changes.jobs.len(), 1);
    let command = Command::ContinueAsync {
        element_instance: find(&definition, &first.state, "A"),
    };
    let next = run(&definition, first.state, command).expect("it goes on");
    assert_eq!(waiting(&definition, &next.state), ["A", "B"]);
}

/// The event fires, and only then comes its own boundary. The activity is gone by then.
#[test]
fn async_boundaries_of_the_event_come_behind_its_timer() {
    let both = r#"camunda:asyncBefore="true" camunda:asyncAfter="true""#;
    let definition = process("", "", &hour(both));
    let first = start(&definition);
    let b = find(&definition, &first.state, "B");
    let command = fire(&first, b);
    let mut outcome = run(&definition, first.state, command).expect("it fires");
    let mut all = vec![steps(&definition, &outcome)];
    for _ in 0..2 {
        assert_eq!(waiting(&definition, &outcome.state), ["B"]);
        let element_instance = find(&definition, &outcome.state, "B");
        assert_eq!(outcome.state.elements[&element_instance].attached_to, None);
        assert_ne!(element_instance, b);
        assert_eq!(job(&outcome, element_instance).kind, JobKind::Async);
        let command = Command::ContinueAsync { element_instance };
        outcome = run(&definition, outcome.state, command).expect("it goes on");
        all.push(steps(&definition, &outcome));
    }
    assert_eq!(all, ["x", "+B -B", "+L !L"]);
}

/// The migration guide proposes this if a path that fails must not hold the cycle: the
/// next repetition is there before the path begins.
#[test]
fn an_event_with_an_async_boundary_repeats_before_its_path_begins() {
    let attributes = format!(r#"{BESIDE} camunda:asyncBefore="true""#);
    let definition = process("", "", &event("B", &attributes, "timeCycle", "R/PT1H"));
    let first = start(&definition);
    let b = find(&definition, &first.state, "B");
    let outcome = run(&definition, first.state.clone(), fire(&first, b)).expect("it fires");
    assert_eq!(steps(&definition, &outcome), "");
    let idx = definition.process().by_id["B"];
    let events = outcome.state.elements.iter();
    let mut kinds: Vec<_> = events
        .filter(|(_, e)| e.element == idx)
        .map(|(id, e)| match &job(&outcome, *id).kind {
            JobKind::Async => ("path", e.attached_to.is_some()),
            JobKind::Timer { repeat, .. } => {
                assert!(repeat.is_some());
                ("next", e.attached_to.is_some())
            }
        })
        .collect();
    kinds.sort_unstable();
    assert_eq!(kinds, [("next", true), ("path", false)]);
}

/// ADR-0077 point 2: also the settings of the job.
#[test]
fn the_inputs_of_the_activity_set_the_time_and_the_job() {
    let inputs = r#"<camunda:inputOutput><camunda:inputParameter name="wait">${d}</camunda:inputParameter><camunda:inputParameter name="p">= 42</camunda:inputParameter></camunda:inputOutput>"#;
    let event = event("B", r#"camunda:jobPriority="${p}""#, "timeDuration", "${wait}").replace(
        "<bpmn:timerEventDefinition>",
        "<bpmn:extensionElements><camunda:failedJobRetryTimeCycle>R7/PT3S</camunda:failedJobRetryTimeCycle></bpmn:extensionElements><bpmn:timerEventDefinition>",
    );
    let definition = process("", inputs, &event);
    let outcome = start(&definition);
    let row = job(&outcome, find(&definition, &outcome.state, "B"));
    let JobKind::Timer { at: time, .. } = row.kind else {
        panic!("{row:?}");
    };
    assert_eq!(time, at("2026-01-15T14:00:00Z"));
    assert_eq!((row.retry_cycle.as_str(), row.priority), ("R7/PT3S", 42));
}

/// Fires `R` again and again, each time at its planned time. The clock stands still.
fn planned(definition: &Definition, cycle_fires: usize) -> Vec<String> {
    let mut outcome = start(definition);
    let mut times = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    for _ in 0..cycle_fires {
        if !waiting(definition, &outcome.state).contains(&"R".to_owned()) {
            break;
        }
        let id = find(definition, &outcome.state, "R");
        assert!(ids.insert(id), "each repetition has an ID of its own");
        let JobKind::Timer { at, .. } = &job(&outcome, id).kind else {
            panic!("no timer");
        };
        times.push(at.to_string());
        let command = fire(&outcome, id);
        outcome = run(definition, outcome.state, command).expect("it fires");
    }
    times
}

#[test]
fn a_cycle_fires_again_as_long_as_its_activity_waits() {
    let cycle = |text: &str| process("", "", &(hour("") + &event("R", BESIDE, "timeCycle", text)));
    assert_eq!(
        planned(&cycle("R3/PT10M"), 9),
        [
            "2026-01-15T12:10:00Z",
            "2026-01-15T12:20:00Z",
            "2026-01-15T12:30:00Z"
        ]
    );
    assert_eq!(
        planned(&cycle("R/2026-01-31T09:00:00Z/P1M"), 3),
        [
            "2026-01-31T09:00:00Z",
            "2026-02-28T09:00:00Z",
            "2026-03-31T09:00:00Z"
        ]
    );
    assert_eq!(
        planned(&cycle("0 0 9 * * *"), 3),
        [
            "2026-01-16T09:00:00Z",
            "2026-01-17T09:00:00Z",
            "2026-01-18T09:00:00Z"
        ]
    );
}

/// ADR-0077 point 5: after an outage, it fires once and then in the future.
#[test]
fn missed_repetitions_of_a_cycle_fire_once() {
    let definition = process(
        "",
        "",
        &(hour("") + &event("R", BESIDE, "timeCycle", "R9/PT10M")),
    );
    let first = start(&definition);
    let id = find(&definition, &first.state, "R");
    let priority = 5;
    let due = DueCycle {
        repeat: Repeat {
            cycle: "R9/PT10M".into(),
            from: at("2026-01-15T11:05:00Z"),
        },
        planned_at: at("2026-01-15T11:15:00Z"),
        retry_cycle: "R7/PT3S".parse().expect("a cycle"),
        priority,
    };
    let command = Command::FireTimer {
        element_instance: id,
        due: Some(due),
    };
    let next = run(&definition, first.state, command).expect("it fires");
    let row = job(&next, find(&definition, &next.state, "R"));
    let kind = JobKind::Timer {
        // It is 12:00, so those until 11:55 are over.
        at: at("2026-01-15T12:05:00Z"),
        pause: SignedDuration::ZERO,
        repeat: Some(Repeat {
            cycle: "R9/PT10M".into(),
            from: at("2026-01-15T11:05:00Z"),
        }),
    };
    // The settings of the job are those of the one before.
    assert_eq!(row.kind, kind);
    assert_eq!((row.retry_cycle.as_str(), row.priority), ("R7/PT3S", 5));
}

#[test]
fn a_cycle_of_an_interrupting_event_fires_once() {
    let definition = process("", "", &event("B", "", "timeCycle", "R3/PT10M"));
    let first = start(&definition);
    let b = find(&definition, &first.state, "B");
    let kind = JobKind::Timer {
        at: at("2026-01-15T12:10:00Z"),
        pause: SignedDuration::ZERO,
        repeat: None,
    };
    assert_eq!(job(&first, b).kind, kind);
    let command = fire(&first, b);
    let last = run(&definition, first.state, command).expect("it fires");
    assert_eq!(waiting(&definition, &last.state), ["L"]);
}

/// The task is still there, so somebody can do it (ADR-0077 point 5).
#[test]
fn a_cycle_that_is_over_never_fires_and_says_so() {
    for attributes in ["", BESIDE] {
        let text = "R3/2020-01-01T00:00:00Z/P1D";
        let definition = process("", "", &event("B", attributes, "timeCycle", text));
        let outcome = start(&definition);
        assert_eq!(
            steps(&definition, &outcome),
            "start d= +S -S +A ?cycle of the timer !A"
        );
        assert_eq!(waiting(&definition, &outcome.state), ["A"]);
        let warned = outcome.history.iter().any(|event| {
            matches!(event, HistoryEvent::FieldWarnings { element, field: Field::TimerCycle, warnings, .. }
                if *element == definition.process().by_id["B"] && warnings[0].message.contains("never fires"))
        });
        assert!(warned);
    }
}

#[test]
fn a_damaged_cycle_is_an_error() {
    let definition = process("", "", &event("B", BESIDE, "timeCycle", "R3/PT10M"));
    let first = start(&definition);
    let id = find(&definition, &first.state, "B");
    let Command::FireTimer { due: Some(due), .. } = fire(&first, id) else {
        panic!("no cycle");
    };
    let mut wrong = due;
    wrong.repeat.cycle = "R3/often".into();
    for due in [None, Some(wrong)] {
        let command = Command::FireTimer {
            element_instance: id,
            due,
        };
        let error = run(&definition, first.state.clone(), command).unwrap_err();
        assert!(matches!(error.cause, Cause::DamagedCycle), "{error}");
        assert_eq!(error.element.as_deref(), Some("B"));
    }
}

/// An error names the event, not its activity.
#[test]
fn a_time_without_a_result_is_an_error_of_the_event() {
    for (tag, text, field) in [
        ("timeDate", "=missing", Field::TimerDate),
        ("timeDuration", "=1", Field::TimerDuration),
        ("timeCycle", "=null", Field::TimerCycle),
        ("timeCycle", "=\"often\"", Field::TimerCycle),
    ] {
        let definition = process("", "", &event("B", "", tag, text));
        let command = Command::Start(Start::default());
        let error = run(&definition, InstanceState::new(INSTANCE), command).unwrap_err();
        assert_eq!(error.element.as_deref(), Some("B"), "{error}");
        assert!(matches!(&error.cause, Cause::Field { field: found, .. } if *found == field));
    }
}

/// Each one is a row, so each one counts.
#[test]
fn events_count_as_waiting() {
    let definition = process(
        "",
        "",
        &(hour("") + &event("C", "", "timeDuration", "PT2H")),
    );
    for (max_waiting, fits) in [(3, true), (2, false)] {
        let limits = CommandLimits {
            max_waiting,
            ..CommandLimits::default()
        };
        let command = Command::Start(Start::default());
        let result = run_with(&definition, InstanceState::new(INSTANCE), command, &limits);
        match result {
            Ok(_) => assert!(fits),
            Err(error) => {
                assert!(!fits, "{error}");
                assert!(matches!(error.cause, Cause::TooManyWaiting { max: 2 }));
            }
        }
    }
}

/// An event that waits is no path of its own, neither for the end nor for a join.
#[test]
fn an_event_keeps_no_instance_alive() {
    let definition = definition(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:parallelGateway id="F"/><bpmn:userTask id="A"/><bpmn:task id="T"/>
<bpmn:parallelGateway id="J"/>{}<bpmn:endEvent id="Late"/><bpmn:endEvent id="E"/>{}"#,
        hour(""),
        flows("S>F F>A F>T A>J T>J J>E B>Late")
    ));
    let first = start(&definition);
    let (a, b) = (
        find(&definition, &first.state, "A"),
        find(&definition, &first.state, "B"),
    );
    let done = Command::CompleteUserTask {
        element_instance: a,
        variables: BTreeMap::new(),
    };
    let fired = fire(&first, b);
    let ended = run(&definition, first.state.clone(), done).expect("it ends");
    assert!(ended.end.is_some());
    // The path of the activity never comes, so the join is stuck.
    let stuck = run(&definition, first.state, fired).expect("it fires");
    assert_eq!(waiting(&definition, &stuck.state), ["J"]);
    assert!(stuck.stuck.is_some());
}

/// A loop that goes through a deadline without a pause, as in ADR-0077.
#[test]
fn a_timer_behind_an_event_waits_at_least_a_second() {
    let definition = definition(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:exclusiveGateway id="G"/><bpmn:userTask id="A"/>{}{}"#,
        event("B", "", "timeDuration", "PT0S"),
        flows("S>G G>A B>G")
    ));
    let first = start(&definition);
    let b = find(&definition, &first.state, "B");
    let second = run(&definition, first.state.clone(), fire(&first, b)).expect("it fires");
    let row = job(&second, find(&definition, &second.state, "B"));
    let kind = JobKind::Timer {
        at: at(NOW),
        pause: SignedDuration::from_secs(1),
        repeat: None,
    };
    assert_eq!(row.kind, kind);
}

/// `Cancel` and a terminate end event name the activity, but not its events.
#[test]
fn canceling_names_only_what_has_started() {
    let definition = process(
        "",
        "",
        &(hour("") + &event("C", BESIDE, "timeDuration", "PT2H")),
    );
    let outcome = run(&definition, start(&definition).state, Command::Cancel).expect("canceled");
    assert_eq!(steps(&definition, &outcome), "x end");
}

/// It is never evaluated, too.
#[test]
fn an_event_at_a_task_that_never_waits_does_nothing() {
    let definition = definition(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:manualTask id="A"/>{}{}"#,
        event("B", "", "timeDuration", "=missing"),
        flows("S>A")
    ));
    let outcome = start(&definition);
    assert_eq!(steps(&definition, &outcome), "start d= +S -S +A -A end");
}

/// The times of literals are checked at the deployment, as for other timers.
#[test]
fn a_literal_time_with_a_mistake_is_an_error_at_the_deployment() {
    for (tag, text, problem) in [
        ("timeDate", "tomorrow", "<timeDate> is"),
        ("timeDuration", "1 day", "<timeDuration> is"),
        ("timeCycle", "R3/often", "<timeCycle> is not valid"),
        ("timeCycle", "0 0 0 30 2 *", "no time"),
        ("timeDuration", "${dateTime().plusDays(1)}", "dateTime"),
    ] {
        let body = format!(
            r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/>{}{}"#,
            event("B", BESIDE, tag, text),
            flows("S>A")
        );
        let result = Definition::new(parse(&body), &ExprOptions::default());
        let Err(agata_engine::core::DefinitionError::Expressions(found)) = result else {
            panic!("{text}: it is accepted");
        };
        let found: Vec<_> = found.iter().map(ToString::to_string).collect();
        assert!(
            found.iter().any(|m| m.contains(problem)),
            "{text}: {found:?}"
        );
    }
    let body = format!(
        r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/>{}{}"#,
        event("B", BESIDE, "timeCycle", "0 0 9 * * 2"),
        flows("S>A")
    );
    let (definition, warnings) =
        Definition::new(parse(&body), &ExprOptions::default()).expect("valid");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].message.contains("days of the week"));
    // The history does not say it again for each instance.
    assert_eq!(
        steps(&definition, &start(&definition)),
        "start d= +S -S +A !A"
    );

    // The deployment does not know the result of an expression, so the history says it.
    let (definition, warnings) = Definition::new(
        parse(&body.replace("0 0 9 * * 2", "=&quot;0 0 9 * * 2&quot;")),
        &ExprOptions::default(),
    )
    .expect("valid");
    assert_eq!(warnings, []);
    assert_eq!(
        steps(&definition, &start(&definition)),
        "start d= +S -S +A ?cycle of the timer !A"
    );
}

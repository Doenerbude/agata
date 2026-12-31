//! Timer catch events in the core (ENG-6; ADR-0077).

mod common;

use std::collections::BTreeMap;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, ExecutionError, Field, InstanceState, JobKind,
    JobRow, Kind, Outcome, RowChange, Start,
};
use agata_engine::variable::{Variable, VariableValue};
use common::{INSTANCE, NOW, definition, flows, run, run_with, steps};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

const S: &str = r#"<bpmn:startEvent id="S"/>"#;

fn at(text: &str) -> Timestamp {
    text.parse().expect("a timestamp")
}

/// A timer `W` with `duration`; `extensions` are in its extension elements.
fn timer(attributes: &str, extensions: &str, duration: &str) -> String {
    format!(
        r#"<bpmn:intermediateCatchEvent id="W" {attributes}><bpmn:extensionElements>{extensions}</bpmn:extensionElements>
<bpmn:timerEventDefinition><bpmn:timeDuration>{duration}</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>"#
    )
}

fn text(value: &str) -> Variable {
    let limits = agata_feel::Limits::default();
    Variable::new(VariableValue::String(value.into()), &limits).expect("a valid value")
}

fn try_start(definition: &Definition, limits: &CommandLimits) -> Result<Outcome, ExecutionError> {
    let start = Start {
        variables: BTreeMap::from([("d".to_owned(), text("PT1H"))]),
        ..Start::default()
    };
    run_with(
        definition,
        InstanceState::new(INSTANCE),
        Command::Start(start),
        limits,
    )
}

fn start(definition: &Definition) -> Outcome {
    try_start(definition, &CommandLimits::default()).expect("the process starts")
}

fn only(outcome: &Outcome) -> (Uuid, &JobRow) {
    let mut jobs = outcome.changes.jobs.iter();
    let (id, RowChange::Insert(row)) = jobs.next().expect("a job") else {
        panic!("no new job");
    };
    assert!(jobs.next().is_none());
    (*id, row)
}

/// A job that fires a timer, but not in the next `seconds`.
fn timer_job(at: Timestamp, seconds: i64) -> JobKind {
    let pause = SignedDuration::from_secs(seconds);
    let repeat = None;
    JobKind::Timer { at, pause, repeat }
}

fn fire(element_instance: Uuid) -> Command {
    let due = None;
    Command::FireTimer {
        element_instance,
        due,
    }
}

#[test]
fn a_timer_waits_with_a_job_and_goes_on_when_it_fires() {
    let body = format!(
        "{S}{}<bpmn:task id=\"T\"/>{}",
        timer("", "", "PT15M"),
        flows("S>W W>T")
    );
    let definition = definition(&body);
    let first = start(&definition);
    assert_eq!(steps(&definition, &first), "start d= +S -S +W");
    let (id, job) = only(&first);
    let fires_at = at("2026-01-15T12:15:00Z");
    assert_eq!(job.kind, timer_job(fires_at, 0));
    assert_eq!(first.state.elements[&id].kind, Kind::Timer);
    assert!(first.stuck.is_none());

    let last = run(&definition, first.state, fire(id)).expect("it fires");
    assert_eq!(steps(&definition, &last), "- +T -T end");
    assert_eq!(last.changes.jobs[&id], RowChange::Delete);
}

/// The time and the settings of the job see what the element sees (ADR-0077 point 2).
#[test]
fn the_time_and_the_job_see_the_inputs() {
    let extensions = r#"<camunda:failedJobRetryTimeCycle>${cycle}</camunda:failedJobRetryTimeCycle><camunda:inputOutput>
<camunda:inputParameter name="wait">${d}</camunda:inputParameter>
<camunda:inputParameter name="cycle">R7/PT3S</camunda:inputParameter>
<camunda:inputParameter name="p">= 42</camunda:inputParameter>
<camunda:outputParameter name="o">= wait</camunda:outputParameter></camunda:inputOutput>"#;
    let body = timer(r#"camunda:jobPriority="${p}""#, extensions, "${wait}");
    let definition = definition(&format!("{S}{body}{}", flows("S>W")));
    let first = start(&definition);
    let (id, job) = only(&first);
    assert_eq!(job.kind, timer_job(at("2026-01-15T13:00:00Z"), 0));
    assert_eq!((job.retry_cycle.as_str(), job.priority), ("R7/PT3S", 42));
    let last = run(&definition, first.state, fire(id)).expect("it fires");
    assert_eq!(steps(&definition, &last), "o= - end");
}

#[test]
fn a_timer_between_async_boundaries() {
    let both = r#"camunda:asyncBefore="true" camunda:asyncAfter="true""#;
    let body = format!("{S}{}{}", timer(both, "", "=\"PT0S\""), flows("S>W"));
    let definition = definition(&body);
    let mut outcome = start(&definition);
    let mut all = vec![];
    while outcome.state.is_running() {
        let (id, job) = only(&outcome);
        let (command, kind) = match outcome.state.elements[&id].kind {
            Kind::Timer => (fire(id), timer_job(at(NOW), 0)),
            _ => (
                Command::ContinueAsync {
                    element_instance: id,
                },
                JobKind::Async,
            ),
        };
        assert_eq!(job.kind, kind);
        outcome = run(&definition, outcome.state, command).expect("it goes on");
        all.push(steps(&definition, &outcome));
        // The job that ran is deleted.
        outcome.changes.jobs.remove(&id);
    }
    assert_eq!(all, ["+W", "-", "end"]);
}

#[test]
fn a_loop_computes_a_new_time_each_round() {
    let body = format!(
        r#"{S}<bpmn:exclusiveGateway id="G"/>{}{}"#,
        timer("", "", "PT1M"),
        flows("S>G G>W W>G")
    );
    let definition = definition(&body);
    let first = start(&definition);
    let (id, _) = only(&first);
    let second = run(&definition, first.state, fire(id)).expect("it fires");
    assert_eq!(steps(&definition, &second), "- +G -G +W");
    assert_eq!(second.changes.jobs[&id], RowChange::Delete);
    assert_eq!(second.changes.jobs.len(), 2);
}

/// ADR-0077: a timer right after a timer waits at least one second, as in cycles, but keeps
/// its time. The first one fires at once.
#[test]
fn a_timer_right_after_a_timer_pauses() {
    let body = format!(
        r#"{S}<bpmn:exclusiveGateway id="G"/>{}{}"#,
        timer("", "", "PT0S"),
        flows("S>G G>W W>G")
    );
    let definition = definition(&body);
    let first = start(&definition);
    let (id, job) = only(&first);
    assert_eq!(job.kind, timer_job(at(NOW), 0));
    let second = run(&definition, first.state, fire(id)).expect("it fires");
    let new = second
        .changes
        .jobs
        .values()
        .find_map(|change| match change {
            RowChange::Insert(row) => Some(row.kind.clone()),
            _ => None,
        });
    assert_eq!(new, Some(timer_job(at(NOW), 1)));
}

#[test]
fn only_the_right_command_fires_a_timer() {
    let body = format!(
        r#"{S}<bpmn:parallelGateway id="G"/>{}<bpmn:userTask id="U"/>{}"#,
        timer("", "", "P1D"),
        flows("S>G G>W G>U")
    );
    let definition = definition(&body);
    let first = start(&definition);
    let (id, _) = only(&first);
    let user = *first.changes.user_tasks.keys().next().expect("a task");
    let wrong = |command| match run(&definition, first.state.clone(), command) {
        Err(ExecutionError {
            cause: Cause::WrongKind { expected },
            ..
        }) => expected,
        other => panic!("{other:?}"),
    };
    assert_eq!(wrong(fire(user)), "a timer");
    let go_on = Command::ContinueAsync {
        element_instance: id,
    };
    assert_eq!(wrong(go_on), "an async boundary");
    let complete = Command::CompleteUserTask {
        element_instance: id,
        variables: BTreeMap::new(),
    };
    assert_eq!(wrong(complete), "a user task");

    let canceled = run(&definition, first.state, Command::Cancel).expect("it ends");
    assert_eq!(canceled.changes.jobs[&id], RowChange::Delete);
    assert_eq!(steps(&definition, &canceled), "x x end");
}

#[test]
fn a_mistake_names_the_element_and_the_field() {
    let date = r#"<bpmn:intermediateCatchEvent id="W"><bpmn:timerEventDefinition><bpmn:timeDate>=missing</bpmn:timeDate></bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>"#;
    for (event, expected) in [
        (timer("", "", "${missing}"), Field::TimerDuration),
        (timer("", "", "= 5"), Field::TimerDuration),
        (date.to_owned(), Field::TimerDate),
    ] {
        let definition = definition(&format!("{S}{event}{}", flows("S>W")));
        let error = try_start(&definition, &CommandLimits::default()).expect_err("a mistake");
        assert_eq!(error.element.as_deref(), Some("W"));
        assert!(
            matches!(error.cause, Cause::Field { field, .. } if field == expected),
            "{error:?}"
        );
    }
}

/// Each timer that waits takes room like a task.
#[test]
fn timers_count_as_waiting() {
    let body = format!(
        r#"{S}<bpmn:parallelGateway id="G"/>{}{}"#,
        timer("", "", "P1D"),
        flows("S>G G>W G>W G>W")
    );
    let definition = definition(&body);
    let limits = |max_waiting| CommandLimits {
        max_waiting,
        ..CommandLimits::default()
    };
    assert_eq!(
        try_start(&definition, &limits(3))
            .unwrap()
            .state
            .elements
            .len(),
        3
    );
    let error = try_start(&definition, &limits(2)).expect_err("too many");
    assert!(matches!(error.cause, Cause::TooManyWaiting { max: 2 }));
}

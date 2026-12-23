//! The limit for all variables of a process instance (ADR-0065 point 7).

mod common;

use std::collections::BTreeMap;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, ExecutionError, InstanceState, Outcome, Start,
};
use agata_engine::variable::{Variable, VariableValue};
use common::{INSTANCE, definition, flows, run_with};
use uuid::Uuid;

/// A text that takes `written` bytes under a name with one letter.
fn sized(written: usize) -> Variable {
    let text = "x".repeat(written - 17);
    let value = VariableValue::String(text.into());
    let variable = Variable::new(value, &agata_feel::Limits::default()).expect("a valid value");
    assert_eq!(variable.written("v"), written);
    variable
}

fn variables(sizes: &[(&str, usize)]) -> BTreeMap<String, Variable> {
    let sizes = sizes.iter();
    sizes
        .map(|(name, size)| ((*name).to_owned(), sized(*size)))
        .collect()
}

fn limit(max_instance_variables: usize) -> CommandLimits {
    CommandLimits {
        max_instance_variables,
        ..CommandLimits::default()
    }
}

/// Two external tasks, `A` and then `B`, with `parameters` of `A`.
fn two_tasks(parameters: &str) -> Definition {
    let task = |id, io| {
        format!(
            r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="t"><bpmn:extensionElements><camunda:inputOutput>{io}</camunda:inputOutput></bpmn:extensionElements></bpmn:serviceTask>"#
        )
    };
    let (a, b) = (task("A", parameters), task("B", ""));
    let flows = flows("S>A A>B B>E");
    definition(&format!(
        r#"<bpmn:startEvent id="S"/>{a}{b}<bpmn:endEvent id="E"/>{flows}"#
    ))
}

fn start(
    definition: &Definition,
    sizes: &[(&str, usize)],
    max: usize,
) -> Result<Outcome, ExecutionError> {
    let start = Command::Start(Start {
        variables: variables(sizes),
        ..Start::default()
    });
    run_with(definition, InstanceState::new(INSTANCE), start, &limit(max))
}

fn complete(
    definition: &Definition,
    state: &InstanceState,
    result: &[(&str, usize)],
    local: &[(&str, usize)],
    max: usize,
) -> Result<Outcome, ExecutionError> {
    let task: Vec<&Uuid> = state.elements.keys().collect();
    let command = Command::CompleteExternalTask {
        element_instance: *task[0],
        variables: variables(result),
        local_variables: variables(local),
    };
    run_with(definition, state.clone(), command, &limit(max))
}

fn exceeded(
    result: Result<Outcome, ExecutionError>,
    element: Option<&str>,
    name: &str,
    limit: usize,
) {
    let error = result.expect_err("the limit is exceeded");
    assert_eq!(error.element.as_deref(), element);
    assert!(
        matches!(&error.cause, Cause::TooManyVariables { variable, max } if variable == name && *max == limit),
        "{error}"
    );
}

#[test]
fn the_default_is_32_mib() {
    let limits = CommandLimits::default();
    assert_eq!(limits.max_instance_variables, 32 * 1024 * 1024);
}

#[test]
fn a_start_can_exceed_the_limit() {
    let definition = two_tasks("");
    let sizes = [("a", 100), ("b", 200)];
    let outcome = start(&definition, &sizes, 300).expect("exactly the limit");
    assert_eq!(outcome.state.variables_size(), 300);
    exceeded(start(&definition, &sizes, 299), None, "b", 299);
    // A small value counts 64 bytes, and its name.
    let small = Command::Start(Start {
        variables: [("abc".to_owned(), {
            let limits = agata_feel::Limits::default();
            Variable::new(VariableValue::Null, &limits).expect("a valid value")
        })]
        .into(),
        ..Start::default()
    });
    let run = |max| {
        let state = InstanceState::new(INSTANCE);
        run_with(&definition, state, small.clone(), &limit(max))
    };
    assert!(run(67).is_ok());
    let error = run(66).expect_err("too large");
    assert_eq!(
        error.to_string(),
        "with the variable 'abc', all variables of the process instance are larger than 66 bytes"
    );
}

#[test]
fn a_result_can_exceed_the_limit() {
    let definition = two_tasks("");
    let first = start(&definition, &[("a", 100)], 1000).expect("it starts");
    let run = |result: &[_], max| complete(&definition, &first.state, result, &[], max);
    // The new value replaces the old one.
    let outcome = run(&[("a", 150), ("b", 100)], 250).expect("exactly the limit");
    assert_eq!(outcome.state.variables_size(), 250);
    exceeded(run(&[("a", 150), ("b", 100)], 249), Some("A"), "b", 249);
    exceeded(run(&[("a", 150)], 149), Some("A"), "a", 149);
}

#[test]
fn an_output_can_exceed_the_limit() {
    let output = r#"<camunda:outputParameter name="o">${a}</camunda:outputParameter>"#;
    let definition = two_tasks(output);
    let first = start(&definition, &[("a", 100)], 1000).expect("it starts");
    let run = |max| complete(&definition, &first.state, &[], &[], max);
    assert_eq!(run(200).expect("the limit").state.variables_size(), 200);
    exceeded(run(199), Some("A"), "o", 199);
}

/// The variables of a task count while it waits.
#[test]
fn an_input_can_exceed_the_limit() {
    let input = r#"<camunda:inputParameter name="i">${a}</camunda:inputParameter>"#;
    let definition = two_tasks(input);
    let first = start(&definition, &[("a", 100)], 200).expect("exactly the limit");
    assert_eq!(first.state.variables_size(), 200);
    exceeded(start(&definition, &[("a", 100)], 199), Some("A"), "i", 199);
    let next = complete(&definition, &first.state, &[], &[], 100).expect("it shrinks");
    assert_eq!(next.state.variables_size(), 100);
}

/// Only what is left at the end counts.
#[test]
fn what_comes_and_goes_does_not_count() {
    let definition = two_tasks("");
    let first = start(&definition, &[("a", 100)], 100).expect("it starts");
    let local = [("l", 500)];
    let next = complete(&definition, &first.state, &[], &local, 100).expect("the task ends");
    assert_eq!(next.state.variables_size(), 100);
    // The end of the instance removes everything.
    let result = [("b", 500)];
    let last = complete(&definition, &next.state, &result, &[], 100).expect("it ends");
    assert!(!last.state.is_running());
}

/// The limit can be lowered while instances run.
#[test]
fn an_instance_above_the_limit_can_shrink_and_be_canceled() {
    let definition = two_tasks("");
    let sizes = [("a", 500), ("b", 500)];
    let state = start(&definition, &sizes, 1000).expect("it starts").state;
    let run = |result: &[_]| complete(&definition, &state, result, &[], 100);
    for (result, size) in [
        (&[("a", 100)][..], 600),
        (&[], 1000),
        // Larger on the way, but not at the end.
        (&[("a", 900), ("b", 100)], 1000),
    ] {
        let outcome = run(result).expect("it has not grown");
        assert_eq!(outcome.state.variables_size(), size);
    }
    exceeded(run(&[("a", 501)]), Some("A"), "a", 100);
    exceeded(run(&[("a", 499), ("c", 100)]), Some("A"), "c", 100);
    let canceled = run_with(&definition, state, Command::Cancel, &limit(0));
    assert!(!canceled.expect("it is canceled").state.is_running());
}

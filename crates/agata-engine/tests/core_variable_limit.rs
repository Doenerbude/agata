//! The limit for all variables of a process instance (ADR-0065 point 7).

mod common;

use std::collections::BTreeMap;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, DefinitionError, ExecutionError, InstanceState,
    MappingError, Outcome, Start,
};
use agata_engine::expr::{ExprError, ExprOptions};
use agata_engine::variable::{MAX_STORED_DEPTH, Variable, VariableValue};
use agata_feel::LimitExceeded;
use common::{INSTANCE, definition, flows, parse, run_with};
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
    definition(&two_tasks_body(parameters))
}

fn two_tasks_body(parameters: &str) -> String {
    let task = |id, io| {
        format!(
            r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="t"><bpmn:extensionElements><camunda:inputOutput>{io}</camunda:inputOutput></bpmn:extensionElements></bpmn:serviceTask>"#
        )
    };
    let (a, b) = (task("A", parameters), task("B", ""));
    let flows = flows("S>A A>B B>E");
    format!(r#"<bpmn:startEvent id="S"/>{a}{b}<bpmn:endEvent id="E"/>{flows}"#)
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

/// The error helps only if it names what has made the instance larger.
#[test]
fn the_variable_that_grew_is_named() {
    let definition = two_tasks("");
    let first = start(&definition, &[("a", 100), ("m", 100)], 1000).expect("it starts");
    let run =
        |result: &[_], local: &[_], max| complete(&definition, &first.state, result, local, max);
    // `0new` is set first, and `a` keeps its size.
    let new = [("0new", 103), ("a", 100)];
    exceeded(run(&new, &[], 250), Some("A"), "0new", 250);
    // Crosses the limit on the way, but shrinks in the end.
    let output = r#"<camunda:outputParameter name="a">1</camunda:outputParameter>"#;
    let shrinks = two_tasks(output);
    let result = [("a", 300), ("n", 200)];
    let state = start(&shrinks, &[("a", 100)], 1000)
        .expect("it starts")
        .state;
    let error = complete(&shrinks, &state, &result, &[], 150);
    exceeded(error, Some("A"), "n", 150);
    // The one that has grown most.
    exceeded(
        run(&[("a", 101), ("m", 200)], &[], 200),
        Some("A"),
        "m",
        200,
    );
}

/// `camunda:initiator` is a variable like the others.
#[test]
fn the_initiator_can_exceed_the_limit() {
    let flows = flows("S>A");
    let definition = definition(&format!(
        r#"<bpmn:startEvent id="S" camunda:initiator="who"/><bpmn:userTask id="A"/>{flows}"#
    ));
    let run = |max| {
        let start = Command::Start(Start {
            start_user: Some("u".repeat(100)),
            ..Start::default()
        });
        let state = InstanceState::new(INSTANCE);
        run_with(&definition, state, start, &limit(max))
    };
    assert_eq!(run(119).expect("the limit").state.variables_size(), 119);
    exceeded(run(118), None, "who", 118);
}

fn shallow(max_value_depth: u32) -> ExprOptions {
    let mut options = ExprOptions::default();
    options.limits.max_value_depth = max_value_depth;
    options
}

/// Another node, or an earlier setting, can have allowed deeper values.
#[test]
fn an_instance_with_a_deeper_variable_goes_on() {
    let with = |parameters, max_value_depth| {
        let process = parse(&two_tasks_body(parameters));
        Definition::new(process, &shallow(max_value_depth))
            .expect("a definition")
            .0
    };
    let definition = with("", 2);
    let depth = MAX_STORED_DEPTH as usize;
    let json = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let deep = Variable::from_stored("json", &json).expect("it is loaded");
    let mut state = start(&definition, &[], 1000).expect("it starts").state;
    state
        .variables
        .insert((INSTANCE, "deep".into()), deep.clone());
    let max = CommandLimits::default().max_instance_variables;

    // It is kept, and can be replaced.
    let next = complete(&definition, &state, &[("a", 100)], &[], max).expect("it goes on");
    assert!(next.state.variables[&(INSTANCE, "deep".into())] == deep);
    let next = complete(&definition, &state, &[("deep", 100)], &[], max).expect("it goes on");
    assert_eq!(next.state.variables_size(), 103);
    let canceled = run_with(&definition, state.clone(), Command::Cancel, &limit(0));
    assert!(!canceled.expect("it is canceled").state.is_running());

    // An expression that reads it fails, others do not.
    let output = r#"<camunda:outputParameter name="o">${deep}</camunda:outputParameter>"#;
    let error = complete(&with(output, 2), &state, &[], &[], max).expect_err("too deep");
    assert_eq!(error.element.as_deref(), Some("A"));
    assert!(
        matches!(
            &error.cause,
            Cause::Mapping {
                error: MappingError::Expression(ExprError::Limit(LimitExceeded::ValueDepth)),
                ..
            }
        ),
        "{error:?}"
    );
    // A node with the highest limit can read it and pass it on.
    let next = complete(&with(output, MAX_STORED_DEPTH), &state, &[], &[], max);
    assert!(next.expect("not too deep").state.variables[&(INSTANCE, "o".into())] == deep);
}

#[test]
fn a_limit_above_the_depth_of_rows_is_refused() {
    let new = |depth| Definition::new(parse(&two_tasks_body("")), &shallow(depth));
    assert!(new(MAX_STORED_DEPTH).is_ok());
    let error = new(MAX_STORED_DEPTH + 1).expect_err("too deep");
    assert_eq!(error, DefinitionError::MaxValueDepth(MAX_STORED_DEPTH + 1));
}

#[test]
fn a_deployed_process_loads_with_a_limit_above_the_depth_of_rows() {
    // As for the other limits, a process must not fail on one node only.
    let options = shallow(MAX_STORED_DEPTH + 1);
    let stored = definition(&two_tasks_body("")).encode().expect("storable");
    let loaded = Definition::decode(stored.format, &stored.json, &options);
    assert!(loaded.is_ok(), "{:?}", loaded.err());
}

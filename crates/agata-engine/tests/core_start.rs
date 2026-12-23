//! Starting a process, following its flows and ending it (ENG-1, ENG-2, ENG-3,
//! NFR-15; ADR-0056, ADR-0059).

mod common;

use agata_engine::core::{
    Cause, Changes, Command, CommandLimits, Definition, DefinitionError, ElementInstance,
    ExecutionError, HistoryEvent, InstanceRow, InstanceState, Kind, Outcome, Start,
};
use agata_engine::expr::ExprOptions;
use agata_engine::variable::{Variable, VariableError, VariableValue};
use agata_model::identifier::IdentifierError;
use agata_model::model::{ElementIdx, FlowIdx};
use common::{INSTANCE, NOW, definition, flows, parse, run, run_with, steps, try_definition};
use uuid::Uuid;

const S: &str = r#"<bpmn:startEvent id="S"/>"#;
const E: &str = r#"<bpmn:endEvent id="E"/>"#;

fn tasks(ids: &str) -> String {
    ids.split_whitespace()
        .map(|id| format!(r#"<bpmn:task id="{id}"/>"#))
        .collect()
}

fn start(definition: &Definition) -> Result<Outcome, ExecutionError> {
    start_with(definition, Start::default(), &CommandLimits::default())
}

fn start_with(
    definition: &Definition,
    start: Start,
    limits: &CommandLimits,
) -> Result<Outcome, ExecutionError> {
    let state = InstanceState::new(INSTANCE);
    run_with(definition, state, Command::Start(start), limits)
}

fn text(text: &str) -> Variable {
    Variable::new(
        VariableValue::String(text.into()),
        &ExprOptions::default().limits,
    )
    .expect("a valid value")
}

fn variables(values: &[(&str, &str)]) -> Start {
    Start {
        variables: values
            .iter()
            .map(|(name, value)| ((*name).into(), text(value)))
            .collect(),
        ..Start::default()
    }
}

#[test]
fn a_process_without_wait_states_leaves_only_history() {
    let definition = definition(&format!("{S}{}{E}{}", tasks("T"), flows("S>T T>E")));
    let command = Start {
        business_key: Some("order-1".into()),
        start_user: Some("mary".into()),
        ..Start::default()
    };
    let outcome = start_with(&definition, command, &CommandLimits::default()).expect("it runs");

    let (s, t, e) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
    let started = |id, element| HistoryEvent::ElementStarted {
        id,
        parent: None,
        element: ElementIdx(element),
    };
    let ended = |id| HistoryEvent::ElementEnded { id };
    assert_eq!(
        outcome.history,
        [
            HistoryEvent::InstanceStarted(InstanceRow {
                business_key: Some("order-1".into()),
                start_user: Some("mary".into()),
            }),
            started(s, 0),
            ended(s),
            started(t, 1),
            ended(t),
            started(e, 2),
            ended(e),
            HistoryEvent::InstanceEnded,
        ]
    );
    assert_eq!(outcome.changes, Changes::default());
    assert_eq!(outcome.state, InstanceState::new(INSTANCE));
    assert!(!outcome.state.is_running());
    assert_eq!(outcome.at, NOW.parse().expect("a timestamp"));
}

#[test]
fn manual_tasks_and_throw_events_are_passed_through() {
    let definition = definition(&format!(
        r#"{S}<bpmn:manualTask id="M"/><bpmn:intermediateThrowEvent id="I"/>{E}{}"#,
        flows("S>M M>I I>E")
    ));
    let outcome = start(&definition).expect("it runs");
    assert_eq!(
        steps(&definition, &outcome),
        "start +S -S +M -M +I -I +E -E end"
    );
}

/// ADR-0056 point 4: depth first, in the document order of the flows.
#[test]
fn each_of_several_paths_runs_to_its_end_before_the_next() {
    let definition = definition(&format!(
        r#"{S}{}{E}<bpmn:endEvent id="E2"/>{}"#,
        tasks("A B C D"),
        // `C` has no outgoing flow, and both other paths enter `D`.
        flows("S>B B>D S>C S>A A>D D>E D>E2")
    ));
    let outcome = start(&definition).expect("it runs");
    assert_eq!(
        steps(&definition, &outcome),
        "start +S -S +B -B +D -D +E -E +E2 -E2 +C -C +A -A +D -D +E -E +E2 -E2 end"
    );
}

#[test]
fn a_start_event_alone_is_a_process() {
    let definition = definition(S);
    let outcome = start(&definition).expect("it runs");
    assert_eq!(steps(&definition, &outcome), "start +S -S end");
}

#[test]
fn the_same_input_gives_the_same_result() {
    let definition = definition(&format!("{S}{}{}", tasks("A B"), flows("S>A S>B A>B")));
    let run = || {
        start_with(
            &definition,
            variables(&[("x", "1")]),
            &CommandLimits::default(),
        )
    };
    assert_eq!(run().expect("it runs"), run().expect("it runs"));
}

#[test]
fn a_loop_without_a_wait_state_ends_at_the_limit() {
    let definition = definition(&format!("{S}{}{}", tasks("A B"), flows("S>A A>B B>A")));
    let error = start(&definition).expect_err("a limit");
    // `S` is the first element, `A` every even one, and number 10,001 is too many.
    assert_eq!(error.element.as_deref(), Some("B"));
    assert!(matches!(
        error.cause,
        Cause::TooManyElements { max: 10_000 }
    ));
    assert_eq!(
        error.to_string(),
        "element 'B': the command enters more than 10000 elements without a wait state"
    );
}

/// The paths that have not started yet must not fill the memory: here there
/// would be 50 million.
#[test]
fn a_loop_with_many_flows_ends_at_the_limit() {
    let definition = definition(&format!(
        "{S}{}{}",
        tasks("A"),
        flows(&format!("S>A{}", " A>A".repeat(5_000)))
    ));
    let error = start(&definition).expect_err("a limit");
    assert_eq!(error.element.as_deref(), Some("A"));
    assert!(matches!(error.cause, Cause::TooManyElements { .. }));
}

#[test]
fn a_long_process_needs_no_stack() {
    fn chain(tasks: usize) -> Definition {
        let mut body = String::from(S);
        let mut pairs = String::from("S>T1");
        for i in 1..=tasks {
            body += &format!(r#"<bpmn:task id="T{i}"/>"#);
            pairs += &format!(" T{i}>T{}", i + 1);
        }
        body += &format!(r#"<bpmn:endEvent id="T{}"/>"#, tasks + 1);
        definition(&(body + &flows(&pairs)))
    }
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            // With the start and end event, exactly as many as allowed.
            let outcome = start(&chain(9_998)).expect("it runs");
            assert_eq!(outcome.history.len(), 2 * 10_000 + 2);
            let error = start(&chain(9_999)).expect_err("a limit");
            assert_eq!(error.element.as_deref(), Some("T10000"));
        })
        .expect("a thread")
        .join()
        .expect("no overflow");
}

#[test]
fn a_dmn_decision_is_refused_with_its_element() {
    let error = try_definition(&format!(
        r#"{S}<bpmn:businessRuleTask id="Rate" camunda:decisionRef="rate"/>{}"#,
        flows("S>Rate")
    ))
    .expect_err("a decision");
    assert_eq!(
        error,
        DefinitionError::Decision {
            element: "Rate".into()
        }
    );
    assert_eq!(
        error.to_string(),
        "element 'Rate': a DMN decision cannot be executed yet"
    );
}

#[test]
fn a_process_with_mistakes_is_refused() {
    let refused =
        |process| Definition::new(process, &ExprOptions::default()).expect_err("a mistake");
    let process = || "P".to_owned();

    let mistake = parse(&format!(
        r#"{S}<bpmn:userTask id="U" camunda:assignee="= 1 +"/>{}"#,
        flows("S>U")
    ));
    let DefinitionError::Expressions(found) = refused(mistake) else {
        panic!("not an expression");
    };
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].element_id.as_deref(), Some("U"));

    let mut two_starts = parse(&format!("{S}{}", tasks("A")));
    two_starts.elements[1].behavior = two_starts.elements[0].behavior.clone();
    assert_eq!(
        refused(two_starts),
        DefinitionError::StartEvent { process: process() }
    );
}

/// Warnings do not refuse a process, but the caller gets them.
#[test]
fn a_definition_comes_with_its_warnings() {
    let process = parse(&format!(
        r#"{S}<bpmn:userTask id="U" camunda:assignee="${{users.next()}}"/>{}"#,
        flows("S>U")
    ));
    let (definition, warnings) =
        Definition::new(process, &ExprOptions::default()).expect("only a warning");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].element_id.as_deref(), Some("U"));
    assert_eq!(definition.expressions().len(), 1);
}

/// Such a process does not come from the parser, but nothing may panic or lose
/// a path later.
#[test]
fn a_process_whose_flows_do_not_fit_its_elements_is_refused() {
    let valid = parse(&format!("{S}{}{}", tasks("A B"), flows("S>A S>B A>B")));
    assert!(Definition::new(valid.clone(), &ExprOptions::default()).is_ok());
    let far = 99;
    let breaks: [fn(&mut agata_model::CompiledProcess, u32); 12] = [
        |p, far| p.flows[0].target = ElementIdx(far),
        |p, far| p.flows[0].source = ElementIdx(far),
        |p, _| p.flows[0].target = ElementIdx(2),
        |p, _| p.flows[0].source = ElementIdx(1),
        |p, _| p.flows.clear(),
        |p, far| p.elements[1].outgoing.push(FlowIdx(far)),
        |p, far| p.elements[1].parent = Some(ElementIdx(far)),
        |p, far| p.elements[1].default_flow = Some(FlowIdx(far)),
        // A flow of another element, a missing one, the wrong order, twice.
        |p, _| p.elements[1].default_flow = Some(FlowIdx(0)),
        |p, _| p.elements[0].outgoing.truncate(1),
        |p, _| p.elements[0].outgoing.reverse(),
        |p, _| p.elements[2].incoming = vec![FlowIdx(1), FlowIdx(1)],
    ];
    for (i, change) in breaks.into_iter().enumerate() {
        let mut process = valid.clone();
        change(&mut process, far);
        assert_eq!(
            Definition::new(process, &ExprOptions::default()).err(),
            Some(DefinitionError::Reference {
                process: "P".into()
            }),
            "number {i}"
        );
    }
}

/// Nothing is skipped silently.
#[test]
fn what_is_not_supported_yet_fails_with_its_element() {
    let io = |parameter: &str| {
        format!(
            r#"<bpmn:task id="X"><bpmn:extensionElements><camunda:inputOutput>{parameter}</camunda:inputOutput></bpmn:extensionElements></bpmn:task>"#
        )
    };
    let gateway = |kind: &str| {
        format!(
            r#"<bpmn:{kind}Gateway id="X"/>{}<bpmn:sequenceFlow id="g" sourceRef="X" targetRef="A"/>"#,
            tasks("A")
        )
    };
    let input = io(r#"<camunda:inputParameter name="a">1</camunda:inputParameter>"#);
    let output = io(r#"<camunda:outputParameter name="a">1</camunda:outputParameter>"#);
    for (element, what) in [
        (gateway("exclusive").as_str(), "a gateway"),
        (&gateway("parallel"), "a gateway"),
        (r#"<bpmn:userTask id="X"/>"#, "a user task"),
        (
            r#"<bpmn:serviceTask id="X" camunda:type="external" camunda:topic="t"/>"#,
            "an external task",
        ),
        (
            r#"<bpmn:businessRuleTask id="X" camunda:type="external" camunda:topic="t"/>"#,
            "an external task",
        ),
        (
            r#"<bpmn:endEvent id="X"><bpmn:terminateEventDefinition/></bpmn:endEvent>"#,
            "a terminate end event",
        ),
        (
            r#"<bpmn:task id="X" camunda:asyncBefore="true"/>"#,
            "an async boundary",
        ),
        (
            r#"<bpmn:task id="X" camunda:asyncAfter="true"/>"#,
            "an async boundary",
        ),
        (&input, "an input or output parameter"),
        (&output, "an input or output parameter"),
    ] {
        let definition = definition(&format!("{S}{element}{}", flows("S>X")));
        let error = start(&definition).expect_err(element);
        assert_eq!(
            error.to_string(),
            format!("element 'X': {what} cannot be executed yet")
        );
    }
}

#[test]
fn conditions_default_flows_and_the_initiator_are_not_supported_yet() {
    let conditional = format!(
        r#"{S}{}<bpmn:sequenceFlow id="a" sourceRef="S" targetRef="X"/><bpmn:sequenceFlow id="b" sourceRef="X" targetRef="A"/><bpmn:sequenceFlow id="c" sourceRef="X" targetRef="A"><bpmn:conditionExpression>= true</bpmn:conditionExpression></bpmn:sequenceFlow>"#,
        tasks("X A")
    );
    let default = format!(
        r#"{S}<bpmn:task id="X" default="f1"/>{}{}"#,
        tasks("A"),
        flows("S>X X>A X>A")
    );
    let initiator = r#"<bpmn:startEvent id="X" camunda:initiator="who"/>"#.to_owned();
    for (body, what) in [
        (conditional, "a condition"),
        (default, "a default flow"),
        (initiator, "an initiator"),
    ] {
        let error = start(&definition(&body)).expect_err(what);
        assert_eq!(
            error.to_string(),
            format!("element 'X': {what} cannot be executed yet")
        );
    }
}

/// ENG-1: nothing stays behind, but the history has the variables.
#[test]
fn start_variables_belong_to_the_instance() {
    let definition = definition(S);
    let start = variables(&[("b", "2"), ("a", "1")]);
    let outcome = start_with(&definition, start, &CommandLimits::default()).expect("it runs");
    assert_eq!(steps(&definition, &outcome), "start a= b= +S -S end");
    assert_eq!(
        outcome.history[1],
        HistoryEvent::VariableSet {
            scope: INSTANCE,
            name: "a".into(),
            value: text("1"),
        }
    );
    assert_eq!(outcome.changes, Changes::default());
    assert!(outcome.state.variables.is_empty());
}

#[test]
fn start_variables_are_checked() {
    let definition = definition(S);
    let fails = |start| {
        start_with(&definition, start, &CommandLimits::default()).expect_err("not a variable")
    };
    for (name, problem) in [
        ("", IdentifierError::Empty),
        ("a\0", IdentifierError::UnsafeCharacter),
        (&"n".repeat(1025), IdentifierError::TooLong { max: 1024 }),
    ] {
        let error = fails(variables(&[(name, "secret")]));
        assert_eq!(error.element, None);
        assert!(matches!(error.cause, Cause::VariableName(found) if found == problem));
    }

    let max = ExprOptions::default().max_variable_size;
    let error = fails(variables(&[("big", &"x".repeat(max))]));
    assert!(matches!(
        &error.cause,
        Cause::Variable { name, error: VariableError::TooLarge { .. } } if name == "big"
    ));
    assert_eq!(
        error.to_string(),
        format!("the variable 'big' cannot be stored: the value is larger than {max} bytes")
    );
}

#[test]
fn the_business_key_and_the_start_user_are_checked() {
    let definition = definition(S);
    let start = |key: Option<&str>, user: Option<&str>| {
        let command = Start {
            business_key: key.map(Into::into),
            start_user: user.map(Into::into),
            ..Start::default()
        };
        start_with(&definition, command, &CommandLimits::default())
    };
    let long = "n".repeat(1025);
    for (text, problem) in [
        ("secret\0", IdentifierError::UnsafeCharacter),
        ("secret\u{202E}", IdentifierError::UnsafeCharacter),
        ("\n", IdentifierError::UnsafeCharacter),
        (&long, IdentifierError::TooLong { max: 1024 }),
    ] {
        let error = start(Some(text), None).expect_err("a bad key");
        assert_eq!(error.element, None);
        assert_eq!(
            error.to_string(),
            format!("the business key cannot be used: {problem}")
        );
        let error = start(None, Some(text)).expect_err("a bad user");
        assert!(
            error
                .to_string()
                .starts_with("the start user cannot be used")
        );
        assert!(!error.to_string().contains("secret"));
    }
    // Camunda 7 keeps an empty key; an empty user is no user.
    for key in ["", " "] {
        let outcome = start(Some(key), None).expect("it runs");
        let HistoryEvent::InstanceStarted(row) = &outcome.history[0] else {
            panic!("not the start");
        };
        assert_eq!(row.business_key.as_deref(), Some(key));
    }
    assert!(start(None, Some("")).is_err());
}

/// They can be personal data.
#[test]
fn debug_does_not_show_the_business_key_and_the_start_user() {
    let command = Start {
        business_key: Some("secret-key".into()),
        start_user: Some("secret-user".into()),
        ..variables(&[("x", "secret-value")])
    };
    let mut state = InstanceState::new(INSTANCE);
    state.business_key.clone_from(&command.business_key);
    let shown = format!("{state:?} {:?}", Command::Start(command.clone()));
    let outcome = start_with(&definition(S), command, &CommandLimits::default()).expect("it runs");
    let shown = format!("{shown} {outcome:?}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(shown.contains("business_key"));
}

/// ADR-0059: a variable counts for its row and for the history, everything else
/// with at least 64 bytes.
#[test]
fn the_bytes_written_are_limited() {
    let definition = definition(S);
    let fits = |start: &Start, max_written| {
        let limits = CommandLimits {
            max_written,
            ..CommandLimits::default()
        };
        match start_with(&definition, start.clone(), &limits) {
            Ok(_) => true,
            Err(ExecutionError {
                cause: Cause::TooMuchWritten { max },
                ..
            }) => {
                assert_eq!(max, max_written);
                false
            }
            Err(other) => panic!("{other}"),
        }
    };
    // The row and four events: the instance and the start event, start and end.
    let empty = 5 * 64;
    let key = Start {
        business_key: Some("k".repeat(100)),
        start_user: Some("u".repeat(100)),
        ..Start::default()
    };
    for (start, bytes) in [
        (Start::default(), empty),
        (variables(&[("x", "")]), empty + 2 * 64),
        // The name, 16 bytes for the value, and its text.
        (
            variables(&[("x", &"x".repeat(1000))]),
            empty + 2 * (1 + 16 + 1000),
        ),
        (key, empty + 2 * (200 - 64)),
    ] {
        assert!(fits(&start, bytes));
        assert!(!fits(&start, bytes - 1));
    }
}

#[test]
fn a_running_instance_cannot_start_again() {
    let definition = definition(S);
    let mut waiting = InstanceState::new(INSTANCE);
    let task = ElementInstance {
        element: ElementIdx(0),
        parent: None,
        kind: Kind::UserTask,
    };
    waiting.elements.insert(Uuid::from_u128(1), task);
    assert!(waiting.is_running());
    let mut with_variable = InstanceState::new(INSTANCE);
    with_variable
        .variables
        .insert((INSTANCE, "x".into()), text("1"));
    for state in [waiting, with_variable] {
        let command = Command::Start(Start::default());
        let error = run(&definition, state, command).expect_err("running");
        assert!(matches!(error.cause, Cause::AlreadyStarted));
    }
}

/// ADR-0012: no I/O, and time and IDs only from the context.
#[test]
fn the_core_does_no_io() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/src/core");
    let mut files = 0;
    for file in std::fs::read_dir(folder).expect("the folder") {
        let path = file.expect("a file").path();
        let source = std::fs::read_to_string(&path).expect("a text");
        files += 1;
        for word in [
            "sqlx",
            "tokio",
            "std::time",
            "std::fs",
            "std::net",
            "std::env",
            "SystemClock",
            "Timestamp::now",
            "Zoned::now",
            "now_v7",
            "new_v4",
            "id::new_id",
            "rand::",
        ] {
            assert!(!source.contains(word), "{word} in {}", path.display());
        }
    }
    assert!(files >= 5);
}

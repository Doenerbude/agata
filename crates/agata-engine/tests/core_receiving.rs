//! Receiving messages in the core: message catch events, receive tasks and message boundary
//! events (ENG-5, ENG-6, ENG-7, MSG-1, ADR-0078, ADR-0079).

mod common;

use std::collections::BTreeMap;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, DefinitionError, ElementInstance, Field,
    HistoryEvent, InstanceState, Kind, Outcome, RowChange, Start,
};
use agata_engine::expr::ExprError;
use agata_engine::variable::{Variable, VariableValue};
use agata_model::identifier::IdentifierError;
use common::{INSTANCE, definition, flows, run, run_with, steps, try_definition};
use uuid::Uuid;

const DEFINITION: &str = r#"<bpmn:messageEventDefinition messageRef="M"/>"#;
const BESIDE: &str = r#"cancelActivity="false""#;

/// An input and an output that sees everything of the element.
const MAPPINGS: &str = r#"<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="i">inner</camunda:inputParameter><camunda:outputParameter name="o">${i}-${l}-${v}</camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements>"#;

fn message(name: &str) -> String {
    format!(r#"<bpmn:message id="M" name="{name}"/>"#)
}

/// The two elements `A` that wait for the message themselves.
fn receivers(settings: &str, content: &str) -> [String; 2] {
    [
        format!(
            r#"<bpmn:intermediateCatchEvent id="A" {settings}>{content}{DEFINITION}</bpmn:intermediateCatchEvent>"#
        ),
        format!(
            r#"<bpmn:receiveTask id="A" messageRef="M" {settings}>{content}</bpmn:receiveTask>"#
        ),
    ]
}

/// `S`, then `elements` with `A`, then the user task `N`.
fn model(name: &str, elements: &str, more: &str) -> Definition {
    definition(&body(name, elements, more))
}

fn body(name: &str, elements: &str, more: &str) -> String {
    format!(
        r#"{}<bpmn:startEvent id="S"/>{elements}<bpmn:userTask id="N"/>{}"#,
        message(name),
        flows(&format!("S>A A>N {more}"))
    )
}

/// The activity `A` with an event `B` for the message, which leads to the user task `L`.
fn with_event(activity: &str, attributes: &str, more: &str) -> Definition {
    let event = format!(
        r#"{activity}<bpmn:boundaryEvent id="B" attachedToRef="A" {attributes}>{DEFINITION}</bpmn:boundaryEvent><bpmn:userTask id="L"/>"#
    );
    model("stop", &event, &format!("B>L {more}"))
}

fn text(value: &str) -> Variable {
    let limits = agata_feel::Limits::default();
    Variable::new(VariableValue::String(value.into()), &limits).expect("a valid value")
}

fn texts(pairs: &str) -> BTreeMap<String, Variable> {
    let pairs = pairs.split_whitespace();
    let pairs = pairs.map(|pair| pair.split_once('=').expect("a pair"));
    pairs
        .map(|(name, value)| (name.into(), text(value)))
        .collect()
}

fn try_start(
    definition: &Definition,
    variables: BTreeMap<String, Variable>,
) -> Result<Outcome, agata_engine::core::ExecutionError> {
    let start = Start {
        variables,
        ..Start::default()
    };
    run(
        definition,
        InstanceState::new(INSTANCE),
        Command::Start(start),
    )
}

fn start(definition: &Definition, variables: &str) -> Outcome {
    try_start(definition, texts(variables)).expect("the process starts")
}

fn find(definition: &Definition, state: &InstanceState, element: &str) -> Uuid {
    let idx = definition.process().by_id[element];
    let mut found = state.elements.iter().filter(|(_, row)| row.element == idx);
    *found.next().unwrap_or_else(|| panic!("{element}")).0
}

/// What waits, by the ID of its element.
fn waiting(definition: &Definition, state: &InstanceState) -> Vec<String> {
    let id = |row: &ElementInstance| definition.process().element(row.element).id.clone();
    state.elements.values().map(id).collect()
}

fn send(id: Uuid, variables: &str, local_variables: &str) -> Command {
    Command::ReceiveMessage {
        element_instance: id,
        variables: texts(variables),
        local_variables: texts(local_variables),
    }
}

/// The variables of the process instance.
fn variables(state: &InstanceState) -> BTreeMap<String, Variable> {
    let of_instance = state
        .variables
        .iter()
        .filter(|((scope, _), _)| *scope == state.id);
    of_instance
        .map(|((_, name), value)| (name.clone(), value.clone()))
        .collect()
}

fn name(outcome: &Outcome, id: Uuid) -> &str {
    match &outcome.changes.subscriptions[&id] {
        RowChange::Insert(row) => &row.name,
        change => panic!("nothing new waits: {change:?}"),
    }
}

#[test]
fn an_element_waits_until_its_message_arrives() {
    for element in receivers("", "") {
        let definition = model("paid", &element, "");
        let outcome = start(&definition, "");
        assert_eq!(steps(&definition, &outcome), "start +S -S +A");
        let id = find(&definition, &outcome.state, "A");
        assert_eq!(outcome.state.elements[&id].kind, Kind::Message);
        assert_eq!(name(&outcome, id), "paid");
        assert!(outcome.stuck.is_none());

        let outcome = run(&definition, outcome.state, send(id, "", "")).expect("it goes on");
        assert_eq!(steps(&definition, &outcome), "- +N !N");
        assert_eq!(outcome.changes.subscriptions[&id], RowChange::Delete);
    }
}

/// The name is evaluated once, after the inputs, and does not change with the variables.
#[test]
fn the_name_can_come_from_an_input() {
    let input = r#"<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="order">${key}-1</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements>"#;
    for written in ["paid-${order}", "= &quot;paid-&quot; + order"] {
        for element in receivers("", input) {
            let definition = model(written, &element, "");
            let outcome = start(&definition, "key=K order=outer");
            let id = find(&definition, &outcome.state, "A");
            assert_eq!(name(&outcome, id), "paid-K-1", "{written}");
        }
    }
}

#[test]
fn a_name_that_cannot_be_used_is_an_error() {
    let long = "m".repeat(257);
    let limits = agata_feel::Limits::default();
    let null = Variable::new(VariableValue::Null, &limits).expect("a valid value");
    let number = Variable::new(VariableValue::Integer(1), &limits).expect("a valid value");
    let event = format!(
        r#"<bpmn:userTask id="A"/><bpmn:boundaryEvent id="B" attachedToRef="A">{DEFINITION}</bpmn:boundaryEvent>"#
    );
    let [catch, receive] = receivers("", "");
    for (element, id) in [(catch, "A"), (receive, "A"), (event, "B")] {
        let definition = model("${m}", &element, "");
        for (value, expected) in [
            (Some(null.clone()), "a string"),
            (Some(number.clone()), "a string"),
            (Some(text(" ")), "empty"),
            (Some(text(&long)), "too long"),
            (None, "unknown"),
        ] {
            let variables = value.map(|value| ("m".to_owned(), value));
            let error = try_start(&definition, variables.into_iter().collect());
            let error = error.expect_err(expected);
            assert_eq!(error.element.as_deref(), Some(id));
            let Cause::Field { field, error } = error.cause else {
                panic!("{error}");
            };
            assert_eq!(field, Field::MessageName);
            let fits = match expected {
                "a string" => matches!(
                    error,
                    ExprError::WrongType {
                        expected: "string",
                        ..
                    }
                ),
                "empty" => matches!(
                    error,
                    ExprError::Identifier {
                        problem: IdentifierError::Empty,
                        ..
                    }
                ),
                "too long" => matches!(
                    error,
                    ExprError::Identifier {
                        problem: IdentifierError::TooLong { max: 256 },
                        ..
                    }
                ),
                _ => matches!(error, ExprError::UnknownVariable(_)),
            };
            assert!(fits, "{expected}: {error}");
        }
        let longest = "m".repeat(256);
        start(&definition, &format!("m={longest}"));
    }
}

/// A new field needs a translation, whatever the settings are (ADR-0085).
#[test]
fn a_name_with_a_method_call_cannot_be_deployed() {
    for element in receivers("", "") {
        let error = try_definition(&body("${b.name()}", &element, ""));
        let Err(DefinitionError::Expressions(diagnostics)) = error else {
            panic!("{error:?}");
        };
        let message = &diagnostics[0].message;
        assert!(message.contains("write a text, or a FEEL"), "{message}");
    }
}

/// Rule 3 of ADR-0058 from the element on: an input with the name of a variable takes it.
/// Local ones are visible to the conditions and outputs, and then gone.
#[test]
fn an_element_takes_the_variables_as_a_task_does() {
    for element in receivers("", MAPPINGS) {
        let definition = model("paid", &element, "");
        let outcome = start(&definition, "i=outer l=outer v=old");
        let id = find(&definition, &outcome.state, "A");
        let command = send(id, "i=new v=new", "l=local");
        let outcome = run(&definition, outcome.state, command).expect("it goes on");
        let expected = texts("i=outer l=outer v=new o=new-local-new");
        assert_eq!(variables(&outcome.state), expected);
        assert!(
            outcome
                .state
                .variables
                .keys()
                .all(|(scope, _)| *scope == INSTANCE)
        );
    }
}

#[test]
fn a_local_variable_never_leaves_its_element() {
    for element in receivers("", "") {
        let definition = model("paid", &element, "");
        let outcome = start(&definition, "");
        let id = find(&definition, &outcome.state, "A");
        let outcome = run(&definition, outcome.state, send(id, "a=1", "b=2"));
        assert_eq!(variables(&outcome.expect("it goes on").state), texts("a=1"));
    }
}

#[test]
fn a_message_waits_behind_and_before_async_boundaries() {
    let settings = r#"camunda:asyncBefore="true" camunda:asyncAfter="true""#;
    for element in receivers(settings, "") {
        let definition = model("paid", &element, "");
        let outcome = start(&definition, "");
        assert!(outcome.changes.subscriptions.is_empty());
        let boundary = find(&definition, &outcome.state, "A");
        let go_on = Command::ContinueAsync {
            element_instance: boundary,
        };
        let outcome = run(&definition, outcome.state, go_on).expect("it goes on");
        let id = find(&definition, &outcome.state, "A");
        let error = run(
            &definition,
            outcome.state.clone(),
            Command::ContinueAsync {
                element_instance: id,
            },
        );
        assert!(matches!(error.unwrap_err().cause, Cause::WrongKind { .. }));
        let outcome = run(&definition, outcome.state, send(id, "a=1", "b=2")).expect("goes on");
        let after = find(&definition, &outcome.state, "A");
        assert!(matches!(
            outcome.state.elements[&after].kind,
            Kind::AsyncAfter { .. }
        ));
        assert_eq!(outcome.state.variables.len(), 1);
    }
}

/// The history does not show an event before it fires.
#[test]
fn an_interrupting_event_ends_its_activity_and_goes_on() {
    let [_, receive] = receivers("", MAPPINGS);
    let receive = receive.replace(r#"messageRef="M""#, r#"messageRef="Other""#)
        + r#"<bpmn:message id="Other" name="other"/>"#;
    for activity in [
        format!(r#"<bpmn:userTask id="A">{MAPPINGS}</bpmn:userTask>"#),
        receive,
    ] {
        let definition = with_event(&activity, "", "");
        let outcome = start(&definition, "i=outer v=old");
        let shown = steps(&definition, &outcome);
        assert!(
            shown.ends_with("+A i= !A") || shown.ends_with("+A i="),
            "{shown}"
        );
        let state = &outcome.state;
        let (a, b) = (find(&definition, state, "A"), find(&definition, state, "B"));
        assert_eq!(state.elements[&b].attached_to, Some(a));
        assert_eq!(name(&outcome, b), "stop");

        // The input with the same name goes with the activity, so the value is not lost.
        let outcome = run(
            &definition,
            outcome.state,
            send(b, "i=new v=new", "l=local"),
        );
        let outcome = outcome.expect("it goes on");
        assert_eq!(steps(&definition, &outcome), "x i= v= +B l= -B +L !L");
        assert_eq!(waiting(&definition, &outcome.state), ["L"]);
        assert_eq!(variables(&outcome.state), texts("i=new v=new"));
        assert_eq!(outcome.state.variables.len(), 2);
    }
}

/// Each message starts a path, and the event waits on in the same row.
#[test]
fn an_event_beside_its_activity_receives_again_and_again() {
    let activity = format!(r#"<bpmn:userTask id="A">{MAPPINGS}</bpmn:userTask>"#);
    let definition = with_event(&activity, BESIDE, "");
    let mut outcome = start(&definition, "i=outer v=old");
    let b = find(&definition, &outcome.state, "B");
    let a = find(&definition, &outcome.state, "A");
    for value in ["i=1 v=1", "i=2 v=2", "i=3 v=3"] {
        outcome = run(&definition, outcome.state, send(b, value, "l=1")).expect("it goes on");
        assert!(outcome.changes.subscriptions.is_empty());
        assert!(!outcome.changes.elements.contains_key(&b));
        assert_eq!(steps(&definition, &outcome), "i= v= +B l= -B +L !L");
    }
    assert_eq!(waiting(&definition, &outcome.state).len(), 5);
    // The input of the activity takes the value, as in Camunda 7.
    assert_eq!(variables(&outcome.state), texts("i=outer v=3"));
    let (input, value) = (&outcome.state.variables[&(a, "i".to_owned())], text("3"));
    assert_eq!(*input, value);

    let complete = Command::CompleteUserTask {
        element_instance: a,
        variables: texts("l=l"),
    };
    let outcome = run(&definition, outcome.state, complete).expect("it goes on");
    assert_eq!(outcome.changes.subscriptions[&b], RowChange::Delete);
    assert_eq!(waiting(&definition, &outcome.state), ["L", "L", "L", "N"]);
}

/// The conditions of its flows see the local variables, also after an async boundary.
#[test]
fn the_flows_of_an_event_see_its_local_variables() {
    let boundary = r#"camunda:asyncBefore="true""#;
    for (attributes, is_async) in [
        (String::new(), false),
        (BESIDE.into(), false),
        (boundary.into(), true),
        (format!("{BESIDE} {boundary}"), true),
    ] {
        let event = format!(
            r#"<bpmn:userTask id="A"/><bpmn:boundaryEvent id="B" attachedToRef="A" {attributes}>{DEFINITION}</bpmn:boundaryEvent><bpmn:userTask id="L"/><bpmn:userTask id="K"/>
<bpmn:sequenceFlow id="l" sourceRef="B" targetRef="L"><bpmn:conditionExpression>${{way == 'l'}}</bpmn:conditionExpression></bpmn:sequenceFlow>
<bpmn:sequenceFlow id="k" sourceRef="B" targetRef="K"><bpmn:conditionExpression>${{way == 'k'}}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
        );
        let definition = model("stop", &event, "");
        let outcome = start(&definition, "way=l");
        let b = find(&definition, &outcome.state, "B");
        let mut outcome = run(&definition, outcome.state, send(b, "", "way=k")).expect("goes on");
        if is_async {
            let kind = |row: &&ElementInstance| matches!(row.kind, Kind::AsyncBefore { .. });
            assert_eq!(outcome.state.elements.values().filter(kind).count(), 1);
            let mut rows = outcome.state.elements.iter();
            let boundary = rows.find(|(_, row)| kind(row)).map(|(id, _)| *id);
            let element_instance = boundary.expect("a boundary");
            let go_on = Command::ContinueAsync { element_instance };
            outcome = run(&definition, outcome.state, go_on).expect("it goes on");
        }
        let waiting = waiting(&definition, &outcome.state);
        assert!(
            waiting.contains(&"K".to_owned()),
            "{attributes}: {waiting:?}"
        );
        assert!(
            !waiting.contains(&"L".to_owned()),
            "{attributes}: {waiting:?}"
        );
        assert_eq!(outcome.state.variables.len(), 1, "{attributes}");
    }
}

/// Timers and messages at a receive task, which ends all of them.
#[test]
fn a_receive_task_can_have_events() {
    let [_, receive] = receivers("", "");
    let timer = r#"<bpmn:boundaryEvent id="T" attachedToRef="A"><bpmn:timerEventDefinition><bpmn:timeDuration>PT1H</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:boundaryEvent><bpmn:message id="Stop" name="stop"/><bpmn:boundaryEvent id="B" attachedToRef="A"><bpmn:messageEventDefinition messageRef="Stop"/></bpmn:boundaryEvent><bpmn:userTask id="L"/>"#;
    let definition = model("paid", &(receive + timer), "T>L B>L");
    let outcome = start(&definition, "");
    let state = outcome.state;
    assert_eq!(waiting(&definition, &state).len(), 3);
    let fire = Command::FireTimer {
        element_instance: find(&definition, &state, "T"),
        due: None,
    };
    let a = send(find(&definition, &state, "A"), "", "");
    let b = send(find(&definition, &state, "B"), "", "");
    for (command, next) in [(a, "N"), (b, "L"), (fire, "L")] {
        let outcome = run(&definition, state.clone(), command).expect("it goes on");
        assert_eq!(waiting(&definition, &outcome.state), [next]);
        assert_eq!(outcome.changes.elements.len(), 4);
    }
}

#[test]
fn only_what_waits_for_a_message_receives_one() {
    let definition = with_event(r#"<bpmn:userTask id="A"/>"#, "", "");
    let state = start(&definition, "").state;
    let a = find(&definition, &state, "A");
    let error = run(&definition, state.clone(), send(a, "", "")).unwrap_err();
    assert!(matches!(error.cause, Cause::WrongKind { .. }), "{error}");
    let b = find(&definition, &state, "B");
    let complete = Command::CompleteUserTask {
        element_instance: b,
        variables: BTreeMap::new(),
    };
    let error = run(&definition, state.clone(), complete).unwrap_err();
    assert!(matches!(error.cause, Cause::WrongKind { .. }), "{error}");
    let gone = Uuid::from_u128(99);
    let error = run(&definition, state, send(gone, "", "")).unwrap_err();
    assert!(matches!(error.cause, Cause::NoSuchElementInstance(id) if id == gone));
}

#[test]
fn a_canceled_instance_waits_for_nothing() {
    let definition = with_event(r#"<bpmn:userTask id="A"/>"#, "", "");
    let state = start(&definition, "").state;
    let outcome = run(&definition, state, Command::Cancel).expect("it ends");
    assert!(outcome.end.is_some());
    // The event has never fired.
    let canceled = |event: &&HistoryEvent| matches!(event, HistoryEvent::ElementCanceled { .. });
    assert_eq!(outcome.history.iter().filter(canceled).count(), 1);
}

/// A name counts for the row that it is written to, and an event is a path that waits.
#[test]
fn what_waits_for_a_message_counts_towards_the_limits() {
    let definition = with_event(r#"<bpmn:userTask id="A"/>"#, "", "");
    let limits = CommandLimits {
        max_waiting: 1,
        ..CommandLimits::default()
    };
    let begin = Command::Start(Start::default());
    let state = InstanceState::new(INSTANCE);
    let error = run_with(&definition, state, begin, &limits).unwrap_err();
    assert!(
        matches!(error.cause, Cause::TooManyWaiting { max: 1 }),
        "{error}"
    );
}

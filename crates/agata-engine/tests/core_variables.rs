//! Variable scopes, input and output parameters, and the initiator (ENG-13,
//! VAR-2; ADR-0036, ADR-0048, ADR-0058, ADR-0059).

mod common;

use std::collections::HashMap;

use agata_engine::core::{
    Cause, Changes, Command, CommandLimits, Definition, Direction, ExecutionError, HistoryEvent,
    InstanceState, MappingError, Outcome, Start,
};
use agata_engine::expr::{ExprError, ExprOptions};
use agata_engine::variable::{Variable, VariableError, VariableValue};
use agata_feel::{LimitExceeded, WarningKind};
use common::{INSTANCE, definition, flows, parse, run_with, steps};

const S: &str = r#"<bpmn:startEvent id="S"/>"#;

/// An element with parameters. Each is `name: value`, an output with `>` before
/// it; the value is text or one nested element.
fn with_io(kind: &str, id: &str, parameters: &[&str]) -> String {
    let parameters: String = parameters
        .iter()
        .map(|parameter| {
            let (tag, parameter) = match parameter.strip_prefix('>') {
                Some(output) => ("outputParameter", output),
                None => ("inputParameter", *parameter),
            };
            let (name, value) = parameter.split_once(": ").expect("a name and a value");
            format!(r#"<camunda:{tag} name="{name}">{value}</camunda:{tag}>"#)
        })
        .collect();
    format!(
        r#"<bpmn:{kind} id="{id}"><bpmn:extensionElements><camunda:inputOutput>{parameters}</camunda:inputOutput></bpmn:extensionElements></bpmn:{kind}>"#
    )
}

fn task(id: &str, parameters: &[&str]) -> String {
    with_io("task", id, parameters)
}

fn feel(value: VariableValue) -> Variable {
    Variable::new(value, &agata_feel::Limits::default()).expect("a valid value")
}

fn text(text: &str) -> VariableValue {
    VariableValue::String(text.into())
}

/// The variables `n` = 5 and `word` = "secret" of the process.
fn start() -> Start {
    Start {
        variables: [
            ("n".to_owned(), feel(VariableValue::Integer(5))),
            ("word".to_owned(), feel(text("secret"))),
        ]
        .into(),
        ..Start::default()
    }
}

fn run_start(
    definition: &Definition,
    start: Start,
    limits: &CommandLimits,
) -> Result<Outcome, ExecutionError> {
    let state = InstanceState::new(INSTANCE);
    run_with(definition, state, Command::Start(start), limits)
}

fn run(body: &str) -> Result<Outcome, ExecutionError> {
    run_start(&definition(body), start(), &CommandLimits::default())
}

fn show(value: &VariableValue) -> String {
    use VariableValue as V;
    match value {
        V::Null => "null".into(),
        V::Bool(value) => value.to_string(),
        V::Integer(value) => value.to_string(),
        V::String(text) => format!("'{text}'"),
        V::Date(text) => text.clone(),
        V::List(items) => {
            let items: Vec<_> = items.iter().map(show).collect();
            format!("[{}]", items.join(","))
        }
        V::Object(entries) => {
            let entries: Vec<_> = entries
                .iter()
                .map(|(key, value)| format!("{key}:{}", show(value)))
                .collect();
            format!("{{{}}}", entries.join(","))
        }
        other => format!("{other:?}"),
    }
}

/// Every variable that was set, after those of the start: `name=value` in the
/// process instance, `A.name=value` in the scope of element `A`.
fn sets_of(definition: &Definition, outcome: &Outcome) -> String {
    let mut elements = HashMap::new();
    let mut sets = Vec::new();
    for event in &outcome.history {
        match event {
            HistoryEvent::ElementStarted { id, element, .. } => {
                elements.insert(*id, &definition.process().element(*element).id);
            }
            HistoryEvent::VariableSet { scope, name, value } if !elements.is_empty() => {
                let scope = match elements.get(scope) {
                    Some(element) => format!("{element}."),
                    None => {
                        assert_eq!(*scope, INSTANCE);
                        String::new()
                    }
                };
                sets.push(format!("{scope}{name}={}", show(value.stored())));
            }
            _ => {}
        }
    }
    sets.join(" ")
}

fn sets(body: &str) -> String {
    let definition = definition(body);
    let outcome =
        run_start(&definition, start(), &CommandLimits::default()).expect("the process runs");
    // Every scope came and went, and so did the instance.
    assert_eq!(outcome.changes, Changes::default());
    assert_eq!(outcome.state, InstanceState::new(INSTANCE));
    sets_of(&definition, &outcome)
}

/// `S`, then the elements `A`, `B`, … in a row.
fn chain(elements: &[String]) -> String {
    let ids: Vec<_> = ('A'..='Z').take(elements.len()).collect();
    let mut pairs = "S>A".to_owned();
    for pair in ids.windows(2) {
        pairs += &format!(" {}>{}", pair[0], pair[1]);
    }
    format!("{S}{}{}", elements.concat(), flows(&pairs))
}

/// ADR-0058 points 1, 2 and 6.
#[test]
fn inputs_stay_inside_and_outputs_go_out() {
    let a = task("A", &["local: ${n + 1}", ">out: ${local + 1}"]);
    let b = task("B", &["seen: = [n, local, out]"]);
    let definition = definition(&chain(&[a, b]));
    let outcome =
        run_start(&definition, start(), &CommandLimits::default()).expect("the process runs");
    assert_eq!(
        sets_of(&definition, &outcome),
        "A.local=6 out=7 B.seen=[5,null,7]"
    );
    assert_eq!(
        steps(&definition, &outcome),
        "start n= word= +S -S +A local= out= -A +B ?seen seen= -B end"
    );
}

/// ADR-0058 point 2: also if an earlier variable of the process has the name.
#[test]
fn an_input_does_not_see_the_inputs_before_it() {
    let a = task(
        "A",
        &["n: = n + 1", "copy: = n", ">n2: = n", ">copy2: = copy"],
    );
    assert_eq!(sets(&chain(&[a])), "A.n=6 A.copy=5 n2=6 copy2=5");
}

/// ADR-0058 points 3 and 6: an output is set from the outer scope on, so an
/// input of the same name does not catch it.
#[test]
fn an_output_changes_the_variable_of_the_process() {
    let a = task("A", &["n: 1", ">n: = n + \"0\"", ">m: = n"]);
    let b = task("B", &[">seen: = [n, m]"]);
    // The output `m` still sees the input `n`.
    assert_eq!(
        sets(&chain(&[a, b])),
        "A.n='1' n='10' m='1' seen=['10','1']"
    );
}

/// ADR-0058 point 6: one after the other, so an output sees those before it.
#[test]
fn an_output_sees_the_outputs_before_it() {
    let a = task("A", &[">n: = n + 1", ">m: = n + 1", ">m: = m + 1"]);
    assert_eq!(sets(&chain(&[a])), "n=6 m=7 m=8");
}

#[test]
fn an_input_with_null_hides_the_variable_of_the_process() {
    let a = task("A", &["n: ", ">seen: = n = null"]);
    let b = task("B", &[">after: = n"]);
    assert_eq!(sets(&chain(&[a, b])), "A.n=null seen=true after=5");
}

#[test]
fn throw_and_end_events_have_parameters_too() {
    let a = with_io("intermediateThrowEvent", "A", &["x: = n", ">y: = x + 1"]);
    let b = with_io("endEvent", "B", &["z: = y"]);
    assert_eq!(sets(&chain(&[a, b])), "A.x=5 y=6 B.z=6");
}

/// ADR-0058 point 5: the conditions of an activity see its inputs and the value
/// before its outputs, a gateway after it the new one.
#[test]
fn conditions_run_before_the_outputs() {
    let flow = |id: &str, from: &str, to: &str, condition: &str| {
        format!(
            r#"<bpmn:sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}"><bpmn:conditionExpression>{condition}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
        )
    };
    let body = [
        S.to_owned(),
        task("A", &["local: yes", ">n: = n + 1"]),
        r#"<bpmn:exclusiveGateway id="G"/><bpmn:task id="Wrong"/><bpmn:task id="Old"/><bpmn:task id="New"/>"#.into(),
        flows("S>A"),
        flow("a", "A", "Wrong", "= n = 6"),
        flow("b", "A", "G", "= n = 5 and local = \"yes\""),
        flow("c", "G", "Old", "= n = 5"),
        flow("d", "G", "New", "= n = 6"),
    ]
    .concat();
    let definition = definition(&body);
    let outcome =
        run_start(&definition, start(), &CommandLimits::default()).expect("the process runs");
    assert_eq!(
        steps(&definition, &outcome),
        "start n= word= +S -S +A local= n= -A +G -G +New -New end"
    );
}

/// The scope is gone: a condition of the next element does not know the input.
#[test]
fn inputs_are_gone_after_the_activity() {
    let body = [
        S.to_owned(),
        task("A", &["local: 1"]),
        r#"<bpmn:task id="B"/><bpmn:task id="C"/>"#.into(),
        flows("S>A A>B"),
        r#"<bpmn:sequenceFlow id="c" sourceRef="B" targetRef="C"><bpmn:conditionExpression>= local = "1"</bpmn:conditionExpression></bpmn:sequenceFlow>"#.into(),
    ]
    .concat();
    let error = run(&body).expect_err("`local` is unknown");
    assert_eq!(error.element.as_deref(), Some("B"));
    assert!(matches!(error.cause, Cause::Condition { .. }), "{error}");
}

/// Every pass has a scope of its own.
#[test]
fn a_loop_starts_with_a_new_scope() {
    let body = [
        S.to_owned(),
        task("A", &["i: = if n &lt; 7 then n else null", ">n: = n + 1"]),
        r#"<bpmn:exclusiveGateway id="G" default="end"/><bpmn:task id="B"/>"#.into(),
        flows("S>A A>G"),
        r#"<bpmn:sequenceFlow id="end" sourceRef="G" targetRef="B"/><bpmn:sequenceFlow id="again" sourceRef="G" targetRef="A"><bpmn:conditionExpression>= n &lt; 8</bpmn:conditionExpression></bpmn:sequenceFlow>"#.into(),
    ]
    .concat();
    assert_eq!(sets(&body), "A.i=5 n=6 A.i=6 n=7 A.i=null n=8");
}

const NESTED: &str = r#"x: <camunda:list>
<camunda:value>= n</camunda:value><camunda:value/><camunda:value>n</camunda:value>
<camunda:map><camunda:entry key="z">= @"2026-01-15"</camunda:entry><camunda:entry key="k-${n}"><camunda:list/></camunda:entry></camunda:map>
</camunda:list>"#;

/// Every entry keeps its type, and the entries their order (ADR-0048).
#[test]
fn lists_and_maps_are_built_from_their_parts() {
    let a = task("A", &[NESTED, ">day: = x[4].z.year", ">e: <camunda:map/>"]);
    assert_eq!(
        sets(&chain(&[a])),
        "A.x=[5,null,'n',{z:2026-01-15,k-5:[]}] day=2026 e={}"
    );
}

fn initiator(user: Option<&str>, variables: &[(&str, VariableValue)]) -> Vec<String> {
    let definition = definition(r#"<bpmn:startEvent id="S" camunda:initiator="who"/>"#);
    let start = Start {
        start_user: user.map(Into::into),
        variables: variables
            .iter()
            .map(|(name, value)| ((*name).to_owned(), feel(value.clone())))
            .collect(),
        ..Start::default()
    };
    let outcome =
        run_start(&definition, start, &CommandLimits::default()).expect("the process runs");
    assert_eq!(outcome.changes, Changes::default());
    outcome
        .history
        .iter()
        .filter_map(|event| match event {
            HistoryEvent::VariableSet { scope, name, value } => {
                assert_eq!(*scope, INSTANCE);
                Some(format!("{name}={}", show(value.stored())))
            }
            _ => None,
        })
        .collect()
}

/// As in Camunda 7.24.0 (`ExecutionEntity.initialize`).
#[test]
fn the_initiator_is_set_before_the_start_variables() {
    assert_eq!(initiator(Some("mary"), &[]), ["who='mary'"]);
    assert_eq!(
        initiator(Some("mary"), &[("a", text("1")), ("who", text("bob"))]),
        ["who='mary'", "a='1'", "who='bob'"]
    );
    // Without a user, the variable exists.
    assert_eq!(initiator(None, &[]), ["who=null"]);
}

/// The error of a parameter `p` of element `A`.
fn mapping_error(definition: &Definition, start: Start) -> (Direction, MappingError, String) {
    let error =
        run_start(definition, start, &CommandLimits::default()).expect_err("the parameter fails");
    assert_eq!(error.element.as_deref(), Some("A"));
    let message = error.to_string();
    match error.cause {
        Cause::Mapping {
            direction,
            parameter,
            error,
        } => {
            assert_eq!(parameter, "p");
            (direction, error, message)
        }
        other => panic!("{other}"),
    }
}

fn fails(parameters: &[&str]) -> (Direction, MappingError, String) {
    mapping_error(&definition(&chain(&[task("A", parameters)])), start())
}

/// The message names the element and the parameter, but no values.
#[test]
fn a_parameter_that_fails_ends_the_command() {
    let (direction, error, message) = fails(&["a: 1", "p: ${typo}", ">b: 2"]);
    assert_eq!(direction, Direction::Input);
    assert!(matches!(
        error,
        MappingError::Expression(ExprError::UnknownVariable(_))
    ));
    assert_eq!(
        message,
        "element 'A': the input parameter 'p' cannot be set: the expression reads a variable that does not exist"
    );

    let (direction, error, message) = fails(&["a: 1", ">word: 2", ">p: = [1..2]"]);
    assert_eq!(direction, Direction::Output);
    assert!(matches!(
        error,
        MappingError::Variable(VariableError::UnsupportedType("range"))
    ));
    assert_eq!(
        message,
        "element 'A': the output parameter 'p' cannot be set: a range cannot be stored in a variable"
    );

    // Two keys that only turn out to be the same.
    let (_, error, message) = fails(&[
        r#"p: <camunda:map><camunda:entry key="secret">1</camunda:entry><camunda:entry key="${word}">2</camunda:entry></camunda:map>"#,
    ]);
    assert!(matches!(error, MappingError::MapKey(_)));
    assert_eq!(
        message,
        "element 'A': the input parameter 'p' cannot be set: entry 2 of the map: the map has the same key twice"
    );
}

/// ADR-0036 point 4 and ADR-0060 point 4.
#[test]
fn an_unknown_variable_gives_null_and_a_warning_in_the_history() {
    let map = r#"m: <camunda:map><camunda:entry key="= if typo = 1 then &quot;a&quot; else &quot;b&quot;">= other</camunda:entry></camunda:map>"#;
    let body = chain(&[task("A", &[map, ">p: = [typo]"])]);
    let definition = definition(&body);
    let outcome =
        run_start(&definition, start(), &CommandLimits::default()).expect("the process runs");
    assert_eq!(sets_of(&definition, &outcome), "A.m={b:null} p=[null]");
    assert_eq!(
        steps(&definition, &outcome),
        "start n= word= +S -S +A ?m ?m m= ?p p= -A end"
    );
    let mut seen = Vec::new();
    for event in &outcome.history {
        if let HistoryEvent::MappingWarnings {
            direction,
            expression,
            warnings,
            ..
        } = event
        {
            assert_eq!(warnings[0].kind, WarningKind::UnknownVariable);
            let source = expression.map(|id| definition.process().expression(id).source.as_str());
            seen.push((*direction, source));
        }
    }
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0], (Direction::Input, None));
    assert_eq!(seen[1].0, Direction::Input);
    assert!(seen[1].1.is_some_and(|source| source.contains("other")));
    assert_eq!(seen[2].0, Direction::Output);
    assert!(seen[2].1.is_some_and(|source| source.contains("typo")));
}

const MIB: usize = 1024 * 1024;

fn large(bytes: usize) -> Start {
    Start {
        variables: [("x".to_owned(), feel(text(&"x".repeat(bytes))))].into(),
        ..Start::default()
    }
}

/// `A` with `parameters`, again and again.
fn endless(parameters: &[&str]) -> Definition {
    definition(&format!("{S}{}{}", task("A", parameters), flows("S>A A>A")))
}

/// The error of an endless loop, and how often `A` was entered at least.
fn loop_error(definition: &Definition, start: &Start, limits: &CommandLimits) -> (Cause, usize) {
    let run = |max_elements| {
        let limits = CommandLimits {
            max_elements,
            ..limits.clone()
        };
        run_start(definition, start.clone(), &limits).expect_err("an endless loop")
    };
    let error = run(limits.max_elements);
    assert_eq!(error.element.as_deref(), Some("A"));
    // The most elements for which their number is the limit.
    let (mut few, mut many) = (0, limits.max_elements);
    while few + 1 < many {
        let middle = usize::midpoint(few, many);
        match run(middle).cause {
            Cause::TooManyElements { .. } => few = middle,
            _ => many = middle,
        }
    }
    (error.cause, few - 1)
}

/// NFR-15, ADR-0059: a copy counts for its row and for the history.
#[test]
fn a_loop_that_copies_a_large_variable_ends_at_the_limit() {
    let limits = CommandLimits::default();
    let max = 64 * MIB;
    for parameters in [
        &["copy: = x"][..],
        &["copy: ${x}"],
        &[">x: = x"],
        &["copy: <camunda:list><camunda:value>= x</camunda:value></camunda:list>"],
    ] {
        let (cause, passes) = loop_error(&endless(parameters), &large(MIB), &limits);
        assert!(matches!(cause, Cause::TooMuchWritten { max: m } if m == max));
        // The start variable is the first of 32 values.
        assert_eq!(passes, 30, "{parameters:?}");
    }
}

/// A literal takes no steps of FEEL, but it counts as written.
#[test]
fn a_loop_with_a_literal_ends_at_the_limit() {
    let literal = "y".repeat(1000);
    let limits = CommandLimits {
        max_written: 4 * MIB,
        ..CommandLimits::default()
    };
    for (parameter, times) in [
        (format!(">copy: {literal}"), 1),
        (
            format!(
                "copy: <camunda:map><camunda:entry key=\"a\">{literal}</camunda:entry><camunda:entry key=\"b\">{literal}</camunda:entry></camunda:map>"
            ),
            2,
        ),
    ] {
        let definition = endless(&[&parameter]);
        let (cause, passes) = loop_error(&definition, &Start::default(), &limits);
        assert!(matches!(cause, Cause::TooMuchWritten { .. }), "{cause}");
        let most = 4 * MIB / (2 * times * literal.len());
        // The rest is for names, keys and the steps of the history.
        assert!(
            (most * 8 / 10..most).contains(&passes),
            "{passes} of {most}"
        );
    }
}

/// Exactly: the start and its event, two events for each element, and for the
/// parameter its row and its event.
#[test]
fn a_parameter_counts_its_name_and_its_value() {
    let body = chain(&[task("A", &["name: = x"])]);
    let definition = definition(&body);
    let fits = |max_written| {
        let limits = CommandLimits {
            max_written,
            ..CommandLimits::default()
        };
        run_start(&definition, large(1000), &limits).is_ok()
    };
    // 16 bytes for each value; the instance ends with an event, too.
    let bytes = 7 * 64 + 2 * (1 + 16 + 1000) + 2 * (4 + 16 + 1000);
    assert!(fits(bytes));
    assert!(!fits(bytes - 1));
}

/// All parts share the room of one variable, and each takes its own before the
/// next one is evaluated: the unknown variable at the end is never reached.
#[test]
fn a_list_of_many_large_parts_ends_early() {
    let item = "<camunda:value>= x</camunda:value>".repeat(10);
    let end = "<camunda:value>${typo}</camunda:value>";
    let list = format!("p: <camunda:list>{item}{end}</camunda:list>");
    let nested = format!(
        r#"p: <camunda:map><camunda:entry key="a"><camunda:list>{item}</camunda:list></camunda:entry><camunda:entry key="b">{end}</camunda:entry></camunda:map>"#
    )
    .replace("<camunda:value>${typo}</camunda:value></camunda:entry>", "${typo}</camunda:entry>");
    for parameter in [list, nested] {
        let definition = definition(&chain(&[task("A", &[&parameter])]));
        let (_, error, _) = mapping_error(&definition, large(2 * MIB));
        assert!(
            matches!(error, MappingError::Variable(VariableError::TooLarge { max }) if max == 16 * MIB),
            "{error}"
        );
    }
}

#[test]
fn lists_and_maps_count_towards_the_depth() {
    let mut options = ExprOptions::default();
    options.limits.max_value_depth = 2;
    let run = |value: &str| {
        let body = chain(&[task("A", &[&format!("p: {value}")])]);
        let (definition, _) = Definition::new(parse(&body), &options).expect("a definition");
        run_start(&definition, start(), &CommandLimits::default())
    };
    let list = |inside: &str| format!("<camunda:list>{inside}</camunda:list>");
    let expression = |source: &str| list(&format!("<camunda:value>{source}</camunda:value>"));
    let map =
        r#"<camunda:map><camunda:entry key="a"><camunda:list/></camunda:entry></camunda:map>"#;
    assert!(run(&expression("= [1]")).is_ok());
    assert!(run(map).is_ok());
    for deep in [expression("= [[1]]"), list(map), list(&expression("= [1]"))] {
        let error = run(&deep).expect_err("too deep");
        assert!(
            matches!(
                error.cause,
                Cause::Mapping {
                    error: MappingError::Variable(VariableError::Limit(LimitExceeded::ValueDepth)),
                    ..
                }
            ),
            "{error}"
        );
    }
}

/// Warnings are kept, so they count, too.
#[test]
fn a_loop_with_warnings_ends_at_the_limit() {
    let limits = CommandLimits {
        max_written: 2 * MIB,
        ..CommandLimits::default()
    };
    let many = "= [a, b, c, d, e, f, g, h, i, j]";
    let (cause, warned) = loop_error(
        &endless(&[&format!("p: {many}")]),
        &Start::default(),
        &limits,
    );
    assert!(matches!(cause, Cause::TooMuchWritten { .. }), "{cause}");
    // 10 warnings of 64 bytes and more, two events, and the variable.
    assert!(warned < 2 * MIB / (12 * 64), "{warned}");
}

/// The steps of all parameters share the budget of the command.
#[test]
fn a_loop_with_expressions_ends_at_the_budget() {
    let options = ExprOptions {
        max_command_steps: 100_000,
        ..ExprOptions::default()
    };
    let parameter = "p: = count(for i in 1..1000 return i)";
    let body = format!("{S}{}{}", task("A", &[parameter]), flows("S>A A>A"));
    let (definition, _) = Definition::new(parse(&body), &options).expect("a definition");
    let cause = run_start(&definition, Start::default(), &CommandLimits::default())
        .expect_err("an endless loop")
        .cause;
    assert!(
        matches!(
            cause,
            Cause::Mapping {
                error: MappingError::Expression(ExprError::Limit(LimitExceeded::Budget)),
                ..
            }
        ),
        "{cause}"
    );
}

fn run_written(definition: &Definition, start: Start, max_written: usize) -> Result<(), Cause> {
    let limits = CommandLimits {
        max_written,
        ..CommandLimits::default()
    };
    run_start(definition, start, &limits)
        .map(|_| ())
        .map_err(|error| error.cause)
}

/// ADR-0059: every value and every key counts at least 64 bytes, for the limit
/// of the command only.
#[test]
fn small_values_and_keys_count_at_least_64_bytes() {
    let list = VariableValue::List(vec![VariableValue::Null; 100]);
    let object = VariableValue::Object(vec![("k".into(), text("v")), ("l".repeat(100), list)]);
    // The object, `k` and its text, the long key with 16 bytes, and the list.
    let value = 64 + 64 + 64 + 116 + 64 + 100 * 64;
    let start = Start {
        variables: [("x".to_owned(), feel(object))].into(),
        ..Start::default()
    };
    let only_start = definition(S);
    let bytes = 5 * 64 + 2 * (1 + value);
    assert!(run_written(&only_start, start.clone(), bytes).is_ok());
    assert!(run_written(&only_start, start.clone(), bytes - 1).is_err());

    // The same for a copy, which has two more events.
    let copy = definition(&chain(&[task("A", &["name: = x"])]));
    let bytes = bytes + 2 * 64 + 2 * (4 + value);
    assert!(run_written(&copy, start.clone(), bytes).is_ok());
    assert!(run_written(&copy, start, bytes - 1).is_err());
}

/// What is left for the command also limits a value while it is built: the
/// mistake at its end is never reached.
#[test]
fn a_value_ends_at_the_limit_of_the_command_before_it_is_complete() {
    let item = "<camunda:value>= x</camunda:value>".repeat(10);
    for parameter in [
        "p: = [x, x, x, x, x, x, x, x, x, x, [1..2]]".to_owned(),
        format!("p: <camunda:list>{item}<camunda:value>${{typo}}</camunda:value></camunda:list>"),
        format!(
            r#"p: <camunda:map><camunda:entry key="a"><camunda:list>{item}</camunda:list></camunda:entry><camunda:entry key="b">${{typo}}</camunda:entry></camunda:map>"#
        ),
    ] {
        let definition = definition(&chain(&[task("A", &[&parameter])]));
        // Room for the variable `x` and for less than ten copies.
        let cause = run_written(&definition, large(10_000), 200_000).expect_err("too much");
        assert!(
            matches!(cause, Cause::TooMuchWritten { max: 200_000 }),
            "{cause}"
        );
        // With enough room, the mistake shows.
        let cause = run_written(&definition, large(10_000), MIB).expect_err("a mistake");
        assert!(matches!(cause, Cause::Mapping { .. }), "{cause}");
    }
}

/// All keys of a map take their room before its first value is evaluated.
#[test]
fn the_keys_of_a_map_count_before_its_values() {
    let entry = |key: &str| {
        format!(
            r#"<camunda:entry key="{}">${{typo}}</camunda:entry>"#,
            key.repeat(900)
        )
    };
    let map = format!("p: <camunda:map>{}{}</camunda:map>", entry("a"), entry("b"));
    let body = chain(&[task("A", &[&map])]);
    let cause = run_written(&definition(&body), Start::default(), 3000).expect_err("too much");
    assert!(matches!(cause, Cause::TooMuchWritten { .. }), "{cause}");

    // The keys alone fit the size of a variable, but not with 16 bytes each.
    let options = ExprOptions {
        max_variable_size: 1820,
        ..ExprOptions::default()
    };
    let (definition, _) = Definition::new(parse(&body), &options).expect("a definition");
    let (_, error, _) = mapping_error(&definition, Start::default());
    assert!(
        matches!(
            error,
            MappingError::Variable(VariableError::TooLarge { max: 1820 })
        ),
        "{error}"
    );
}

/// The bytes of the warnings of every parameter, one entry for each event.
fn warning_bytes(outcome: &Outcome) -> Vec<usize> {
    let bytes = |event: &HistoryEvent| match event {
        HistoryEvent::MappingWarnings {
            parameter,
            warnings,
            ..
        } => {
            let texts = warnings.iter().map(|w| 64 + w.message.len());
            Some(parameter.len() + texts.sum::<usize>())
        }
        _ => None,
    };
    outcome.history.iter().filter_map(bytes).collect()
}

/// The value counts twice and its warnings once: the half of a byte is not
/// rounded up for each of them.
#[test]
fn many_warnings_are_not_rounded_up_one_by_one() {
    let items = 400;
    let list = |name: &str| {
        let item = format!("<camunda:value>= {name}</camunda:value>");
        let list = format!("p: <camunda:list>{}</camunda:list>", item.repeat(items));
        definition(&chain(&[task("A", &[&list])]))
    };
    // One of the names leads to an odd number of bytes.
    let (definition, warnings) = ["a", "ab"]
        .into_iter()
        .map(|name| {
            let definition = list(name);
            let outcome = run_start(&definition, Start::default(), &CommandLimits::default())
                .expect("it runs");
            let warnings = warning_bytes(&outcome);
            (definition, warnings)
        })
        .find(|(_, warnings)| warnings.iter().all(|bytes| bytes % 2 == 1))
        .expect("an odd number");
    assert_eq!(warnings.len(), items);
    // The row and the events of the instance, two elements, and the value.
    let bytes = 7 * 64 + warnings.iter().sum::<usize>() + 2 * (1 + 64 + items * 64);
    assert!(run_written(&definition, Start::default(), bytes).is_ok());
    assert!(run_written(&definition, Start::default(), bytes - 1).is_err());
}

/// The warnings leave less room for the parts after them, so the mistake at the
/// end is not reached.
#[test]
fn warnings_take_the_room_of_the_value() {
    let warned = "<camunda:value>= [a, b, c, d, e, f, g, h, i, j]</camunda:value>".repeat(20);
    let list = format!(
        "p: <camunda:list>{warned}<camunda:value>= x</camunda:value><camunda:value>${{typo}}</camunda:value></camunda:list>"
    );
    let definition = definition(&chain(&[task("A", &[&list])]));
    // The variable `x` takes 20,000 bytes, the warnings about as many, and a copy
    // of `x` would take 20,000 again.
    let cause = run_written(&definition, large(10_000), 70_000).expect_err("too much");
    assert!(matches!(cause, Cause::TooMuchWritten { .. }), "{cause}");
    let cause = run_written(&definition, large(10_000), MIB).expect_err("a mistake");
    assert!(matches!(cause, Cause::Mapping { .. }), "{cause}");
}

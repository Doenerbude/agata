//! Exclusive gateways, conditional flows and default flows (ENG-4, ENG-12;
//! ADR-0036, ADR-0053, ADR-0058 point 5, ADR-0059, ADR-0060).

mod common;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, ExecutionError, HistoryEvent, InstanceState,
    Outcome, Start,
};
use agata_engine::expr::{ExprError, ExprOptions};
use agata_engine::variable::{Variable, VariableValue};
use agata_feel::{LimitExceeded, WarningKind};
use agata_model::model::FlowIdx;
use common::{INSTANCE, definition, parse, run_with, steps};

/// `S`, then `x`, then end events `A`, `B`, … for `ways`: each is the condition
/// of a flow `to_A`, `to_B`, …; an empty one is no condition.
fn split(x: &str, ways: &[&str]) -> String {
    let mut body = format!(
        r#"<bpmn:startEvent id="S"/>{x}<bpmn:sequenceFlow id="in" sourceRef="S" targetRef="X"/>"#
    );
    for (name, condition) in ('A'..='Z').zip(ways) {
        body += &format!(r#"<bpmn:endEvent id="{name}"/>"#);
        body += &flow(&format!("to_{name}"), "X", &name.to_string(), condition);
    }
    body
}

fn flow(id: &str, from: &str, to: &str, condition: &str) -> String {
    let condition = if condition.is_empty() {
        String::new()
    } else {
        format!("<bpmn:conditionExpression><![CDATA[{condition}]]></bpmn:conditionExpression>")
    };
    format!(
        r#"<bpmn:sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}">{condition}</bpmn:sequenceFlow>"#
    )
}

const GATEWAY: &str = r#"<bpmn:exclusiveGateway id="X"/>"#;
const TASK: &str = r#"<bpmn:task id="X"/>"#;

/// `element` with the default flow to `to`.
fn with_default(element: &str, to: &str) -> String {
    element.replace("/>", &format!(r#" default="to_{to}"/>"#))
}

/// Runs with the variables `n` = 5, `none` = null, `word` = "secret" and
/// `order` = {"total": 1}.
fn run(definition: &Definition) -> Result<Outcome, ExecutionError> {
    run_limited(definition, &CommandLimits::default())
}

fn run_limited(definition: &Definition, limits: &CommandLimits) -> Result<Outcome, ExecutionError> {
    let feel = agata_feel::Limits::default();
    let order = vec![("total".to_owned(), VariableValue::Integer(1))];
    let variables = [
        ("n", VariableValue::Integer(5)),
        ("none", VariableValue::Null),
        ("word", VariableValue::String("secret".into())),
        ("order", VariableValue::Object(order)),
    ]
    .into_iter()
    .map(|(name, value)| {
        let value = Variable::new(value, &feel).expect("a valid value");
        (name.to_owned(), value)
    })
    .collect();
    let start = Start {
        variables,
        ..Start::default()
    };
    let state = InstanceState::new(INSTANCE);
    run_with(definition, state, Command::Start(start), limits)
}

/// The end events that were reached, in order.
fn ends(body: &str) -> String {
    let definition = definition(body);
    let outcome = run(&definition).expect("it runs");
    let steps = steps(&definition, &outcome);
    let (_, after) = steps.split_once("-X").expect("`X` was left");
    after
        .split(' ')
        .filter_map(|step| step.strip_prefix('+'))
        .collect::<Vec<_>>()
        .join(" ")
}

fn fails(body: &str) -> ExecutionError {
    let error = run(&definition(body)).expect_err("no way out");
    assert_eq!(error.element.as_deref(), Some("X"));
    error
}

/// ENG-4: `n` is 5, so both conditions are true, and the order decides.
#[test]
fn an_exclusive_gateway_takes_the_first_match_in_document_order() {
    assert_eq!(
        ends(&split(GATEWAY, &["= n > 9", "= n > 1", "= n > 2"])),
        "B"
    );
    assert_eq!(ends(&split(GATEWAY, &["= n > 2", "= n > 1"])), "A");
    assert_eq!(ends(&split(GATEWAY, &["${n > 9}", "${n > 1}"])), "B");
    // Without a default flow, one without a condition matches where it stands.
    assert_eq!(ends(&split(GATEWAY, &["= n > 9", "", "= n > 1"])), "B");
    assert_eq!(ends(&split(GATEWAY, &["= n > 1", ""])), "A");
}

/// As in Camunda 7: a mistake behind the first match does not show.
#[test]
fn an_exclusive_gateway_stops_at_the_first_match() {
    assert_eq!(ends(&split(GATEWAY, &["= n > 1", "= typo > 1"])), "A");
}

#[test]
fn an_exclusive_gateway_takes_the_default_flow_last() {
    let gateway = with_default(GATEWAY, "A");
    assert_eq!(ends(&split(&gateway, &["", "= n > 9", "= n > 1"])), "C");
    assert_eq!(ends(&split(&gateway, &["", "= n > 9", "= n > 10"])), "A");
}

#[test]
fn an_exclusive_gateway_with_one_flow_takes_it() {
    assert_eq!(ends(&split(GATEWAY, &[""])), "A");
    assert_eq!(ends(&split(&with_default(GATEWAY, "A"), &[""])), "A");
}

/// Every path that arrives goes on at once.
#[test]
fn an_exclusive_gateway_joins_without_waiting() {
    let body = format!(
        r#"<bpmn:startEvent id="S"/>{GATEWAY}{}{}<bpmn:task id="T"/><bpmn:endEvent id="E"/>{}{}"#,
        flow("a", "S", "X", ""),
        flow("b", "S", "X", ""),
        flow("c", "X", "T", ""),
        flow("d", "T", "E", ""),
    );
    let definition = definition(&body);
    let outcome = run(&definition).expect("it runs");
    let steps = steps(&definition, &outcome);
    assert_eq!(steps.matches("+X -X +T -T +E -E").count(), 2, "{steps}");
}

#[test]
fn an_activity_takes_every_flow_that_matches() {
    let ways = ["= n > 1", "= n > 9", "", "${n > 2}"];
    assert_eq!(ends(&split(TASK, &ways)), "A C D");
    assert_eq!(ends(&split(TASK, &["= n > 1", "= n > 2"])), "A B");
}

/// The default flow has no condition, but it is not one of the matches.
#[test]
fn an_activity_takes_the_default_flow_only_if_nothing_matches() {
    let task = with_default(TASK, "B");
    assert_eq!(ends(&split(&task, &["= n > 1", "", "= n > 2"])), "A C");
    assert_eq!(ends(&split(&task, &["= n > 1", "", "= n > 9"])), "A");
    assert_eq!(ends(&split(&task, &["= n > 9", "", ""])), "C");
    assert_eq!(ends(&split(&task, &["= n > 9", "", "= n > 9"])), "B");
    assert_eq!(ends(&split(&with_default(TASK, "A"), &[""])), "A");
}

/// The model drops the condition with a warning, so the typo does no harm.
#[test]
fn a_condition_on_the_default_flow_of_an_activity_is_ignored() {
    let task = with_default(TASK, "B");
    assert_eq!(ends(&split(&task, &["= n > 1", "= typo"])), "A");
    assert_eq!(ends(&split(&task, &["= n > 9", "= typo"])), "B");
}

/// As in Camunda 7, where only activities and gateways are special.
#[test]
fn events_have_conditional_flows_too() {
    let throw = r#"<bpmn:intermediateThrowEvent id="X"/>"#;
    assert_eq!(ends(&split(throw, &["= n > 9", "= n > 1"])), "B");

    let start = |condition| {
        format!(
            r#"<bpmn:startEvent id="X"/><bpmn:endEvent id="A"/><bpmn:endEvent id="B"/>{}{}"#,
            flow("to_A", "X", "A", condition),
            flow("to_B", "X", "B", "= n > 9"),
        )
    };
    assert_eq!(ends(&start("= n > 1")), "A");
    assert!(matches!(
        fails(&start("= n > 9")).cause,
        Cause::NoMatchingFlow
    ));
}

#[test]
fn no_match_without_a_default_flow_is_an_error() {
    for element in [GATEWAY, TASK] {
        let error = fails(&split(element, &["= n > 9", "= false"]));
        assert!(matches!(error.cause, Cause::NoMatchingFlow));
        assert_eq!(
            error.to_string(),
            "element 'X': no outgoing flow matches, and there is no default flow"
        );
    }
}

/// ADR-0036 point 3, ADR-0053, ADR-0060: neither the default flow nor another
/// one is taken, and the error says where and why, without a value.
#[test]
fn a_condition_without_an_answer_is_an_error() {
    type Check = fn(&ExprError) -> bool;
    let wrong_null: Check = |e| matches!(e, ExprError::WrongType { found: "null", .. });
    let wrong_text: Check = |e| {
        matches!(
            e,
            ExprError::WrongType {
                found: "string",
                ..
            }
        )
    };
    let unknown: Check = |e| matches!(e, ExprError::UnknownVariable(_));
    for (condition, check) in [
        ("= none", wrong_null),
        ("${none}", wrong_null),
        ("= n > \"5\"", wrong_null),
        ("= word", wrong_text),
        ("${word}", wrong_text),
        ("${n / 0 > 1}", |e| matches!(e, ExprError::Failed(_))),
        ("= count(for i in 1..100000000 return i) > 0", |e| {
            matches!(e, ExprError::Limit(LimitExceeded::ValueWeight))
        }),
        ("${bean.ok()}", |e| matches!(e, ExprError::NotTranslated)),
        ("= typo > 1", unknown),
        ("= not(typo = true)", unknown),
        ("${typo != 1}", unknown),
    ] {
        for element in [GATEWAY, TASK] {
            // `C` would match, and `A` is the default flow.
            let ways = ["", condition, "= true"];
            let error = fails(&split(&with_default(element, "A"), &ways));
            let Cause::Condition { flow, error: why } = &error.cause else {
                panic!("{condition}: {error}");
            };
            assert_eq!(flow, "to_B");
            assert!(check(why), "{condition}: {why:?}");
            assert_eq!(
                error.to_string(),
                format!("element 'X': the condition of the flow 'to_B' cannot be used: {why}")
            );
            assert!(!format!("{error} {error:?}").contains("secret"));
        }
    }
}

/// ADR-0058 point 5: all conditions come before the first step of a path.
#[test]
fn an_activity_checks_all_conditions_before_it_goes_on() {
    let error = fails(&split(TASK, &["= n > 1", "= typo > 1"]));
    assert!(matches!(error.cause, Cause::Condition { flow, .. } if flow == "to_B"));
}

/// ADR-0036: with `order.totl = 1`, a warning is the only sign of the mistake.
#[test]
fn the_warnings_of_conditions_are_in_the_history() {
    let definition = definition(&split(
        GATEWAY,
        &["= order.totl = 1", "= order.totl = null", "= true"],
    ));
    let outcome = run(&definition).expect("it runs");
    assert_eq!(
        steps(&definition, &outcome),
        "start n= none= order= word= +S -S +X ?to_A ?to_B -X +B -B end"
    );
    let gateway = outcome.history.iter().find_map(|event| match event {
        HistoryEvent::ElementStarted { id, element, .. } if element.0 == 1 => Some(*id),
        _ => None,
    });
    let found: Vec<_> = outcome
        .history
        .iter()
        .filter_map(|event| match event {
            HistoryEvent::ConditionWarnings { id, flow, warnings } => Some((id, flow, warnings)),
            _ => None,
        })
        .collect();
    assert_eq!(found.len(), 2);
    for ((id, flow, warnings), expected) in found.into_iter().zip([1, 2]) {
        assert_eq!(Some(*id), gateway);
        assert_eq!(*flow, FlowIdx(expected));
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].kind, WarningKind::UnknownKey);
    }
}

/// ADR-0059: warnings count, each with 64 bytes and its message.
#[test]
fn warnings_count_as_bytes_written() {
    let written = |condition| {
        let definition = definition(&split(GATEWAY, &[condition, "= true"]));
        let fits = |max_written| {
            let limits = CommandLimits {
                max_written,
                ..CommandLimits::default()
            };
            run_limited(&definition, &limits).is_ok()
        };
        (0..10_000).find(|max| fits(*max)).expect("a small process")
    };
    let message = "the context has no key `totl`";
    assert_eq!(
        written("= order.totl = 1") - written("= order.total = 9"),
        64 + message.len()
    );
    // Two in one condition; the messages are as long as `a` and `b`.
    let two = "the context has no key `a`".len() + "the context has no key `b`".len();
    assert_eq!(
        written("= [order.a, order.b] = []") - written("= [order.total, n] = []"),
        2 * 64 + two
    );
}

/// ADR-0059: all conditions of a command share one budget.
#[test]
fn a_loop_of_conditions_ends_at_the_budget() {
    let body = split(GATEWAY, &["= n > 9"])
        .replace(r#"<bpmn:endEvent id="A"/>"#, "")
        .replace(r#"targetRef="A""#, r#"targetRef="X""#)
        + r#"<bpmn:endEvent id="E"/>"#
        + &flow("on", "X", "X", "= n > 1");
    let options = ExprOptions {
        max_command_steps: 1_000,
        ..ExprOptions::default()
    };
    let (definition, _) = Definition::new(parse(&body), &options).expect("a valid process");
    let error = run(&definition).expect_err("a limit");
    assert!(matches!(
        error.cause,
        Cause::Condition {
            error: ExprError::Limit(LimitExceeded::Budget),
            ..
        }
    ));
}

/// NFR-15: the lists of chosen flows must not fill the memory.
#[test]
fn a_loop_that_chooses_many_flows_ends_at_the_limit() {
    let mut body = split(TASK, &["= n > 9"]);
    for i in 0..3_000 {
        body += &flow(&format!("again{i}"), "X", "X", "");
    }
    // `X` is entered four times. Without a limit for the lists, the loop would
    // go on until the bytes written are used up.
    let limits = CommandLimits {
        max_written: 64 * 1024,
        ..CommandLimits::default()
    };
    let error = run_limited(&definition(&body), &limits).expect_err("a limit");
    assert!(matches!(
        error.cause,
        Cause::TooManyElements { max: 10_000 }
    ));
}

/// The same with a gateway, which goes on with one flow each time.
#[test]
fn a_loop_through_a_gateway_ends_at_the_limit() {
    let gateway = with_default(GATEWAY, "A");
    let body = split(&gateway, &["", "= n > 9"]) + &flow("again", "X", "X", "= n > 1");
    let error = fails(&body);
    assert!(matches!(
        error.cause,
        Cause::TooManyElements { max: 10_000 }
    ));
}

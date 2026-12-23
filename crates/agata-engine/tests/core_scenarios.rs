//! Whole processes from start to end (NFR-10), and the time that a simple one
//! takes in memory (NFR-1).

mod common;

use std::collections::BTreeMap;
use std::time::Instant;

use agata_engine::core::{
    Command, CommandLimits, Ctx, Definition, DefinitionError, InstanceState, Kind, Outcome,
    RowChange, Start, execute,
};
use agata_engine::expr::ExprOptions;
use agata_engine::variable::{Variable, VariableValue};
use agata_engine::{SystemClock, id};
use agata_model::{ParseOptions, parse_bpmn};
use common::{INSTANCE, definition, flows, run, steps};

const ORDER: &str = include_str!("../../agata-model/tests/fixtures/camunda7/order-m1a.bpmn");
const DECISION: &str = r#"camunda:decisionRef="shipping-rules" camunda:decisionRefBinding="latest" camunda:mapDecisionResult="singleEntry" camunda:resultVariable="shipping""#;

fn load(xml: &str) -> Result<Definition, DefinitionError> {
    let mut parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("a valid model");
    let process = parsed.processes.remove(0);
    Definition::new(process, &ExprOptions::default()).map(|(definition, _)| definition)
}

/// The fixture with one difference: an external task chooses the shipping, as
/// the core cannot evaluate a DMN decision yet.
fn order() -> Definition {
    assert_eq!(ORDER.matches(DECISION).count(), 1);
    let external = r#"camunda:type="external" camunda:topic="choose-shipping""#;
    load(&ORDER.replace(DECISION, external)).expect("an executable process")
}

fn text(text: &str) -> VariableValue {
    VariableValue::String(text.into())
}

fn variables<const N: usize>(values: [(&str, VariableValue); N]) -> BTreeMap<String, Variable> {
    let variable = |value| Variable::new(value, &agata_feel::Limits::default());
    values
        .map(|(name, value)| (name.to_owned(), variable(value).expect("a valid value")))
        .into()
}

/// An order that waits for its review.
struct Order {
    definition: Definition,
    last: Outcome,
}

impl Order {
    fn start() -> Self {
        let definition = order();
        let start = Command::Start(Start {
            business_key: Some("order-1".into()),
            variables: variables([
                ("reviewer", text("alice")),
                ("dueDate", text("2026-01-20T12:00:00Z")),
                ("customerId", text("c-1")),
                ("fallback", text("invoice")),
            ]),
            start_user: None,
        });
        let last = run(&definition, InstanceState::new(INSTANCE), start).expect("it starts");
        Self { definition, last }
    }

    /// Goes on at `element` with the variables of whoever completes it, and
    /// returns the steps.
    fn go_on<const N: usize>(
        &mut self,
        element: &str,
        result: [(&str, VariableValue); N],
    ) -> String {
        let idx = self.definition.process().by_id[element];
        let mut waiting = self.last.state.elements.iter();
        let (id, row) = waiting.find(|(_, e)| e.element == idx).expect("it waits");
        let element_instance = *id;
        let variables = variables(result);
        let command = match row.kind {
            Kind::UserTask => Command::CompleteUserTask {
                element_instance,
                variables,
            },
            Kind::ExternalTask => Command::CompleteExternalTask {
                element_instance,
                variables,
                local_variables: BTreeMap::new(),
            },
            _ => Command::ContinueAsync { element_instance },
        };
        self.last = run(&self.definition, self.last.state.clone(), command).expect("it goes on");
        steps(&self.definition, &self.last)
    }

    fn review(&mut self, amount: i64, approved: bool) -> String {
        let order =
            VariableValue::Object(vec![("amount".to_owned(), VariableValue::Integer(amount))]);
        self.go_on(
            "Activity_Review",
            [
                ("amount", VariableValue::Integer(amount)),
                ("order", order),
                ("approved", VariableValue::Bool(approved)),
            ],
        )
    }

    /// The process variable `name`.
    fn variable(&self, name: &str) -> Option<&VariableValue> {
        let variable = self.last.state.variables.get(&(INSTANCE, name.to_owned()));
        variable.map(|variable| &**variable.stored())
    }

    fn assert_ended(&self) {
        assert!(self.last.state == InstanceState::new(INSTANCE));
        assert_eq!(self.last.changes.instance, Some(RowChange::Delete));
    }
}

#[test]
fn the_order_with_its_decision_is_refused() {
    let refused = load(ORDER).expect_err("a DMN decision");
    let element = "Activity_Shipping".into();
    assert_eq!(refused, DefinitionError::Decision { element });
}

#[test]
fn an_order_waits_for_its_review() {
    let order = Order::start();
    assert_eq!(
        steps(&order.definition, &order.last),
        "start customerId= dueDate= fallback= reviewer= +StartEvent_1 -StartEvent_1 +Activity_Review !Activity_Review"
    );
    let rows: Vec<_> = order.last.changes.user_tasks.values().collect();
    let [RowChange::Insert(task)] = rows[..] else {
        panic!("one new task");
    };
    assert_eq!(task.assignee.as_deref(), Some("alice"));
    assert_eq!(task.candidate_users, ["alice", "bob"]);
    assert_eq!(task.candidate_groups, ["sales", "managers"]);
    let due_at = "2026-01-20T12:00:00Z".parse().expect("a timestamp");
    assert_eq!(task.due_at, Some(due_at));
}

#[test]
fn an_approved_order_is_charged_and_shipped() {
    let charge = |order: &mut Order| {
        assert_eq!(
            order.go_on("Activity_Charge", []),
            "+Activity_Charge amount= currency= methods= customer= !Activity_Charge"
        );
        let value = |name: &str| {
            let mut variables = order.last.state.variables.iter();
            let found = variables.find(|((scope, n), _)| *scope != INSTANCE && n == name);
            VariableValue::clone(found.expect("an input").1.stored())
        };
        assert_eq!(value("amount"), VariableValue::Integer(1500));
        assert_eq!(value("currency"), text("EUR"));
        let methods = vec![text("card"), text("invoice")];
        assert_eq!(value("methods"), VariableValue::List(methods));
        let customer = vec![
            ("id".to_owned(), text("c-1")),
            ("tier".to_owned(), text("gold")),
        ];
        assert_eq!(value("customer"), VariableValue::Object(customer));
        order.go_on("Activity_Charge", [("paymentId", text("p-1"))])
    };
    let ship =
        |order: &mut Order| order.go_on("Activity_Shipping", [("shipping", text("express"))]);

    for charge_first in [true, false] {
        let mut order = Order::start();
        assert_eq!(
            order.review(1500, true),
            "amount= approved= order= - +Gateway_Approved -Gateway_Approved +Gateway_Fork -Gateway_Fork +Activity_Shipping !Activity_Shipping"
        );
        assert_eq!(order.last.state.elements.len(), 2);
        // The output sets the payment again.
        let charged = "paymentId= paymentId= -";
        let shipped = "shipping= -";
        let done = "- +Event_Done -Event_Done end";
        if charge_first {
            assert_eq!(charge(&mut order), format!("{charged} +Gateway_Join"));
            assert_eq!(order.variable("paymentId"), Some(&text("p-1")));
            assert_eq!(ship(&mut order), format!("{shipped} {done}"));
        } else {
            assert_eq!(ship(&mut order), format!("{shipped} +Gateway_Join"));
            assert_eq!(order.variable("shipping"), Some(&text("express")));
            assert_eq!(charge(&mut order), format!("{charged} {done}"));
        }
        order.assert_ended();
    }
}

#[test]
fn a_small_order_is_approved_by_itself() {
    // The small amount comes first in the document, so nothing else counts.
    for approved in [true, false] {
        let mut order = Order::start();
        assert_eq!(
            order.review(999, approved),
            "amount= approved= order= - +Gateway_Approved -Gateway_Approved +Event_Auto -Event_Auto end"
        );
        order.assert_ended();
    }
}

#[test]
fn a_rejected_order_ends_at_once() {
    let mut order = Order::start();
    assert_eq!(
        order.review(1000, false),
        "amount= approved= order= - +Gateway_Approved -Gateway_Approved +Event_Rejected -Event_Rejected end"
    );
    order.assert_ended();
}

/// The time for a process with three external tasks, for the part of NFR-1 that
/// is in the core: nothing is stored or sent, so an engine with a database does
/// far fewer. No limit is checked, as it depends on the machine.
///
/// `cargo test --release -p agata-engine --test core_scenarios -- --ignored --nocapture`
#[test]
#[ignore = "measures the time, in a release build"]
fn measure_a_process_with_three_steps() {
    const INSTANCES: u32 = 100_000;
    let task = |id| {
        format!(r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="{id}"/>"#)
    };
    let definition = definition(&format!(
        r#"<bpmn:startEvent id="S"/>{}{}{}<bpmn:endEvent id="E"/>{}"#,
        task("A"),
        task("B"),
        task("C"),
        flows("S>A A>B B>C C>E")
    ));
    let limits = CommandLimits::default();
    let ctx = Ctx {
        clock: &SystemClock,
        new_id: &id::new_id,
        limits: &limits,
    };
    let result = variables([("amount", VariableValue::Integer(1500))]);
    for _ in 0..3 {
        let begin = Instant::now();
        for _ in 0..INSTANCES {
            let mut command = Command::Start(Start {
                variables: result.clone(),
                ..Start::default()
            });
            let mut state = InstanceState::new(id::new_id());
            loop {
                state = execute(&definition, state, command, &ctx)
                    .expect("it goes on")
                    .state;
                let Some(id) = state.elements.keys().next() else {
                    break;
                };
                command = Command::CompleteExternalTask {
                    element_instance: *id,
                    variables: result.clone(),
                    local_variables: BTreeMap::new(),
                };
            }
        }
        let time = begin.elapsed();
        println!(
            "{:.1} µs for each instance with 4 commands, {:.0} instances/s on one core",
            time.as_secs_f64() * 1e6 / f64::from(INSTANCES),
            f64::from(INSTANCES) / time.as_secs_f64()
        );
    }
}

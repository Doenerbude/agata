//! Parallel gateways, terminate and cancel (ENG-3, ENG-4; ADR-0056, ADR-0057).

mod common;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, ExecutionError, HistoryEvent, InstanceState, Kind,
    Outcome, RowChange, Start, Stuck,
};
use agata_engine::expr::ExprOptions;
use agata_engine::variable::{Variable, VariableValue};
use agata_model::model::{Behavior, ElementIdx, FlowIdx, GatewayKind};
use common::{INSTANCE, definition, flows, parse, run, run_with, steps};
use uuid::Uuid;

const BEFORE: &str = r#"camunda:asyncBefore="true""#;
const AFTER: &str = r#"camunda:asyncAfter="true""#;

/// Elements from words such as `user:A`, and the flows between them. `par` is
/// a parallel gateway, `xor` an exclusive one, `T` a terminate end event.
fn body(elements: &str, pairs: &str) -> String {
    let mut body = r#"<bpmn:startEvent id="S"/>"#.to_owned();
    for word in elements.split_whitespace() {
        let mut parts = word.split(':');
        let (kind, id) = (parts.next().expect("a kind"), parts.next().expect("an ID"));
        let attributes = match parts.next() {
            Some("before") => BEFORE,
            Some("after") => AFTER,
            _ => "",
        };
        body += &match kind {
            "user" => format!(r#"<bpmn:userTask id="{id}" {attributes}/>"#),
            "ext" => format!(
                r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="t" {attributes}/>"#
            ),
            "task" => format!(r#"<bpmn:task id="{id}" {attributes}/>"#),
            "par" => format!(r#"<bpmn:parallelGateway id="{id}" {attributes}/>"#),
            "xor" => format!(r#"<bpmn:exclusiveGateway id="{id}" {attributes}/>"#),
            "end" => format!(
                r#"<bpmn:endEvent id="{id}" {attributes}><bpmn:terminateEventDefinition/></bpmn:endEvent>"#
            ),
            _ => panic!("unknown kind {kind}"),
        };
    }
    body + &flows(pairs)
}

fn condition(id: &str, from: &str, to: &str, condition: &str) -> String {
    format!(
        r#"<bpmn:sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}"><bpmn:conditionExpression>{condition}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
    )
}

fn number(value: i64) -> Variable {
    let limits = agata_feel::Limits::default();
    Variable::new(VariableValue::Integer(value), &limits).expect("a valid value")
}

fn try_start(definition: &Definition, limits: &CommandLimits) -> Result<Outcome, ExecutionError> {
    let start = Start {
        variables: [("n".to_owned(), number(1))].into(),
        ..Start::default()
    };
    let state = InstanceState::new(INSTANCE);
    run_with(definition, state, Command::Start(start), limits)
}

/// An instance over several commands.
struct Instance {
    definition: Definition,
    last: Outcome,
}

impl Instance {
    fn start(elements: &str, pairs: &str) -> Self {
        Self::of(definition(&body(elements, pairs)))
    }

    fn of(definition: Definition) -> Self {
        let last = try_start(&definition, &CommandLimits::default()).expect("it starts");
        Self { definition, last }
    }

    fn run(&mut self, command: Command) -> String {
        let state = self.last.state.clone();
        self.last = run(&self.definition, state, command).expect("it goes on");
        self.steps()
    }

    /// Completes the user task `element`, or continues the first boundary there.
    fn go_on(&mut self, element: &str) -> String {
        self.go_on_with(element, &[])
    }

    fn go_on_with(&mut self, element: &str, variables: &[(&str, i64)]) -> String {
        let command = self.command(element, variables);
        self.run(command)
    }

    /// As [`go_on`](Self::go_on), but keeps the last state after an error.
    fn go_on_within(
        &mut self,
        element: &str,
        limits: &CommandLimits,
    ) -> Result<(), ExecutionError> {
        let command = self.command(element, &[]);
        let state = self.last.state.clone();
        self.last = run_with(&self.definition, state, command, limits)?;
        Ok(())
    }

    fn command(&self, element: &str, variables: &[(&str, i64)]) -> Command {
        let idx = self.definition.process().by_id[element];
        let mut elements = self.last.state.elements.iter();
        let found = elements.find(|(_, e)| e.element == idx && !is_join(&e.kind));
        let (id, waiting) = found.expect("it waits");
        let element_instance = *id;
        match waiting.kind {
            Kind::UserTask => Command::CompleteUserTask {
                element_instance,
                variables: variables
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), number(*value)))
                    .collect(),
            },
            _ => Command::ContinueAsync { element_instance },
        }
    }

    /// The canceled IDs, which must be those of the deleted rows but `completed`.
    fn check_canceled(&self, completed: Option<Uuid>) {
        let canceled = self.last.history.iter().filter_map(|event| match event {
            HistoryEvent::ElementCanceled { id } | HistoryEvent::BoundaryCanceled { id, .. } => {
                Some(*id)
            }
            _ => None,
        });
        let mut ids: Vec<Uuid> = canceled.chain(completed).collect();
        ids.sort();
        let rows = &self.last.changes.elements;
        assert!(rows.values().all(|row| *row == RowChange::Delete));
        assert_eq!(ids, rows.keys().copied().collect::<Vec<_>>());
    }

    fn id(&self, element: &str) -> Uuid {
        let idx = self.definition.process().by_id[element];
        let mut elements = self.last.state.elements.iter();
        *elements
            .find(|(_, e)| e.element == idx)
            .expect("it waits")
            .0
    }

    fn steps(&self) -> String {
        steps(&self.definition, &self.last)
    }

    /// What waits, sorted: `A` for a task, `>A` for a boundary, and `J(f1,f2)`
    /// for a join with the flows that have arrived.
    fn waits(&self) -> String {
        let process = self.definition.process();
        let show = |e: &agata_engine::core::ElementInstance| {
            let id = &process.element(e.element).id;
            match &e.kind {
                Kind::Join { arrivals } => format!("{id}({})", self.flow_ids(arrivals)),
                Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. } => format!(">{id}"),
                _ => id.clone(),
            }
        };
        let mut shown: Vec<_> = self.last.state.elements.values().map(show).collect();
        shown.sort();
        shown.join(" ")
    }

    fn flow_ids(&self, flows: &[FlowIdx]) -> String {
        let ids = flows.iter().map(|flow| {
            let flow = self.definition.process().flow(*flow);
            flow.id.as_str()
        });
        ids.collect::<Vec<_>>().join(",")
    }

    /// The joins of [`Stuck`] and their missing flows, or an empty text.
    fn stuck(&self) -> String {
        let Some(Stuck { joins }) = &self.last.stuck else {
            return String::new();
        };
        let shown = joins.iter().map(|join| {
            let waiting = &self.last.state.elements[&join.id];
            assert_eq!(waiting.element, join.element);
            let id = &self.definition.process().element(join.element).id;
            format!("{id}({})", self.flow_ids(&join.missing))
        });
        shown.collect::<Vec<_>>().join(" ")
    }

    fn has_ended(&self) -> bool {
        self.last.state == InstanceState::new(INSTANCE)
    }
}

fn is_join(kind: &Kind) -> bool {
    matches!(kind, Kind::Join { .. })
}

const THREE: (&str, &str) = (
    "par:F user:A user:B user:C par:J task:D",
    "S>F F>A F>B F>C A>J B>J C>J J>D",
);

#[test]
fn a_split_and_a_join_in_every_order() {
    for order in ["ABC", "ACB", "BAC", "BCA", "CAB", "CBA"] {
        let mut instance = Instance::start(THREE.0, THREE.1);
        assert_eq!(
            instance.steps(),
            "start n= +S -S +F -F +A !A +B !B +C !C",
            "{order}"
        );
        let tasks: Vec<String> = order.chars().map(String::from).collect();
        assert_eq!(instance.go_on(&tasks[0]), "- +J");
        let inserted = |change: &RowChange<_>| matches!(change, RowChange::Insert(_));
        let rows = &instance.last.changes.elements;
        assert_eq!(rows.values().filter(|row| inserted(row)).count(), 1);

        assert_eq!(instance.go_on(&tasks[1]), "-");
        let rows = &instance.last.changes.elements;
        let updated = |change: &RowChange<_>| matches!(change, RowChange::Update(_));
        assert_eq!(rows.values().filter(|row| updated(row)).count(), 1);
        assert_eq!(rows.len(), 2);

        assert_eq!(instance.go_on(&tasks[2]), "- - +D -D end");
        assert!(instance.has_ended(), "{order}");
    }
}

#[test]
fn a_join_in_one_command_leaves_no_row() {
    let instance = Instance::start(
        "par:F task:A task:B par:J task:E",
        "S>F F>A F>B A>J B>J J>E",
    );
    assert_eq!(
        instance.steps(),
        "start n= +S -S +F -F +A -A +J +B -B -J +E -E end"
    );
    assert!(instance.last.changes.elements.is_empty());
}

#[test]
fn a_gateway_can_join_and_split() {
    let mut instance = Instance::start(
        "user:A user:B par:G user:C user:D",
        "S>A S>B A>G B>G G>C G>D",
    );
    instance.go_on("B");
    assert_eq!(instance.waits(), "A G(f3)");
    assert_eq!(instance.go_on("A"), "- - +C !C +D !D");
    assert_eq!(instance.waits(), "C D");
}

#[test]
fn a_join_can_follow_a_join() {
    let pairs = "S>A S>B S>C A>J B>J J>K C>K K>D";
    let elements = "user:A user:B user:C par:J par:K task:D";
    let mut instance = Instance::start(elements, pairs);
    instance.go_on("A");
    assert_eq!(instance.go_on("B"), "- - +K");
    assert_eq!(instance.waits(), "C K(f5)");
    assert_eq!(instance.go_on("C"), "- - +D -D end");

    // Directly from one to the other, in one command.
    let mut instance = Instance::start(elements, pairs);
    instance.go_on("C");
    instance.go_on("B");
    assert_eq!(instance.waits(), "A J(f4) K(f6)");
    assert_eq!(instance.go_on("A"), "- - - +D -D end");
}

/// One incoming flow is nothing to wait for.
#[test]
fn a_gateway_that_only_splits_does_not_wait() {
    let instance = Instance::start("par:F task:A", "S>F F>A");
    assert_eq!(instance.steps(), "start n= +S -S +F -F +A -A end");
}

/// ENG-10: every token waits at the boundary, and only then at the join.
#[test]
fn a_join_can_have_boundaries() {
    let pairs = "S>A S>B A>J B>J J>D";
    for (first, second) in [(0, 1), (1, 0)] {
        let mut instance = Instance::start("task:A task:B par:J:before user:D", pairs);
        assert_eq!(instance.waits(), ">J >J");
        let ids: Vec<Uuid> = instance.last.state.elements.keys().copied().collect();
        let go_on = |place: usize| Command::ContinueAsync {
            element_instance: ids[place],
        };
        assert_eq!(instance.run(go_on(first)), "+J");
        let arrived = format!(">J J(f{})", first + 2);
        assert_eq!(instance.waits(), arrived);
        assert_eq!(instance.run(go_on(second)), "- +D !D");
        assert_eq!(instance.waits(), "D");
    }
    let mut instance = Instance::start("task:A task:B par:J:after user:D", pairs);
    assert_eq!(instance.waits(), ">J");
    assert_eq!(instance.go_on("J"), "+D !D");
}

/// The parser drops such conditions already, with a warning.
#[test]
fn a_parallel_gateway_ignores_conditions_and_the_default_flow() {
    let mut process = parse(&format!(
        r#"{}<bpmn:exclusiveGateway id="G" default="f1"/>{}{}"#,
        body("task:A task:B task:C", ""),
        flows("S>G G>A"),
        condition("x", "G", "B", "= typo") + &condition("y", "G", "C", "= false"),
    ));
    let gateway = process.by_id["G"].0 as usize;
    process.elements[gateway].behavior = Behavior::Gateway(GatewayKind::Parallel);
    let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("a definition");
    let instance = Instance::of(definition);
    assert_eq!(
        instance.steps(),
        "start n= +S -S +G -G +A -A +B -B +C -C end"
    );
}

/// ADR-0057 point 1. Camunda 7 counts, and would go on after the second token.
#[test]
fn a_second_token_on_a_flow_waits_for_the_next_round() {
    let mut instance = Instance::start(
        "user:X user:Y user:B task:M par:J user:D",
        "S>X S>Y S>B X>M Y>M M>J B>J J>D",
    );
    instance.go_on("X");
    assert_eq!(instance.go_on("Y"), "- +M -M +J");
    assert_eq!(instance.waits(), "B J(f5) J(f5)");
    assert_eq!(instance.go_on("B"), "- - +D !D");
    assert_eq!(instance.waits(), "D J(f5)");
    assert_eq!(instance.stuck(), "");
    instance.go_on("D");
    assert_eq!(instance.stuck(), "J(f6)");
}

/// The first round is completed first, in whatever order the tokens arrive and
/// whatever IDs the rows have.
#[test]
fn a_token_goes_to_the_first_round_without_its_flow() {
    // Each of A, B and C can deliver twice.
    let elements = "user:A user:B user:C user:K user:Q user:R xor:X xor:Y xor:Z par:J task:D";
    let pairs = "S>A S>B S>C S>K S>Q S>R A>X K>X B>Y Q>Y C>Z R>Z X>J Y>J Z>J J>D";
    for (order, rounds) in [
        ("A K B C", "J(f12) Q R"),
        ("A K B Q C", "J(f12,f13) R"),
        ("A B K C", "J(f12) Q R"),
        ("C B R K Q", "A J(f14,f13)"),
        ("B Q C A K", "J(f13,f12) R"),
    ] {
        let mut instance = Instance::start(elements, pairs);
        let mut done = 0;
        for task in order.split(' ') {
            done += instance.go_on(task).matches("+D").count();
        }
        assert_eq!(done, 1, "{order}");
        assert_eq!(instance.waits(), rounds, "{order}");
    }
    // Rows with other IDs: the larger one is the first round.
    let mut instance = Instance::start(elements, pairs);
    for task in ["A", "K", "B"] {
        instance.go_on(task);
    }
    let elements = &mut instance.last.state.elements;
    let joins: Vec<Uuid> = elements
        .iter()
        .filter_map(|(id, e)| is_join(&e.kind).then_some(*id))
        .collect();
    let [one, two] = joins[..] else {
        panic!("two rounds");
    };
    let (first, second) = (elements.remove(&one), elements.remove(&two));
    elements.insert(two, first.expect("it waits"));
    elements.insert(one, second.expect("it waits"));
    assert_eq!(instance.go_on("C"), "- +Z -Z - +D -D");
    assert_eq!(instance.waits(), "J(f12) Q R");
}

/// Two tokens on each of three flows, in all 90 orders: after every token, as
/// many rounds are complete as the flow with the fewest tokens has delivered.
#[test]
fn the_rounds_do_not_depend_on_the_order() {
    fn go(instance: &Instance, delivered: [usize; 3], orders: &mut usize) {
        if delivered == [2, 2, 2] {
            assert!(instance.has_ended());
            *orders += 1;
        }
        for flow in 0..3 {
            let mut delivered = delivered;
            delivered[flow] += 1;
            if delivered[flow] > 2 {
                continue;
            }
            let arrived_by = Some(FlowIdx(6 + u32::try_from(flow).expect("small")));
            let mut elements = instance.last.state.elements.iter();
            let found = elements.find(|(_, e)| e.kind == Kind::AsyncBefore { arrived_by });
            let mut next = Instance {
                definition: instance.definition.clone(),
                last: instance.last.clone(),
            };
            next.run(Command::ContinueAsync {
                element_instance: *found.expect("it waits").0,
            });
            // Rounds that have begun and are not complete.
            let (min, max) = (delivered.iter().min(), delivered.iter().max());
            let open = max.expect("three") - min.expect("three");
            let waiting = next.last.state.elements.values();
            assert_eq!(waiting.filter(|e| is_join(&e.kind)).count(), open);
            go(&next, delivered, orders);
        }
    }
    let instance = Instance::start(
        "task:A task:B task:C par:J:before task:D",
        "S>A S>A S>B S>B S>C S>C A>J B>J C>J J>D",
    );
    let mut orders = 0;
    go(&instance, [0; 3], &mut orders);
    assert_eq!(orders, 90);
}

#[test]
fn a_loop_joins_again() {
    let body = format!(
        "{}{}{}",
        body(
            "xor:M par:F user:A user:B par:J user:D xor:X task:E",
            "S>M M>F F>A F>B A>J B>J J>D D>X"
        ),
        condition("again", "X", "M", "= n = 1"),
        condition("done", "X", "E", "= n = 2"),
    );
    let mut instance = Instance::of(definition(&body));
    for (first, second, n) in [("A", "B", 1), ("B", "A", 1), ("A", "B", 2)] {
        assert_eq!(instance.waits(), "A B");
        instance.go_on(first);
        assert_eq!(instance.go_on(second), "- - +D !D");
        assert_eq!(instance.waits(), "D");
        instance.go_on_with("D", &[("n", n)]);
    }
    assert!(instance.has_ended());
}

/// ADR-0057 point 2.
#[test]
fn an_exclusive_split_before_a_parallel_join_is_stuck() {
    let body = |more: &str, pairs: &str| {
        format!(
            "{}{}{}",
            body(&format!("xor:X task:A task:B par:J {more}"), pairs),
            condition("a", "X", "A", "= n = 1"),
            condition("b", "X", "B", "= n = 2"),
        )
    };
    let instance = Instance::of(definition(&body("", "S>X A>J B>J J>S2").replace(
        r#"<bpmn:sequenceFlow id="f3" sourceRef="J" targetRef="S2"/>"#,
        r#"<bpmn:task id="D"/><bpmn:sequenceFlow id="f3" sourceRef="J" targetRef="D"/>"#,
    )));
    assert_eq!(instance.waits(), "J(f1)");
    assert_eq!(instance.stuck(), "J(f2)");

    // Not while anything else is open, and then with the command that ends it.
    for other in ["user:U", "task:U:before", "task:U:after"] {
        let mut instance = Instance::of(definition(&body(
            &format!("task:D {other}"),
            "S>X A>J B>J J>D S>U",
        )));
        assert_eq!(instance.stuck(), "", "{other}");
        instance.go_on("U");
        assert_eq!(instance.waits(), "J(f1)");
        assert_eq!(instance.stuck(), "J(f2)", "{other}");
    }
}

/// Each join once, in document order, with what its first round needs.
#[test]
fn every_stuck_join_is_named_once() {
    let instance = Instance::start(
        "par:K par:J task:A task:B task:C task:N",
        "S>A S>A S>B A>J B>J C>J A>K C>K J>N K>N",
    );
    assert_eq!(instance.waits(), "J(f3) J(f3,f4) K(f6) K(f6)");
    assert_eq!(instance.stuck(), "K(f7) J(f5)");
}

#[test]
fn terminate_ends_everything() {
    // Z has not started when the path reaches T.
    let mut instance = Instance::start(
        "user:U task:A par:J task:B:before task:C:after end:T task:Z user:V",
        "S>U S>A A>J U>J S>B S>C S>V V>T V>Z J>Z",
    );
    assert_eq!(instance.waits(), ">B >C J(f2) U V");
    let completed = instance.id("V");
    assert_eq!(instance.go_on("V"), "- x x x>B x>C +T -T end");
    assert!(instance.has_ended());
    assert_eq!(instance.last.changes.user_tasks.len(), 2);
    // V is completed, not canceled.
    instance.check_canceled(Some(completed));
}

#[test]
fn an_open_external_task_is_canceled() {
    let start = || Instance::start("ext:X user:V end:T", "S>X S>V V>T");
    let mut instance = start();
    let task = instance.id("X");
    instance.go_on("V");
    let deleted = [(task, RowChange::Delete)].into();
    assert_eq!(instance.last.changes.external_tasks, deleted);
    let mut instance = start();
    instance.run(Command::Cancel);
    assert_eq!(instance.last.changes.external_tasks, deleted);
    instance.check_canceled(None);

    let instance = Instance::start("ext:X end:T", "S>X S>T");
    assert_eq!(instance.steps(), "start n= +S -S +X !X xX +T -T end");
    assert!(instance.last.changes.external_tasks.is_empty());
}

#[test]
fn a_join_can_change_and_be_canceled_in_one_command() {
    let mut instance = Instance::start(
        "user:A user:B user:V par:F par:J end:T task:D",
        "S>A S>B S>V A>J B>J V>F F>J F>T J>D",
    );
    instance.go_on("A");
    let (join, completed) = (instance.id("J"), instance.id("V"));
    assert_eq!(instance.go_on("V"), "- +F -F x x +T -T end");
    assert_eq!(
        instance.last.changes.elements.get(&join),
        Some(&RowChange::Delete)
    );
    instance.check_canceled(Some(completed));
}

#[test]
fn terminate_in_the_first_command_leaves_no_row() {
    let instance = Instance::start(
        "user:U task:A par:J end:T task:Z task:D",
        "S>U S>A S>T S>Z A>J Z>J J>D",
    );
    assert_eq!(
        instance.steps(),
        "start n= +S -S +U !U +A -A +J xU xJ +T -T end"
    );
    let changes = &instance.last.changes;
    assert!(changes.elements.is_empty() && changes.user_tasks.is_empty());
    assert!(changes.variables.is_empty() && changes.instance.is_none());
}

/// As in Camunda 7.24.0 (`PvmAtomicOperationsTransitionInterruptFlowScope`),
/// everything else ends before the boundary, not behind it.
#[test]
fn terminate_with_boundaries_is_alone() {
    for (attribute, first, second) in [("before", "xU", "+T -T end"), ("after", "xU +T -T", "end")]
    {
        let elements = format!("user:U end:T:{attribute} task:Z");
        let mut instance = Instance::start(&elements, "S>U S>T S>Z");
        assert_eq!(instance.steps(), format!("start n= +S -S +U !U {first}"));
        assert_eq!(instance.waits(), ">T");
        assert_eq!(instance.go_on("T"), second);
        assert!(instance.has_ended());
    }
}

/// The variables of canceled tasks go with them, also if the instance waits on.
#[test]
fn a_canceled_task_leaves_no_variables() {
    let input = r#"<bpmn:userTask id="U"><bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="i">1</camunda:inputParameter><camunda:outputParameter name="o">2</camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>"#;
    let body = body("user:V end:T:before", "S>U S>V V>T") + input;
    let mut instance = Instance::of(definition(&body));
    assert_eq!(instance.last.state.variables.len(), 2);
    assert_eq!(instance.go_on("V"), "- x");
    // Its outputs do not run (ADR-0058).
    let left: Vec<_> = instance.last.state.variables.keys().collect();
    assert_eq!(left, [&(INSTANCE, "n".to_owned())]);
}

#[test]
fn cancel_ends_everything() {
    let mut instance = Instance::start(
        "user:U task:A par:J task:B:before task:C:after task:Z",
        "S>U S>A A>J U>J S>B S>C J>Z B>Z C>Z",
    );
    assert_eq!(instance.waits(), ">B >C J(f2) U");
    assert_eq!(instance.run(Command::Cancel), "x x x>B x>C end");
    assert!(instance.has_ended());
    assert_eq!(instance.last.changes.instance, Some(RowChange::Delete));
    assert_eq!(instance.last.changes.elements.len(), 4);
    instance.check_canceled(None);

    // It has ended, and before its start there is nothing to cancel either.
    let state = instance.last.state.clone();
    let error = run(&instance.definition, state, Command::Cancel).expect_err("it has ended");
    assert!(matches!(error.cause, Cause::NotRunning), "{error}");
    assert_eq!(error.element, None);
}

#[test]
fn a_stuck_instance_can_be_canceled() {
    let mut instance = Instance::start("task:A task:B par:J task:D", "S>A A>J B>J J>D");
    assert_eq!(instance.stuck(), "J(f2)");
    assert_eq!(instance.run(Command::Cancel), "x end");
}

/// An instance can always be canceled, whatever the limits are now.
#[test]
fn cancel_needs_no_room() {
    let instance = Instance::start("user:A user:B", "S>A S>B");
    let limits = CommandLimits {
        max_elements: 0,
        max_written: 0,
        max_waiting: 0,
        max_instance_variables: 0,
        ..CommandLimits::default()
    };
    let state = instance.last.state.clone();
    let outcome = run_with(&instance.definition, state, Command::Cancel, &limits);
    assert!(!outcome.expect("it is canceled").state.is_running());
}

/// Errors, not panics, and no wrong path.
#[test]
fn arrivals_that_do_not_fit_are_an_error() {
    let mut instance = Instance::start(THREE.0, THREE.1);
    instance.go_on("A");
    let process = instance.definition.process();
    let (join, task) = (process.by_id["J"], process.by_id["D"]);
    let good = instance.last.state.clone();
    let find = |wanted: fn(&Kind) -> bool| {
        let mut elements = good.elements.iter();
        *elements.find(|(_, e)| wanted(&e.kind)).expect("it waits").0
    };
    let (row, user) = (find(is_join), find(|kind| !is_join(kind)));
    let complete = Command::CompleteUserTask {
        element_instance: user,
        variables: Default::default(),
    };
    // The flows to the join are f4 to f6.
    for (element, rounds) in [
        (join, vec![vec![4, 4]]),
        (join, vec![vec![1]]),
        (join, vec![vec![99]]),
        (join, vec![vec![]]),
        (join, vec![vec![4, 5, 6]]),
        // The second round cannot be ahead of the first.
        (join, vec![vec![4], vec![6]]),
        (task, vec![vec![7]]),
        (ElementIdx(99), vec![vec![4]]),
    ] {
        let mut state = good.clone();
        let mut waiting = state.elements.remove(&row).expect("the join");
        waiting.element = element;
        for (number, flows) in (1000..).zip(&rounds) {
            waiting.kind = Kind::Join {
                arrivals: flows.iter().copied().map(FlowIdx).collect(),
            };
            let id = Uuid::from_u128(number);
            state.elements.insert(id, waiting.clone());
        }
        let error = run(&instance.definition, state.clone(), complete.clone());
        let error = error.expect_err("it does not fit");
        assert!(matches!(error.cause, Cause::DamagedJoin), "{error}");
        // Such an instance can still be canceled.
        run(&instance.definition, state, Command::Cancel).expect("it ends");
    }
}

/// A boundary keeps the flow that the join needs.
#[test]
fn a_boundary_with_another_flow_is_not_continued() {
    let mut instance = Instance::start("task:A task:B par:J:before task:D", "S>A S>B A>J B>J J>D");
    let id = *instance
        .last
        .state
        .elements
        .keys()
        .next()
        .expect("it waits");
    for flow in [None, Some(0), Some(99)] {
        let waiting = instance.last.state.elements.get_mut(&id).expect("it waits");
        waiting.kind = Kind::AsyncBefore {
            arrived_by: flow.map(FlowIdx),
        };
        let command = Command::ContinueAsync {
            element_instance: id,
        };
        let state = instance.last.state.clone();
        let error = run(&instance.definition, state, command).expect_err("another flow");
        assert!(
            matches!(error.cause, Cause::NoSuchElementInstance(_)),
            "{error}"
        );
    }
}

/// NFR-15: a round that waits is a waiting element, and each token counts as
/// written, also at a join that waits already.
#[test]
fn joins_count_towards_the_limits() {
    let many = |count: usize| "A>J ".repeat(count);
    let limited = |max_written, max_waiting| CommandLimits {
        max_written,
        max_waiting,
        ..CommandLimits::default()
    };
    // Every way through A delivers on both flows, and B never does.
    let rounds = definition(&body(
        "task:A task:B par:J task:D",
        &format!("{}A>J B>J J>D", "S>A ".repeat(5)),
    ));
    try_start(&rounds, &limited(1 << 20, 5)).expect("five rounds");
    let error = try_start(&rounds, &limited(1 << 20, 4)).expect_err("too many rounds");
    assert_eq!(error.element.as_deref(), Some("J"));
    assert!(matches!(error.cause, Cause::TooManyWaiting { max: 4 }));

    let wide = definition(&body(
        "task:A task:B par:J task:D",
        &format!("S>A {}B>J J>D", many(500)),
    ));
    try_start(&wide, &limited(64 * 520, 500)).expect("room for each token");
    let error = try_start(&wide, &limited(64 * 400, 500)).expect_err("too many tokens");
    assert_eq!(error.element.as_deref(), Some("J"));
    assert!(matches!(error.cause, Cause::TooMuchWritten { .. }));
}

fn waiting(max_waiting: usize) -> CommandLimits {
    CommandLimits {
        max_waiting,
        ..CommandLimits::default()
    }
}

/// ADR-0059: each token at a join counts, not only its round.
#[test]
fn every_token_at_a_join_counts_as_waiting() {
    // Each time, T waits again and brings three tokens for a new round.
    let start = || {
        Instance::start(
            "task:T:before user:B par:J task:D",
            "S>T S>B T>T T>J T>J T>J B>J J>D",
        )
    };
    let mut instance = start();
    for _ in 0..2 {
        instance.go_on_within("T", &waiting(8)).expect("room");
    }
    // B, T and six tokens.
    let error = instance.go_on_within("T", &waiting(10)).expect_err("full");
    assert_eq!(error.element.as_deref(), Some("J"));
    assert!(matches!(error.cause, Cause::TooManyWaiting { max: 10 }));
    instance.go_on_within("T", &waiting(11)).expect("it fits");

    // A completed round makes room, and its last token needs none, also above a
    // limit that is lower now: ten less four.
    instance.go_on_within("B", &waiting(3)).expect("only less");
    assert_eq!(instance.last.state.elements.len(), 3);
    instance.go_on_within("T", &waiting(9)).expect_err("full");
    instance.go_on_within("T", &waiting(10)).expect("it fits");

    let state = instance.last.state.clone();
    run_with(&instance.definition, state, Command::Cancel, &waiting(0)).expect("it ends");
}

/// The tokens of a round that is completed or canceled in the same command.
#[test]
fn a_round_that_is_gone_makes_room_in_the_same_command() {
    // Two rounds of three tokens, one after the other, then D waits.
    let pairs = "S>A S>A A>J A>J A>J J>D";
    let body = definition(&body("task:A par:J user:D", pairs));
    // At most the first D and two tokens: the third token needs no room.
    try_start(&body, &waiting(3)).expect("it fits");
    let error = try_start(&body, &waiting(2)).expect_err("D and two tokens wait");
    assert!(matches!(error.cause, Cause::TooManyWaiting { max: 2 }));

    let pairs = "S>A S>T A>J A>J B>J J>D";
    let canceled = definition(&self::body(
        "task:A task:B par:J task:D end:T:before",
        pairs,
    ));
    let outcome = try_start(&canceled, &waiting(2)).expect("it fits");
    assert_eq!(outcome.state.elements.len(), 1);
}

#[test]
fn a_round_counts_as_one_element() {
    let definition = definition(&body("task:A task:B par:J task:D", "S>A S>B A>J B>J J>D"));
    let limits = |max_elements| CommandLimits {
        max_elements,
        ..CommandLimits::default()
    };
    try_start(&definition, &limits(5)).expect("S, A, B, J and D");
    let error = try_start(&definition, &limits(4)).expect_err("one too many");
    assert_eq!(error.element.as_deref(), Some("D"));
    assert!(matches!(error.cause, Cause::TooManyElements { max: 4 }));
}

/// A row is written as a whole, with the tokens of earlier commands.
#[test]
fn a_changed_row_counts_with_all_its_tokens() {
    let pairs = format!("S>M S>A S>B {}A>J B>J J>D", "M>J ".repeat(99));
    let mut instance = Instance::start("task:M user:A user:B par:J task:D", &pairs);
    // The end of A, and the IDs of 100 flows: f3 to f102.
    let limits = |max_written| CommandLimits {
        max_written,
        ..CommandLimits::default()
    };
    let error = instance.go_on_within("A", &limits(64 + 295));
    let error = error.expect_err("too much");
    assert!(matches!(error.cause, Cause::TooMuchWritten { .. }));
    instance
        .go_on_within("A", &limits(64 + 296))
        .expect("it fits");
}

/// The row has the IDs of the flows, which are longer than the least that counts.
#[test]
fn a_token_counts_the_length_of_its_flow_id() {
    let long = |n: usize| {
        let id = format!("{}{n}", "x".repeat(200));
        format!(r#"<bpmn:sequenceFlow id="{id}" sourceRef="A" targetRef="J"/>"#)
    };
    let body = format!(
        "{}{}",
        body("task:A task:B par:J task:D", "S>A B>J J>D"),
        (0..10).map(long).collect::<String>()
    );
    let definition = definition(&body);
    let tokens = 10 * 201;
    let limits = |max_written| CommandLimits {
        max_written,
        ..CommandLimits::default()
    };
    let error = try_start(&definition, &limits(tokens)).expect_err("too many");
    assert!(matches!(error.cause, Cause::TooMuchWritten { .. }));
    // The instance, its variable `n`, S and A twice each, and the start of J.
    try_start(&definition, &limits(tokens + 64 * 9 + 2)).expect("room for the IDs");
}

#[test]
fn a_damaged_join_is_found_without_a_token() {
    let mut instance = Instance::start(
        "task:A user:B user:U par:J task:D",
        "S>A S>B S>U A>J B>J J>D",
    );
    let (join, open) = (instance.id("J"), instance.id("B"));
    let elements = &mut instance.last.state.elements;
    elements.remove(&open);
    elements.get_mut(&join).expect("the join").kind = Kind::Join {
        arrivals: vec![FlowIdx(0)],
    };
    let error = instance.go_on_within("U", &CommandLimits::default());
    let error = error.expect_err("the flow does not lead to the join");
    assert_eq!(error.element.as_deref(), Some("J"));
    assert!(matches!(error.cause, Cause::DamagedJoin), "{error}");
}

#[test]
fn a_join_waits_after_it_once_for_each_flow() {
    let mut instance = Instance::start(
        "task:A task:B par:J:after user:C user:D",
        "S>A S>B A>J B>J J>C J>D",
    );
    assert_eq!(instance.waits(), ">J >J");
    assert_eq!(instance.go_on("J"), "+C !C");
    assert_eq!(instance.go_on("J"), "+D !D");
    assert_eq!(instance.waits(), "C D");
}

/// The work for a token does not grow with the flows or the rounds.
#[test]
fn a_join_can_have_many_flows_and_rounds() {
    let many = "A>J ".repeat(5_000);
    let instance = Instance::start("task:A par:J task:D", &format!("S>A S>A {many}J>D"));
    assert!(instance.has_ended());
    let instance = Instance::start(
        "task:A task:B par:J task:D",
        &format!("{}A>J B>J J>D", "S>A ".repeat(4_000)),
    );
    assert_eq!(instance.last.state.elements.len(), 4_000);
    assert_eq!(instance.stuck(), "J(f4001)");
}

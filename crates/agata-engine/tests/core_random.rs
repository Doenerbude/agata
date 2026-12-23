//! Random processes with random orders of commands (NFR-10, ADR-0056,
//! ADR-0057, ADR-0059).
//!
//! After every command, the changes are applied to a model of the tables
//! (`common::run_with_ids`), and the history of the instance is followed step by
//! step in [`Checker`]. Both must agree with the new state.
//!
//! `PROPTEST_CASES=50000 cargo test -p agata-engine --test core_random` runs
//! longer. A case that fails is printed; make it a normal test. Nothing is
//! written to a file.

mod common;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, HistoryEvent, InstanceState, Kind, Outcome,
    RowChange, Start,
};
use agata_engine::variable::{Variable, VariableValue};
use agata_model::model::{Behavior, ElementIdx, EndResult, FlowIdx, GatewayKind};
use common::{INSTANCE, definition, run_with_ids};
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use uuid::Uuid;

// ---- Processes ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Task,
    Manual,
    Throw,
    User,
    External,
    Parallel,
    Exclusive,
    End,
    Terminate,
}

#[derive(Debug, Clone)]
struct Node {
    kind: NodeKind,
    before: bool,
    after: bool,
    /// Only used for tasks.
    parameters: Vec<&'static str>,
}

/// A flow with the text of its condition.
#[derive(Debug, Clone)]
struct Flow {
    from: usize,
    to: usize,
    condition: Option<&'static str>,
}

/// Node 0 is the start event, node `n` the one after it in `nodes`.
#[derive(Debug, Clone)]
struct Model {
    nodes: Vec<Node>,
    flows: Vec<Flow>,
    /// Flows, by index. At most one for each node.
    defaults: Vec<usize>,
}

const CONDITIONS: &[&str] = &[
    "= a = 1",
    "= b &gt; 1",
    "${a &lt; b}",
    "= a != b",
    "= true",
    "= false",
];

/// Outputs have a `>` before them. A sum with a text or `null` is an error or
/// `null`, and `x` is unknown in many places.
const PARAMETERS: &[&str] = &[
    "x: = a",
    "a: 7",
    "b: ${a + 1}",
    "x: <camunda:list><camunda:value>1</camunda:value><camunda:value>= b</camunda:value></camunda:list>",
    "x: <camunda:map><camunda:entry key=\"k\">= a</camunda:entry></camunda:map>",
    ">a: = b",
    ">b: = a + 1",
    ">a: 1",
    ">c: = x",
];

impl Node {
    fn xml(&self, id: usize, default: Option<usize>) -> String {
        let mut attributes = format!(r#"id="N{id}""#);
        if self.before {
            attributes += r#" camunda:asyncBefore="true""#;
        }
        if self.after {
            attributes += r#" camunda:asyncAfter="true""#;
        }
        if let Some(flow) = default {
            attributes += &format!(r#" default="f{flow}""#);
        }
        let parameters: String = self
            .parameters
            .iter()
            .map(|parameter| {
                let (tag, rest) = match parameter.strip_prefix('>') {
                    Some(output) => ("outputParameter", output),
                    None => ("inputParameter", *parameter),
                };
                let (name, value) = rest.split_once(": ").expect("a name and a value");
                format!(r#"<camunda:{tag} name="{name}">{value}</camunda:{tag}>"#)
            })
            .collect();
        let io = if parameters.is_empty() {
            String::new()
        } else {
            format!(
                "<bpmn:extensionElements><camunda:inputOutput>{parameters}</camunda:inputOutput></bpmn:extensionElements>"
            )
        };
        match self.kind {
            NodeKind::Task => format!("<bpmn:task {attributes}>{io}</bpmn:task>"),
            NodeKind::Manual => format!("<bpmn:manualTask {attributes}>{io}</bpmn:manualTask>"),
            NodeKind::Throw => format!("<bpmn:intermediateThrowEvent {attributes}/>"),
            NodeKind::User => format!(
                r#"<bpmn:userTask {attributes} camunda:assignee="demo" camunda:candidateUsers="u1,u2">{io}</bpmn:userTask>"#
            ),
            NodeKind::External => format!(
                r#"<bpmn:serviceTask {attributes} camunda:type="external" camunda:topic="t">{io}</bpmn:serviceTask>"#
            ),
            NodeKind::Parallel => format!("<bpmn:parallelGateway {attributes}/>"),
            NodeKind::Exclusive => format!("<bpmn:exclusiveGateway {attributes}/>"),
            NodeKind::End => format!("<bpmn:endEvent {attributes}/>"),
            NodeKind::Terminate => {
                format!(
                    "<bpmn:endEvent {attributes}><bpmn:terminateEventDefinition/></bpmn:endEvent>"
                )
            }
        }
    }
}

impl Model {
    fn definition(&self) -> Definition {
        let default = |node| {
            let leaves = |flow: &usize| self.flows[*flow].from == node;
            self.defaults.iter().copied().find(leaves)
        };
        let mut body = r#"<bpmn:startEvent id="N0"/>"#.to_owned();
        for (i, node) in self.nodes.iter().enumerate() {
            body += &node.xml(i + 1, default(i + 1));
        }
        for (i, flow) in self.flows.iter().enumerate() {
            let condition = flow.condition.map_or(String::new(), |text| {
                format!("<bpmn:conditionExpression>{text}</bpmn:conditionExpression>")
            });
            body += &format!(
                r#"<bpmn:sequenceFlow id="f{i}" sourceRef="N{}" targetRef="N{}">{condition}</bpmn:sequenceFlow>"#,
                flow.from, flow.to
            );
        }
        definition(&body)
    }
}

fn node(kind: impl Strategy<Value = NodeKind>) -> impl Strategy<Value = Node> {
    let parameters = prop::collection::vec(prop::sample::select(PARAMETERS), 0..3);
    (
        kind,
        prop::bool::weighted(0.15),
        prop::bool::weighted(0.15),
        prop_oneof![3 => Just(Vec::new()), 1 => parameters],
    )
        .prop_map(|(kind, before, after, parameters)| {
            use NodeKind::{External, Manual, Task, User};
            let is_task = matches!(kind, Task | Manual | User | External);
            Node {
                kind,
                before,
                after,
                parameters: if is_task { parameters } else { Vec::new() },
            }
        })
}

/// Any process: every node can be reached, and flows can go back, join and split
/// anywhere, also twice between the same nodes.
fn any_model() -> impl Strategy<Value = Model> {
    let kind = prop_oneof![
        2 => Just(NodeKind::Task),
        1 => Just(NodeKind::Manual),
        1 => Just(NodeKind::Throw),
        4 => Just(NodeKind::User),
        4 => Just(NodeKind::External),
        6 => Just(NodeKind::Parallel),
        3 => Just(NodeKind::Exclusive),
        1 => Just(NodeKind::End),
        1 => Just(NodeKind::Terminate),
    ];
    let condition = || prop::option::weighted(0.15, prop::sample::select(CONDITIONS));
    // The flow to a node, one that leaves it if it needs one, and its default.
    let links = (
        any::<Index>(),
        condition(),
        any::<Index>(),
        prop::bool::weighted(0.9),
    );
    let extra = (any::<Index>(), any::<Index>(), condition());
    (
        prop::collection::vec((node(kind), links), 1..12),
        prop::collection::vec(extra, 0..12),
    )
        .prop_map(|(linked, extra)| {
            let nodes: Vec<Node> = linked.iter().map(|(node, _)| node.clone()).collect();
            let is_end = |n: &usize| {
                *n > 0 && matches!(nodes[n - 1].kind, NodeKind::End | NodeKind::Terminate)
            };
            let mut flows = Vec::new();
            for (i, (_, (from, condition, ..))) in linked.iter().enumerate() {
                let sources: Vec<usize> = (0..=i).filter(|n| !is_end(n)).collect();
                flows.push(Flow {
                    from: *from.get(&sources),
                    to: i + 1,
                    condition: *condition,
                });
            }
            let sources: Vec<usize> = (0..=nodes.len()).filter(|n| !is_end(n)).collect();
            for (from, to, condition) in extra {
                flows.push(Flow {
                    from: *from.get(&sources),
                    to: to.index(nodes.len()) + 1,
                    condition,
                });
            }
            let mut defaults = Vec::new();
            for n in 0..=nodes.len() {
                let kind = n.checked_sub(1).map(|i| nodes[i].kind);
                let is_gateway = matches!(kind, Some(NodeKind::Parallel | NodeKind::Exclusive));
                let next = |n: usize| linked[n.saturating_sub(1)].1.2.index(nodes.len()) + 1;
                if is_gateway && flows.iter().all(|flow| flow.from != n) {
                    flows.push(Flow {
                        from: n,
                        to: next(n),
                        condition: None,
                    });
                }
                let mut leaving: Vec<usize> =
                    (0..flows.len()).filter(|f| flows[*f].from == n).collect();
                let is_exclusive = kind == Some(NodeKind::Exclusive);
                // There, the parser refuses a condition or warns about it.
                if kind == Some(NodeKind::Parallel) || is_exclusive && leaving.len() == 1 {
                    leaving.iter().for_each(|f| flows[*f].condition = None);
                    continue;
                }
                let can_have_default = !matches!(kind, None | Some(NodeKind::Throw));
                if leaving.len() > 1 && can_have_default && linked[n - 1].1.3 {
                    let default = leaving.remove(next(n) % leaving.len());
                    flows[default].condition = None;
                    defaults.push(default);
                }
                if is_exclusive {
                    for (i, f) in leaving.into_iter().enumerate() {
                        let other = CONDITIONS[(n + i) % CONDITIONS.len()];
                        flows[f].condition.get_or_insert(other);
                    }
                }
            }
            Model {
                nodes,
                flows,
                defaults,
            }
        })
}

/// A part of a process with one way in and one way out.
#[derive(Debug, Clone)]
enum Block {
    Leaf(Node),
    Sequence(Vec<Block>),
    /// Two gateways around the parts, with their boundaries.
    Split(Node, Vec<Block>, Node),
}

impl Block {
    /// Adds the block behind the node `from` and returns its last node. The flow
    /// into it gets the condition.
    fn add(&self, model: &mut Model, from: usize, condition: Option<&'static str>) -> usize {
        fn add_node(
            model: &mut Model,
            node: &Node,
            from: usize,
            condition: Option<&'static str>,
        ) -> usize {
            model.nodes.push(node.clone());
            let to = model.nodes.len();
            model.flows.push(Flow {
                from,
                to,
                condition,
            });
            to
        }
        match self {
            Self::Leaf(node) => add_node(model, node, from, condition),
            Self::Sequence(parts) => {
                let mut last = from;
                for (i, part) in parts.iter().enumerate() {
                    last = part.add(model, last, condition.filter(|_| i == 0));
                }
                last
            }
            Self::Split(split, parts, join) => {
                let split_node = add_node(model, split, from, condition);
                let exclusive = split.kind == NodeKind::Exclusive;
                let mut ends = Vec::new();
                for (i, part) in parts.iter().enumerate() {
                    let is_default = exclusive && i + 1 == parts.len();
                    if is_default {
                        model.defaults.push(model.flows.len());
                    }
                    let condition =
                        (exclusive && !is_default).then(|| CONDITIONS[i % CONDITIONS.len()]);
                    ends.push(part.add(model, split_node, condition));
                }
                let join = add_node(model, join, ends[0], None);
                for end in &ends[1..] {
                    model.flows.push(Flow {
                        from: *end,
                        to: join,
                        condition: None,
                    });
                }
                join
            }
        }
    }
}

/// A process of nested blocks without loops, in which nothing can fail.
fn structured_model() -> impl Strategy<Value = Model> {
    let leaf = prop::sample::select(vec![
        NodeKind::Task,
        NodeKind::User,
        NodeKind::User,
        NodeKind::External,
        NodeKind::External,
    ]);
    // Parameters could change `a` and `b` to something that fails.
    let leaf = node(leaf).prop_map(|node| {
        Block::Leaf(Node {
            parameters: Vec::new(),
            ..node
        })
    });
    let block = leaf.prop_recursive(4, 24, 4, |inner| {
        let kind = prop::sample::select(vec![
            NodeKind::Parallel,
            NodeKind::Parallel,
            NodeKind::Exclusive,
        ]);
        let split = (
            node(kind),
            prop::collection::vec(inner.clone(), 2..5),
            any::<(bool, bool)>(),
        )
            .prop_map(|(split, parts, (before, after))| {
                let join = Node {
                    before,
                    after,
                    ..split.clone()
                };
                Block::Split(split, parts, join)
            });
        prop_oneof![
            1 => prop::collection::vec(inner, 1..4).prop_map(Block::Sequence),
            2 => split,
        ]
    });
    block.prop_map(|block| {
        let mut model = Model {
            nodes: Vec::new(),
            flows: Vec::new(),
            defaults: Vec::new(),
        };
        let last = block.add(&mut model, 0, None);
        let end = Block::Leaf(Node {
            kind: NodeKind::End,
            before: false,
            after: false,
            parameters: Vec::new(),
        });
        end.add(&mut model, last, None);
        model
    })
}

// ---- Commands ----

/// What to try next, whatever waits then.
#[derive(Debug, Clone)]
enum Try {
    /// Something that can go on.
    GoOn(Index),
    /// The wrong command for something that waits.
    WrongKind(Index),
    UnknownId(u8),
    /// An ID of an element or boundary that has gone on.
    UsedId(Index, u8),
    StartAgain,
    Cancel,
}

#[derive(Debug, Clone)]
struct Attempt {
    what: Try,
    variables: Values,
    local_variables: Values,
    /// Smaller than [`ENOUGH`].
    limits: Option<CommandLimits>,
}

const ENOUGH: CommandLimits = CommandLimits {
    max_elements: 200,
    max_written: 1024 * 1024,
    max_waiting: 200,
};

/// The value of a variable. Unlike [`VariableValue`], a failing case shows it.
#[derive(Debug, Clone, Copy)]
enum Small {
    Number(i64),
    Null,
    Text,
}

type Values = BTreeMap<&'static str, Small>;

fn variables(values: &Values) -> BTreeMap<String, Variable> {
    let variable = |value: &Small| {
        let value = match value {
            Small::Number(number) => VariableValue::Integer(*number),
            Small::Null => VariableValue::Null,
            Small::Text => VariableValue::String("text".into()),
        };
        Variable::new(value, &agata_feel::Limits::default()).expect("a valid value")
    };
    let entries = values.iter();
    entries
        .map(|(name, value)| ((*name).to_owned(), variable(value)))
        .collect()
}

fn some_values(value: impl Strategy<Value = Small>) -> impl Strategy<Value = Values> {
    let name = prop::sample::select(vec!["a", "b", "c", "x"]);
    prop::collection::btree_map(name, value, 0..3)
}

fn number() -> impl Strategy<Value = Small> {
    (0..4_i64).prop_map(Small::Number)
}

fn value() -> impl Strategy<Value = Small> {
    prop_oneof![8 => number(), 1 => Just(Small::Null), 1 => Just(Small::Text)]
}

fn limits() -> impl Strategy<Value = CommandLimits> {
    // Written bytes in steps of 64, the least that anything counts.
    (0..12_usize, 0..60_usize, 0..12_usize).prop_map(|(elements, written, waiting)| CommandLimits {
        max_elements: elements,
        max_written: written * 64,
        max_waiting: waiting,
    })
}

fn attempt() -> impl Strategy<Value = Attempt> {
    let what = prop_oneof![
        24 => any::<Index>().prop_map(Try::GoOn),
        2 => any::<Index>().prop_map(Try::WrongKind),
        1 => any::<u8>().prop_map(Try::UnknownId),
        2 => any::<(Index, u8)>().prop_map(|(index, kind)| Try::UsedId(index, kind)),
        1 => Just(Try::StartAgain),
        1 => Just(Try::Cancel),
    ];
    (
        what,
        some_values(value()),
        some_values(value()),
        prop::option::weighted(0.25, limits()),
    )
        .prop_map(|(what, variables, local_variables, limits)| Attempt {
            what,
            variables,
            local_variables,
            limits,
        })
}

fn start(a: Small, b: Small) -> Command {
    Command::Start(Start {
        business_key: Some("key".into()),
        variables: variables(&[("a", a), ("b", b)].into()),
        start_user: None,
    })
}

/// The command of a kind from 0 to 2.
fn command(kind: usize, id: Uuid, values: &Values, local: &Values) -> Command {
    match kind % 3 {
        0 => Command::CompleteExternalTask {
            element_instance: id,
            variables: variables(values),
            local_variables: variables(local),
        },
        1 => Command::CompleteUserTask {
            element_instance: id,
            variables: variables(values),
        },
        _ => Command::ContinueAsync {
            element_instance: id,
        },
    }
}

/// The kind of [`command`] that `waiting` goes on with.
fn command_kind(waiting: &Kind) -> Option<usize> {
    match waiting {
        Kind::ExternalTask => Some(0),
        Kind::UserTask => Some(1),
        Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. } => Some(2),
        Kind::Join { .. } => None,
    }
}

// ---- Invariants ----

/// What the random cases have reached, so that a test can see that they are not
/// all alike.
#[derive(Debug, Default, Clone)]
struct Reached(BTreeMap<String, usize>);

impl Reached {
    fn add(&mut self, what: impl Into<String>) {
        *self.0.entry(what.into()).or_default() += 1;
    }
}

/// One instance over all its commands.
struct Checker {
    definition: Definition,
    state: InstanceState,
    /// The number of IDs so far, and the factor that mixes their order.
    ids: u64,
    mix: u64,
    /// The elements that have started and neither ended nor been canceled.
    open: HashMap<Uuid, ElementIdx>,
    /// IDs of elements that have ever started, and of boundaries ever stored.
    elements: HashSet<Uuid>,
    boundaries: HashSet<Uuid>,
    started: HashMap<ElementIdx, usize>,
    ended: HashMap<ElementIdx, usize>,
    /// By replaying the history.
    variables: BTreeMap<(Uuid, String), Variable>,
    /// Paths were dropped, so [`check_paths`](Self::check_paths) cannot count.
    interrupted: bool,
    reached: Reached,
}

fn is_join(definition: &Definition, idx: ElementIdx) -> bool {
    let element = definition.process().element(idx);
    matches!(element.behavior, Behavior::Gateway(GatewayKind::Parallel))
        && element.incoming.len() > 1
}

fn paths(state: &InstanceState) -> usize {
    let paths = state.elements.values().map(|e| match &e.kind {
        Kind::Join { arrivals } => arrivals.len(),
        _ => 1,
    });
    paths.sum()
}

fn is_limit(cause: &Cause) -> bool {
    matches!(
        cause,
        Cause::TooManyElements { .. } | Cause::TooMuchWritten { .. } | Cause::TooManyWaiting { .. }
    )
}

impl Checker {
    fn new(definition: Definition, mix: u64) -> Self {
        Self {
            definition,
            state: InstanceState::new(INSTANCE),
            ids: 0,
            // An odd factor never gives the same ID twice.
            mix: mix | 1,
            open: HashMap::new(),
            elements: HashSet::new(),
            boundaries: HashSet::new(),
            started: HashMap::new(),
            ended: HashMap::new(),
            variables: BTreeMap::new(),
            interrupted: false,
            reached: Reached::default(),
        }
    }

    /// Runs `command` and returns the outcome or the cause of the error, also
    /// with how many IDs it took.
    fn execute(&self, command: &Command, limits: &CommandLimits) -> (Result<Outcome, Cause>, u64) {
        let next = Cell::new(self.ids);
        let new_id = || {
            next.set(next.get() + 1);
            Uuid::from_u128(next.get().wrapping_mul(self.mix).into())
        };
        let state = self.state.clone();
        let result = run_with_ids(&self.definition, state, command.clone(), limits, &new_id);
        (result.map_err(|error| error.cause), next.get())
    }

    /// Runs `command`, checks everything and keeps the new state. After an
    /// error, the next command starts from the old one.
    fn run(&mut self, command: &Command, limits: Option<&CommandLimits>) -> Result<(), Cause> {
        let limits = limits.unwrap_or(&ENOUGH);
        let (result, ids) = self.execute(command, limits);
        let (again, _) = self.execute(command, limits);
        assert_same(&result, &again, "the same input gives another result");
        if limits != &ENOUGH {
            let (enough, _) = self.execute(command, &ENOUGH);
            match (&result, &enough) {
                (Err(cause), Ok(enough)) if is_limit(cause) => {
                    self.check_limit_error(cause, enough);
                }
                (Err(cause), Err(_)) if is_limit(cause) => {}
                _ => assert_same(&result, &enough, "limits that are not exceeded matter"),
            }
        }
        match result {
            Ok(outcome) => {
                self.ids = ids;
                self.check(command, &outcome, limits);
                self.state = outcome.state;
                Ok(())
            }
            Err(cause) => {
                let name = format!("{cause:?}");
                let name = name.split([' ', '(']).next().unwrap_or_default();
                self.reached.add(format!("error {name}"));
                assert!(
                    !matches!(cause, Cause::NotSupported(_) | Cause::DamagedJoin),
                    "{cause}"
                );
                Err(cause)
            }
        }
    }

    /// `outcome` is that of the same command with more room.
    fn check_limit_error(&self, cause: &Cause, outcome: &Outcome) {
        let process = self.definition.process();
        let started = |event: &HistoryEvent| match event {
            HistoryEvent::ElementStarted { element, .. } => Some(*element),
            _ => None,
        };
        let started: Vec<_> = outcome.history.iter().filter_map(started).collect();
        match cause {
            // This limit also counts chosen flows that wait to be followed, if an
            // element has a choice.
            Cause::TooManyElements { max }
                if process.flows.iter().all(|flow| flow.condition.is_none())
                    && process.elements.iter().all(|e| e.default_flow.is_none()) =>
            {
                assert!(started.len() > *max, "{} are not too many", started.len());
            }
            // The room that was needed on the way is that of the new state, if
            // no paths were joined or canceled.
            Cause::TooManyWaiting { max }
                if !process.elements.iter().any(|element| {
                    matches!(
                        element.behavior,
                        Behavior::Gateway(GatewayKind::Parallel)
                            | Behavior::EndEvent(EndResult::Terminate)
                    )
                }) =>
            {
                let waiting = paths(&outcome.state);
                assert!(waiting > *max, "{waiting} are not too many");
            }
            _ => {}
        }
    }

    fn check(&mut self, command: &Command, outcome: &Outcome, limits: &CommandLimits) {
        self.check_limits(command, outcome, limits);
        self.follow_history(command, outcome);
        self.check_rows(outcome);
        self.check_joins(outcome);
        if !self.interrupted {
            self.check_paths(&outcome.state);
        }
        if outcome.state.is_running() {
            assert_eq!(outcome.state.business_key.as_deref(), Some("key"));
        } else {
            self.reached.add("ended");
            assert!(
                outcome.state == InstanceState::new(INSTANCE),
                "rows are left"
            );
            assert!(self.open.is_empty(), "elements never end: {:?}", self.open);
            assert!(self.variables.is_empty(), "variables are left");
        }
    }

    fn check_limits(&self, command: &Command, outcome: &Outcome, limits: &CommandLimits) {
        // Whatever goes on makes room for one path.
        let before = paths(&self.state).saturating_sub(1);
        let waiting = paths(&outcome.state);
        assert!(waiting <= limits.max_waiting.max(before), "{waiting} wait");
        let mut entered = 0;
        let mut written = 0;
        for event in &outcome.history {
            match event {
                HistoryEvent::ElementStarted { .. } => entered += 1,
                HistoryEvent::ElementCanceled { .. }
                | HistoryEvent::BoundaryCanceled { .. }
                | HistoryEvent::InstanceEnded => continue,
                _ => {}
            }
            written += 64;
        }
        assert!(entered <= limits.max_elements, "{entered} entered");
        assert!(written <= limits.max_written, "{written} bytes written");
        if matches!(command, Command::Cancel) {
            assert_eq!(written, 0, "canceling does more than to end");
        }
    }

    /// Follows the steps: every element starts once, then ends once or is
    /// canceled once, and nothing happens to it before or after.
    fn follow_history(&mut self, command: &Command, outcome: &Outcome) {
        let is_start = matches!(command, Command::Start(_));
        let last = outcome.history.len().saturating_sub(1);
        for (i, event) in outcome.history.iter().enumerate() {
            match event {
                HistoryEvent::InstanceStarted(_) => {
                    assert!(is_start && i == 0, "the instance starts at step {i}");
                }
                HistoryEvent::VariableSet { scope, name, value } => {
                    assert!(
                        *scope == INSTANCE || self.open.contains_key(scope),
                        "a variable of a scope that is not open"
                    );
                    self.variables.insert((*scope, name.clone()), value.clone());
                }
                HistoryEvent::ElementStarted { id, element, .. } => {
                    assert!(self.elements.insert(*id), "an ID is used twice");
                    self.open.insert(*id, *element);
                    *self.started.entry(*element).or_default() += 1;
                    let behavior = &self.definition.process().element(*element).behavior;
                    if matches!(behavior, Behavior::EndEvent(EndResult::Terminate)) {
                        assert_eq!(self.open.len(), 1, "terminate is not alone");
                        self.interrupted = true;
                        self.reached.add("terminate");
                    }
                }
                HistoryEvent::ElementEnded { id } => {
                    let element = self.close(*id);
                    *self.ended.entry(element).or_default() += 1;
                }
                HistoryEvent::ElementCanceled { id } => {
                    self.close(*id);
                    self.interrupted = true;
                    self.reached.add("canceled element");
                }
                HistoryEvent::BoundaryCanceled { id, element } => {
                    assert!(!self.elements.contains(id), "a boundary with a used ID");
                    if let Some(row) = self.state.elements.get(id) {
                        assert_eq!(row.element, *element);
                    }
                    self.interrupted = true;
                    self.reached.add("canceled boundary");
                }
                HistoryEvent::ConditionWarnings { id, .. }
                | HistoryEvent::MappingWarnings { id, .. }
                | HistoryEvent::FieldWarnings { id, .. }
                | HistoryEvent::FieldNotSet { id, .. }
                | HistoryEvent::ExternalTaskCreated { id, .. }
                | HistoryEvent::UserTaskCreated { id, .. } => {
                    assert!(
                        self.open.contains_key(id),
                        "a step of an element that is not open"
                    );
                }
                HistoryEvent::InstanceEnded => {
                    assert_eq!(i, last, "a step after the end");
                    assert!(!outcome.state.is_running(), "it ends and still runs");
                    self.variables.clear();
                }
            }
        }
        let first = outcome.history.first();
        assert_eq!(
            matches!(first, Some(HistoryEvent::InstanceStarted(_))),
            is_start
        );
        let ends = matches!(outcome.history.last(), Some(HistoryEvent::InstanceEnded));
        assert_eq!(ends, !outcome.state.is_running(), "the end is not a step");
    }

    fn close(&mut self, id: Uuid) -> ElementIdx {
        let element = self.open.remove(&id);
        self.variables.retain(|(scope, _), _| *scope != id);
        element.expect("an element ends that is not open")
    }

    /// The state holds what the history has left open, and the new IDs are new.
    fn check_rows(&mut self, outcome: &Outcome) {
        let state = &outcome.state;
        for (id, change) in &outcome.changes.elements {
            let RowChange::Insert(row) = change else {
                continue;
            };
            if command_kind(&row.kind) == Some(2) {
                assert!(self.boundaries.insert(*id), "an ID is used twice");
            }
        }
        assert!(
            self.boundaries.is_disjoint(&self.elements),
            "an ID is used twice"
        );
        let mut open = HashMap::new();
        for (id, row) in &state.elements {
            let process = self.definition.process();
            let element = process.element(row.element);
            assert_eq!(row.parent, None);
            match &row.kind {
                Kind::AsyncBefore { arrived_by } => {
                    let target = arrived_by.map(|flow| process.flow(flow).target);
                    assert_eq!(target.unwrap_or(self.definition.start()), row.element);
                }
                Kind::AsyncAfter { flow: Some(flow) } => {
                    assert_eq!(process.flow(*flow).source, row.element);
                }
                Kind::AsyncAfter { flow: None } => assert!(element.outgoing.is_empty()),
                Kind::Join { .. } | Kind::ExternalTask | Kind::UserTask => {
                    open.insert(*id, row.element);
                }
            }
            match (&element.behavior, &row.kind) {
                (Behavior::ServiceTask(_), Kind::ExternalTask)
                | (Behavior::UserTask(_), Kind::UserTask)
                | (_, Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. }) => {}
                (_, Kind::Join { .. }) => assert!(is_join(&self.definition, row.element)),
                (_, kind) => panic!("{} waits as {kind:?}", element.id),
            }
            // A terminate end event is alone, also when it waits before it.
            if matches!(element.behavior, Behavior::EndEvent(EndResult::Terminate)) {
                assert_eq!(state.elements.len(), 1, "terminate is not alone");
                self.interrupted = true;
            }
        }
        assert_eq!(self.open, open, "the history and the state do not agree");
        assert!(
            self.variables == state.variables,
            "the history and the variables do not agree"
        );
    }

    /// The rounds of each join, and what `stuck` says about them.
    fn check_joins(&mut self, outcome: &Outcome) {
        let mut joins: BTreeMap<ElementIdx, Vec<(Uuid, BTreeSet<FlowIdx>)>> = BTreeMap::new();
        for (id, row) in &outcome.state.elements {
            if let Kind::Join { arrivals } = &row.kind {
                let flows: BTreeSet<_> = arrivals.iter().copied().collect();
                assert_eq!(flows.len(), arrivals.len(), "a flow twice in one round");
                joins.entry(row.element).or_default().push((*id, flows));
            }
        }
        for (idx, rounds) in &mut joins {
            let incoming = &self.definition.process().element(*idx).incoming;
            rounds.sort_by_key(|(_, flows)| std::cmp::Reverse(flows.len()));
            for (_, flows) in rounds.iter() {
                assert!(!flows.is_empty() && flows.len() < incoming.len());
                assert!(flows.iter().all(|flow| incoming.contains(flow)));
            }
            for pair in rounds.windows(2) {
                assert!(pair[1].1.is_subset(&pair[0].1), "a round overtakes another");
                self.reached.add("several rounds");
            }
        }
        // `run_with_ids` checks when it is set.
        let Some(stuck) = &outcome.stuck else {
            return;
        };
        self.reached.add("stuck");
        assert!(
            stuck
                .joins
                .iter()
                .map(|join| join.element)
                .eq(joins.keys().copied())
        );
        for join in &stuck.joins {
            let rounds = &joins[&join.element];
            let (_, arrived) = rounds.iter().find(|(id, _)| *id == join.id).expect("a row");
            assert_eq!(arrived.len(), rounds[0].1.len(), "not the first round");
            let incoming = &self.definition.process().element(join.element).incoming;
            let missing = incoming.iter().filter(|flow| !arrived.contains(flow));
            assert!(missing.eq(&join.missing), "other flows are missing");
        }
    }

    /// No path is lost or made up: the paths that leave the elements are those
    /// that have arrived somewhere, and those that wait on the way.
    fn check_paths(&self, state: &InstanceState) {
        let process = self.definition.process();
        let count = |of: &HashMap<_, usize>, idx| of.get(&idx).copied().unwrap_or(0);
        // The rows that wait before or after an element, or at a join, by flow.
        let mut before: HashMap<FlowIdx, usize> = HashMap::new();
        let mut after: HashMap<FlowIdx, usize> = HashMap::new();
        let mut joined: HashMap<FlowIdx, usize> = HashMap::new();
        for row in state.elements.values() {
            match &row.kind {
                Kind::AsyncBefore {
                    arrived_by: Some(flow),
                } => *before.entry(*flow).or_default() += 1,
                Kind::AsyncAfter { flow: Some(flow) } => *after.entry(*flow).or_default() += 1,
                Kind::Join { arrivals } => {
                    for flow in arrivals {
                        *joined.entry(*flow).or_default() += 1;
                    }
                }
                _ => {}
            }
        }
        let get = |of: &HashMap<_, usize>, flow: &FlowIdx| of.get(flow).copied().unwrap_or(0);
        // Whether every path that leaves the source takes the flow.
        let always = |flow: &FlowIdx| {
            let sequence_flow = process.flow(*flow);
            let source = process.element(sequence_flow.source);
            match source.behavior {
                Behavior::Gateway(GatewayKind::Parallel) => true,
                Behavior::Gateway(_) => source.outgoing.len() == 1,
                _ => sequence_flow.condition.is_none() && source.default_flow != Some(*flow),
            }
        };
        // How many paths have taken a flow, as its target shows it, if it does.
        let mut taken: HashMap<FlowIdx, usize> = HashMap::new();
        for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
            let sent = |flow: &FlowIdx| {
                let ended = count(&self.ended, process.flow(*flow).source);
                always(flow).then(|| ended - get(&after, flow))
            };
            if is_join(&self.definition, idx) {
                for flow in &element.incoming {
                    let arrived = count(&self.ended, idx) + get(&joined, flow) + get(&before, flow);
                    if let Some(sent) = sent(flow) {
                        assert_eq!(arrived, sent, "paths on {}", process.flow(*flow).id);
                    }
                    taken.insert(*flow, arrived + get(&after, flow));
                }
                continue;
            }
            if element.incoming.is_empty() {
                continue;
            }
            let waiting: usize = element.incoming.iter().map(|f| get(&before, f)).sum();
            let arrived = count(&self.started, idx) + waiting;
            if let Some(sent) = element.incoming.iter().map(sent).sum::<Option<usize>>() {
                assert_eq!(arrived, sent, "paths into {}", element.id);
            }
            if let [flow] = element.incoming[..] {
                taken.insert(flow, arrived + get(&after, &flow));
            }
        }
        for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
            let flows = element.outgoing.iter();
            let flows: Option<Vec<usize>> = flows.map(|f| taken.get(f).copied()).collect();
            let Some(flows) = flows.filter(|flows| !flows.is_empty()) else {
                continue;
            };
            let ended = count(&self.ended, idx);
            let sum: usize = flows.iter().sum();
            if matches!(element.behavior, Behavior::Gateway(GatewayKind::Exclusive)) {
                assert_eq!(sum, ended, "an exclusive gateway takes one flow");
            } else {
                assert!(sum >= ended, "{} loses a path", element.id);
                // A path takes the default flow or others, never both.
                let default = element.default_flow.map_or(0, |flow| taken[&flow]);
                let others = element.outgoing.iter();
                let others = others.filter(|flow| element.default_flow != Some(**flow));
                let most = others.map(|flow| taken[flow]).max().unwrap_or(0);
                assert!(
                    default + most <= ended,
                    "{} takes too many flows",
                    element.id
                );
            }
        }
    }

    /// Tries something at random and checks that the error, if there is one, is
    /// one that it can have.
    fn attempt(&mut self, attempt: &Attempt) {
        let Attempt {
            what,
            variables,
            local_variables,
            limits,
        } = attempt;
        let limits = limits.as_ref();
        let command = |kind, id| command(kind, id, variables, local_variables);
        let is_running = self.state.is_running();
        match what {
            Try::GoOn(index) => {
                let rows = self.state.elements.iter();
                let waiting: Vec<(Uuid, usize)> = rows
                    .filter_map(|(id, row)| Some((*id, command_kind(&row.kind)?)))
                    .collect();
                if waiting.is_empty() {
                    return;
                }
                let (id, kind) = *index.get(&waiting);
                if let Err(cause) = self.run(&command(kind, id), limits) {
                    let possible = matches!(
                        cause,
                        Cause::Condition { .. } | Cause::Mapping { .. } | Cause::NoMatchingFlow
                    );
                    assert!(possible || is_limit(&cause), "{cause}");
                } else {
                    self.reached.add("went on");
                }
            }
            Try::WrongKind(index) => {
                let rows = self.state.elements.iter();
                let waiting: Vec<_> = rows
                    .map(|(id, row)| (*id, command_kind(&row.kind)))
                    .collect();
                if waiting.is_empty() {
                    return;
                }
                let (id, kind) = *index.get(&waiting);
                let result = self.run(&command(kind.unwrap_or(0) + 1, id), limits);
                assert!(matches!(result, Err(Cause::WrongKind { .. })), "{result:?}");
            }
            Try::UnknownId(kind) => {
                let id = Uuid::from_u128(u128::MAX);
                let result = self.run(&command(usize::from(*kind), id), limits);
                self.assert_not_found(&result, id, is_running);
            }
            Try::UsedId(index, kind) => {
                let used = self.elements.union(&self.boundaries).copied();
                let mut used: Vec<_> = used
                    .filter(|id| !self.state.elements.contains_key(id))
                    .collect();
                used.sort();
                if used.is_empty() {
                    return;
                }
                let id = *index.get(&used);
                let result = self.run(&command(usize::from(*kind), id), limits);
                self.assert_not_found(&result, id, is_running);
            }
            Try::StartAgain if is_running => {
                let again = start(Small::Null, Small::Null);
                let result = self.run(&again, limits);
                assert!(matches!(result, Err(Cause::AlreadyStarted)), "{result:?}");
            }
            // The ID of an ended instance is not used again.
            Try::StartAgain => {}
            Try::Cancel => self.cancel(limits),
        }
    }

    fn assert_not_found(&self, result: &Result<(), Cause>, unknown: Uuid, is_running: bool) {
        match result {
            Err(Cause::NoSuchElementInstance(id)) => assert!(is_running && *id == unknown),
            Err(Cause::NotRunning) => assert!(!is_running),
            _ => panic!("{result:?}"),
        }
    }

    /// Always works on an instance that runs, whatever the limits are.
    fn cancel(&mut self, limits: Option<&CommandLimits>) {
        let is_running = self.state.is_running();
        let result = self.run(&Command::Cancel, limits);
        if is_running {
            result.expect("it can be canceled");
            assert!(!self.state.is_running());
        } else {
            assert!(matches!(result, Err(Cause::NotRunning)), "{result:?}");
        }
    }
}

fn assert_same(one: &Result<Outcome, Cause>, other: &Result<Outcome, Cause>, message: &str) {
    match (one, other) {
        (Ok(one), Ok(other)) => assert!(one == other, "{message}"),
        // An error has no `PartialEq`.
        (Err(one), Err(other)) => assert_eq!(format!("{one:?}"), format!("{other:?}"), "{message}"),
        _ => panic!("{message}: {one:?}, {other:?}"),
    }
}

// ---- Tests ----

const NOTHING: CommandLimits = CommandLimits {
    max_elements: 0,
    max_written: 0,
    max_waiting: 0,
};

#[derive(Debug, Clone)]
struct Case {
    model: Model,
    /// The start variables.
    a: Small,
    b: Small,
    attempts: Vec<Attempt>,
    mix: u64,
}

fn case() -> impl Strategy<Value = Case> {
    (
        any_model(),
        value(),
        value(),
        prop::collection::vec(attempt(), 0..25),
        any::<u64>(),
    )
        .prop_map(|(model, a, b, attempts, mix)| Case {
            model,
            a,
            b,
            attempts,
            mix,
        })
}

fn check_case(case: &Case) -> Reached {
    let mut checker = Checker::new(case.model.definition(), case.mix);
    // Before the start, there is nothing to cancel.
    checker.cancel(None);
    if let Err(cause) = checker.run(&start(case.a, case.b), None) {
        let possible = matches!(
            cause,
            Cause::Condition { .. } | Cause::Mapping { .. } | Cause::NoMatchingFlow
        );
        assert!(possible || is_limit(&cause), "{cause}");
        assert!(!checker.state.is_running());
        return checker.reached;
    }
    for attempt in &case.attempts {
        checker.attempt(attempt);
    }
    // Canceling needs no room.
    checker.cancel(Some(&NOTHING));
    checker.reached
}

/// `PROPTEST_CASES`, or `cases`. A failing case is printed and not kept in a
/// file.
fn config(cases: u32) -> ProptestConfig {
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    match std::env::var_os("PROPTEST_CASES") {
        Some(_) => config,
        None => ProptestConfig { cases, ..config },
    }
}

proptest! {
    #![proptest_config(config(1_000))]

    #[test]
    fn random_commands_keep_the_state_the_rows_and_the_history_together(case in case()) {
        check_case(&case);
    }

    /// Whatever the order, such a process has no error, is never stuck and ends.
    #[test]
    fn a_structured_process_ends_when_its_work_is_done(
        model in structured_model(),
        (a, b) in (number(), number()),
        order in prop::collection::vec((any::<Index>(), some_values(number())), 1..30),
        mix in any::<u64>(),
    ) {
        let mut checker = Checker::new(model.definition(), mix);
        checker.run(&start(a, b), None).expect("it starts");
        // Every node waits at most three times: before, in and after it, there
        // once for each flow.
        let most = 2 * model.nodes.len() + model.flows.len();
        for (index, values) in order.iter().cycle().take(most) {
            if !checker.state.is_running() {
                break;
            }
            let rows = checker.state.elements.iter();
            let waiting: Vec<_> = rows
                .filter_map(|(id, row)| Some((*id, command_kind(&row.kind)?)))
                .collect();
            prop_assert!(!waiting.is_empty(), "it is stuck");
            let (id, kind) = *index.get(&waiting);
            let command = command(kind, id, values, &Values::new());
            checker.run(&command, None).expect("it goes on");
        }
        prop_assert!(!checker.state.is_running(), "its work is done, but it runs");
    }
}

/// The random cases are worth something only if they get everywhere. These are
/// always the same.
#[test]
fn the_random_cases_reach_everything() {
    let mut runner = TestRunner::deterministic();
    let mut reached = Reached::default();
    for _ in 0..400 {
        let tree = case().new_tree(&mut runner).expect("a case");
        for (what, count) in check_case(&tree.current()).0 {
            *reached.0.entry(what).or_default() += count;
        }
    }
    for what in [
        "went on",
        "ended",
        "stuck",
        "several rounds",
        "terminate",
        "canceled element",
        "canceled boundary",
        "error AlreadyStarted",
        "error Condition",
        "error Mapping",
        "error NoMatchingFlow",
        "error NoSuchElementInstance",
        "error NotRunning",
        "error TooManyElements",
        "error TooManyWaiting",
        "error TooMuchWritten",
        "error WrongKind",
    ] {
        let count = reached.0.get(what).copied().unwrap_or_default();
        assert!(count >= 5, "{what}: {count} in {reached:?}");
    }
}

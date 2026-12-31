//! Random processes and commands, and what must be true after each of them. The
//! file that includes this one also has `mod common`.

// Not every test file uses all of it.
#![allow(dead_code)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use crate::common::{INSTANCE, cancel_part, definition, run_with_ids};
use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, DueCycle, ElementInstance, HistoryEvent,
    InstanceState, JobKind, JobRow, Kind, Outcome, RowChange, Start,
};
use agata_engine::variable::{Variable, VariableValue};
use agata_model::model::{Behavior, ElementIdx, EndResult, FlowIdx, GatewayKind};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use uuid::Uuid;

/// A place in a list whose length is not known yet, see [`pick`]. A plain number,
/// so that a printed case can become a normal test.
fn any_index() -> impl Strategy<Value = usize> {
    0..1_000_usize
}

fn pick<T>(index: usize, items: &[T]) -> &T {
    &items[index % items.len()]
}

// ---- Processes ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Task,
    Manual,
    Throw,
    Timer,
    User,
    External,
    /// A send task, a message throw event and a message end event, which wait
    /// for a worker.
    Send,
    Message,
    MessageEnd,
    /// A receive task and a message catch event, which wait for a message.
    Receive,
    Catch,
    Parallel,
    Exclusive,
    End,
    Terminate,
    /// Attached to an activity; only from [`with_events`].
    Event(Event),
}

/// A boundary event with a timer or a message. No flow leads to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Event {
    /// The node to which it is attached.
    activity: usize,
    interrupts: bool,
    /// Whether it has a cycle, which is over after two times.
    repeats: bool,
    /// It waits for a message, not for a time.
    message: bool,
}

#[derive(Debug, Clone)]
struct Node {
    kind: NodeKind,
    before: bool,
    after: bool,
    /// Only used for tasks and timers.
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
pub struct Model {
    /// Whether the start event has `asyncBefore` and `asyncAfter`.
    start: (bool, bool),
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
    "x: ${c + 1}",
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
            // An end event has no outputs.
            .filter(|parameter| self.kind != NodeKind::MessageEnd || !parameter.starts_with('>'))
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
        // `definition` puts it where it belongs.
        let message_of_node = format!(r#"<bpmn:message id="M{id}" name="m{id}"/>"#);
        match self.kind {
            NodeKind::Receive => format!(
                r#"{message_of_node}<bpmn:receiveTask {attributes} messageRef="M{id}">{io}</bpmn:receiveTask>"#
            ),
            NodeKind::Catch => format!(
                r#"{message_of_node}<bpmn:intermediateCatchEvent {attributes}>{io}<bpmn:messageEventDefinition messageRef="M{id}"/></bpmn:intermediateCatchEvent>"#
            ),
            NodeKind::Task => format!("<bpmn:task {attributes}>{io}</bpmn:task>"),
            NodeKind::Manual => format!("<bpmn:manualTask {attributes}>{io}</bpmn:manualTask>"),
            NodeKind::Throw => format!("<bpmn:intermediateThrowEvent {attributes}/>"),
            NodeKind::Timer => format!(
                "<bpmn:intermediateCatchEvent {attributes}>{io}<bpmn:timerEventDefinition><bpmn:timeDuration>PT1M</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>"
            ),
            NodeKind::User => format!(
                r#"<bpmn:userTask {attributes} camunda:assignee="demo" camunda:candidateUsers="u1,u2">{io}</bpmn:userTask>"#
            ),
            NodeKind::External => format!(
                r#"<bpmn:serviceTask {attributes} camunda:type="external" camunda:topic="t">{io}</bpmn:serviceTask>"#
            ),
            NodeKind::Send => format!(
                r#"<bpmn:sendTask {attributes} camunda:type="external" camunda:topic="t">{io}</bpmn:sendTask>"#
            ),
            NodeKind::Message => format!(
                r#"<bpmn:intermediateThrowEvent {attributes}>{io}<bpmn:messageEventDefinition camunda:type="external" camunda:topic="t"/></bpmn:intermediateThrowEvent>"#
            ),
            NodeKind::MessageEnd => format!(
                r#"<bpmn:endEvent {attributes}>{io}<bpmn:messageEventDefinition camunda:type="external" camunda:topic="t"/></bpmn:endEvent>"#
            ),
            NodeKind::Parallel => format!("<bpmn:parallelGateway {attributes}/>"),
            NodeKind::Exclusive => format!("<bpmn:exclusiveGateway {attributes}/>"),
            NodeKind::Event(event) => {
                let Event {
                    activity,
                    interrupts,
                    repeats,
                    message,
                } = event;
                let trigger = match (message, repeats) {
                    (true, _) => format!(
                        r#"<bpmn:messageEventDefinition messageRef="M{id}"/>{message_of_node}"#
                    ),
                    (_, true) => "<bpmn:timerEventDefinition><bpmn:timeCycle>R2/PT1M</bpmn:timeCycle></bpmn:timerEventDefinition>".into(),
                    (_, false) => "<bpmn:timerEventDefinition><bpmn:timeDuration>PT1M</bpmn:timeDuration></bpmn:timerEventDefinition>".into(),
                };
                format!(
                    r#"<bpmn:boundaryEvent {attributes} attachedToRef="N{activity}" cancelActivity="{interrupts}">{trigger}</bpmn:boundaryEvent>"#
                )
            }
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
    pub fn definition(&self) -> Definition {
        let default = |node| {
            let leaves = |flow: &usize| self.flows[*flow].from == node;
            self.defaults.iter().copied().find(leaves)
        };
        let (before, after) = self.start;
        let mut body = format!(
            r#"<bpmn:startEvent id="N0" camunda:asyncBefore="{before}" camunda:asyncAfter="{after}"/>"#
        );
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

fn boundaries() -> impl Strategy<Value = (bool, bool)> {
    (prop::bool::weighted(0.15), prop::bool::weighted(0.15))
}

fn node(kind: impl Strategy<Value = NodeKind>) -> impl Strategy<Value = Node> {
    let parameters = prop::collection::vec(prop::sample::select(PARAMETERS), 0..3);
    (
        kind,
        boundaries(),
        prop_oneof![3 => Just(Vec::new()), 1 => parameters],
    )
        .prop_map(|(kind, (before, after), parameters)| {
            use NodeKind::{Event, Exclusive, Parallel, Terminate, Throw};
            let has_io = !matches!(
                kind,
                Throw | Parallel | Exclusive | NodeKind::End | Terminate | Event(_)
            );
            Node {
                kind,
                before,
                after,
                parameters: if has_io { parameters } else { Vec::new() },
            }
        })
}

/// `models` with up to three boundary events. If they are `structured`, one that interrupts
/// goes on where its activity does, and the others have a path that ends at once. So such a
/// process still ends.
fn with_events(
    models: impl Strategy<Value = Model>,
    structured: bool,
) -> impl Strategy<Value = Model> {
    let event = (
        any_index(),
        (any::<bool>(), any::<bool>(), prop::bool::weighted(0.4)),
        boundaries(),
        prop::option::weighted(0.8, any_index()),
    );
    let events = prop_oneof![
        3 => Just(Vec::new()),
        2 => prop::collection::vec(event, 1..4),
    ];
    (models, events).prop_map(move |(mut model, events)| {
        use NodeKind::{External, Manual, Parallel, Receive, Send, Task, User};
        let nodes = model.nodes.len();
        let is = |n: usize, kinds: &[NodeKind]| kinds.contains(&model.nodes[n - 1].kind);
        let waits = (1..=nodes).filter(|n| is(*n, &[User, External, Send, Receive]));
        // Those that never wait are rare here: their events never fire.
        let activities: Vec<usize> = waits
            .chain((1..=nodes).filter(|n| is(*n, &[Task, Manual])).take(1))
            .collect();
        if activities.is_empty() {
            return model;
        }
        for (activity, (mut interrupts, repeats, message), (before, after), to) in events {
            let activity = *pick(activity, &activities);
            let mut to = to.map(|to| to % nodes + 1);
            if structured {
                let mut flows = model.flows.iter();
                let next = flows.find(|flow| flow.from == activity).map(|flow| flow.to);
                // One more flow into a parallel gateway makes it wait for one more path.
                interrupts &= next.is_some_and(|n| model.nodes[n - 1].kind != Parallel);
                to = next.filter(|_| interrupts);
            }
            model.nodes.push(Node {
                kind: NodeKind::Event(Event {
                    activity,
                    interrupts,
                    repeats: repeats && !message,
                    message,
                }),
                before,
                after,
                parameters: Vec::new(),
            });
            let from = model.nodes.len();
            model.flows.extend(to.map(|to| Flow {
                from,
                to,
                condition: None,
            }));
        }
        model
    })
}

pub fn any_model() -> impl Strategy<Value = Model> {
    with_events(plain_model(), false)
}

pub fn tangled_model() -> impl Strategy<Value = Model> {
    with_events(tangled_plain_model(), false)
}

/// Any process: every node can be reached, and flows can go back, join and split
/// anywhere, also twice between the same nodes.
fn plain_model() -> impl Strategy<Value = Model> {
    let kind = prop_oneof![
        2 => Just(NodeKind::Task),
        1 => Just(NodeKind::Manual),
        1 => Just(NodeKind::Throw),
        1 => Just(NodeKind::Timer),
        4 => Just(NodeKind::User),
        4 => Just(NodeKind::External),
        1 => Just(NodeKind::Send),
        1 => Just(NodeKind::Message),
        1 => Just(NodeKind::MessageEnd),
        1 => Just(NodeKind::Receive),
        1 => Just(NodeKind::Catch),
        9 => Just(NodeKind::Parallel),
        3 => Just(NodeKind::Exclusive),
        1 => Just(NodeKind::End),
        1 => Just(NodeKind::Terminate),
    ];
    let condition = || prop::option::weighted(0.15, prop::sample::select(CONDITIONS));
    // The flow to a node, one that leaves it if it needs one, and its default.
    let links = (
        any_index(),
        condition(),
        any_index(),
        prop::bool::weighted(0.9),
    );
    let extra = (any_index(), any_index(), condition());
    (
        prop::collection::vec((node(kind), links), 1..12),
        prop::collection::vec(extra, 0..12),
        boundaries(),
    )
        .prop_map(|(linked, extra, start)| {
            let nodes: Vec<Node> = linked.iter().map(|(node, _)| node.clone()).collect();
            let is_end = |n: &usize| {
                use NodeKind::{End, MessageEnd, Terminate};
                *n > 0 && matches!(nodes[n - 1].kind, End | MessageEnd | Terminate)
            };
            let mut flows = Vec::new();
            for (i, (_, (from, condition, ..))) in linked.iter().enumerate() {
                let sources: Vec<usize> = (0..=i).filter(|n| !is_end(n)).collect();
                flows.push(Flow {
                    from: *pick(*from, &sources),
                    to: i + 1,
                    condition: *condition,
                });
            }
            let sources: Vec<usize> = (0..=nodes.len()).filter(|n| !is_end(n)).collect();
            for (from, to, condition) in extra {
                flows.push(Flow {
                    from: *pick(from, &sources),
                    to: to % nodes.len() + 1,
                    condition,
                });
            }
            let mut defaults = Vec::new();
            for n in 0..=nodes.len() {
                let kind = n.checked_sub(1).map(|i| nodes[i].kind);
                let is_gateway = matches!(kind, Some(NodeKind::Parallel | NodeKind::Exclusive));
                let next = |n: usize| linked[n.saturating_sub(1)].1.2 % nodes.len() + 1;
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
                let can_have_default = !matches!(
                    kind,
                    None | Some(
                        NodeKind::Throw | NodeKind::Message | NodeKind::Timer | NodeKind::Catch
                    )
                );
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
                start,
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
    fn parallel_depth(&self) -> usize {
        let deepest = |parts: &[Self]| parts.iter().map(Self::parallel_depth).max();
        match self {
            Self::Leaf(_) => 0,
            Self::Sequence(parts) => deepest(parts).unwrap_or(0),
            Self::Split(split, parts, _) => {
                usize::from(split.kind == NodeKind::Parallel) + deepest(parts).unwrap_or(0)
            }
        }
    }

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

/// A process of nested blocks without loops, in which nothing can fail if it has
/// no parameters, and how
/// deep its parallel splits are nested.
fn structured_model(with_parameters: bool) -> impl Strategy<Value = (Model, usize)> {
    let leaf = prop::sample::select(vec![
        NodeKind::Task,
        NodeKind::Task,
        NodeKind::User,
        NodeKind::User,
        NodeKind::External,
        NodeKind::External,
        NodeKind::Send,
        NodeKind::Message,
        NodeKind::Timer,
        NodeKind::Receive,
        NodeKind::Catch,
    ]);
    // Parameters could change `a` and `b` to something that fails.
    let leaf = node(leaf).prop_map(move |mut node| {
        if !with_parameters {
            node.parameters.clear();
        }
        Block::Leaf(node)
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
    let last = prop::sample::select(vec![NodeKind::End, NodeKind::End, NodeKind::MessageEnd]);
    (block, boundaries(), last).prop_map(|(block, start, end_kind)| {
        let mut model = Model {
            start,
            nodes: Vec::new(),
            flows: Vec::new(),
            defaults: Vec::new(),
        };
        let last = block.add(&mut model, 0, None);
        let end = Block::Leaf(Node {
            kind: end_kind,
            before: false,
            after: false,
            parameters: Vec::new(),
        });
        end.add(&mut model, last, None);
        (model, block.parallel_depth())
    })
}

/// A structured process with some flows and terminate end events more. Unlike in
/// [`plain_model`], its joins often get all their paths, also again in a loop.
fn tangled_plain_model() -> impl Strategy<Value = Model> {
    let condition = prop::option::weighted(0.4, prop::sample::select(CONDITIONS));
    let extra = (any_index(), any_index(), condition);
    (
        structured_model(true),
        prop::collection::vec(extra, 0..4),
        prop::collection::vec((any_index(), boundaries()), 0..3),
    )
        .prop_map(|((mut model, _), extra, terminates)| {
            // The last node is the end event.
            let nodes = model.nodes.len() - 1;
            let add = |model: &mut Model, from: usize, to: usize, condition: Option<_>| {
                let condition = match model.nodes[from - 1].kind {
                    NodeKind::Parallel => None,
                    // A gateway that has joined only: its flow has no condition.
                    NodeKind::Exclusive
                        if model.defaults.iter().all(|f| model.flows[*f].from != from) =>
                    {
                        return;
                    }
                    NodeKind::Exclusive => condition.or(Some(CONDITIONS[0])),
                    _ => condition,
                };
                model.flows.push(Flow {
                    from,
                    to,
                    condition,
                });
            };
            for (from, to, condition) in extra {
                add(&mut model, from % nodes + 1, to % nodes + 1, condition);
            }
            for (from, (before, after)) in terminates {
                model.nodes.push(Node {
                    kind: NodeKind::Terminate,
                    before,
                    after,
                    parameters: Vec::new(),
                });
                let to = model.nodes.len();
                add(&mut model, from % nodes + 1, to, None);
            }
            model
        })
}

// ---- Commands ----

/// What to try next, whatever waits then.
#[derive(Debug, Clone)]
enum Try {
    /// Something that can go on.
    GoOn(usize),
    /// The wrong command for something that waits.
    WrongKind(usize),
    UnknownId(u8),
    /// An ID of an element or boundary that has gone on.
    UsedId(usize, u8),
    StartAgain,
    Cancel,
    /// One of those that wait, with everything in it and attached to it.
    CancelElement(usize),
    /// Puts the first one into the second one.
    Nest(usize, usize),
}

#[derive(Debug, Clone)]
struct Attempt {
    what: Try,
    variables: Values,
    local_variables: Values,
    /// Smaller than [`ENOUGH`].
    limits: Option<CommandLimits>,
}

static ENOUGH: LazyLock<CommandLimits> = LazyLock::new(|| CommandLimits {
    max_elements: 200,
    max_written: 1024 * 1024,
    max_waiting: 200,
    max_instance_variables: 1024 * 1024,
    ..CommandLimits::default()
});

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
        // Small when much can be written, or the other limit is always first.
        max_instance_variables: (60 - written) * 8,
        ..CommandLimits::default()
    })
}

/// `parts` also cancels parts of the instance.
fn attempt(parts: bool) -> impl Strategy<Value = Attempt> {
    let parts = u32::from(parts);
    let what = prop_oneof![
        24 => any_index().prop_map(Try::GoOn),
        2 => any_index().prop_map(Try::WrongKind),
        1 => any::<u8>().prop_map(Try::UnknownId),
        2 => (any_index(), any::<u8>()).prop_map(|(index, kind)| Try::UsedId(index, kind)),
        1 => Just(Try::StartAgain),
        1 => Just(Try::Cancel),
        3 * parts => any_index().prop_map(Try::CancelElement),
        16 * parts => (any_index(), any_index())
            .prop_map(|(inner, outer)| Try::Nest(inner, outer)),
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

/// The command of a kind from 0 to 4.
fn command(kind: usize, id: Uuid, values: &Values, local: &Values) -> Command {
    match kind % 5 {
        0 => Command::CompleteExternalTask {
            element_instance: id,
            variables: variables(values),
            local_variables: variables(local),
        },
        1 => Command::CompleteUserTask {
            element_instance: id,
            variables: variables(values),
        },
        2 => Command::ContinueAsync {
            element_instance: id,
        },
        3 => Command::FireTimer {
            element_instance: id,
            due: None,
        },
        _ => Command::ReceiveMessage {
            element_instance: id,
            variables: variables(values),
            local_variables: variables(local),
        },
    }
}

/// The kind of [`command`] that `waiting` goes on with.
fn command_kind(waiting: &Kind) -> Option<usize> {
    match waiting {
        Kind::ExternalTask => Some(0),
        Kind::UserTask => Some(1),
        Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. } => Some(2),
        Kind::Timer => Some(3),
        Kind::Message => Some(4),
        Kind::Join { .. } => None,
    }
}

// ---- Invariants ----

/// What the random cases have reached, so that a test can see that they are not
/// all alike.
#[derive(Debug, Default, Clone)]
pub struct Reached(pub BTreeMap<String, usize>);

impl Reached {
    pub fn add(&mut self, what: impl Into<String>) {
        *self.0.entry(what.into()).or_default() += 1;
    }
}

/// One instance over all its commands.
pub struct Checker {
    pub definition: Definition,
    state: InstanceState,
    /// The number of IDs so far, and the factor that mixes their order.
    ids: u64,
    mix: u64,
    /// The elements that have started and neither ended nor been canceled.
    open: HashMap<Uuid, ElementIdx>,
    /// IDs of elements that have ever started, and of boundaries ever stored.
    elements: HashSet<Uuid>,
    boundaries: HashSet<Uuid>,
    /// IDs of events that have ever waited. They keep them when they fire.
    events: HashSet<Uuid>,
    /// What the jobs of the timers have for the next repetition.
    cycles: HashMap<Uuid, DueCycle>,
    started: HashMap<ElementIdx, usize>,
    ended: HashMap<ElementIdx, usize>,
    /// By replaying the history.
    variables: BTreeMap<(Uuid, String), Variable>,
    /// Paths were dropped, so [`check_paths`](Self::check_paths) cannot count.
    interrupted: bool,
    /// No more paths than this can go through the process, if it has no loops.
    most_paths: Option<usize>,
    /// The flows from outside into each group of elements that is a loop.
    loops: Vec<(BTreeSet<ElementIdx>, Vec<FlowIdx>)>,
    pub reached: Reached,
    /// Of all commands that had no error, in order.
    pub outcomes: Vec<Outcome>,
    pub nested: Vec<Nested>,
}

/// A row that got another place between two commands.
pub struct Nested {
    /// The number of the outcomes before it.
    pub before: usize,
    pub inner: Uuid,
    pub parent: Option<Uuid>,
}

/// What the checker lets the core do.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Do(Command),
    /// Cancels one element with everything in it and attached to it.
    CancelElement(Uuid),
}

impl Step {
    /// The element instance that goes on.
    fn goes_on(&self) -> Option<Uuid> {
        match self {
            Self::Do(
                Command::CompleteExternalTask {
                    element_instance, ..
                }
                | Command::CompleteUserTask {
                    element_instance, ..
                }
                | Command::ContinueAsync { element_instance }
                | Command::FireTimer {
                    element_instance, ..
                }
                | Command::ReceiveMessage {
                    element_instance, ..
                },
            ) => Some(*element_instance),
            Self::Do(Command::Start(_) | Command::Cancel) | Self::CancelElement(_) => None,
        }
    }

    fn is_cancel(&self) -> bool {
        matches!(self, Self::Do(Command::Cancel) | Self::CancelElement(_))
    }
}

/// `found`, and what is in one of them or attached to it, until nothing is new.
fn with_inner(state: &InstanceState, mut found: BTreeSet<Uuid>) -> BTreeSet<Uuid> {
    loop {
        let rows = state.elements.iter();
        let inner = rows.filter(|(_, row)| {
            let mut outer = [row.parent, row.attached_to].into_iter().flatten();
            outer.any(|outer| found.contains(&outer))
        });
        let more: Vec<_> = inner.map(|(id, _)| *id).collect();
        let before = found.len();
        found.extend(more);
        if found.len() == before {
            return found;
        }
    }
}

fn everything_with(state: &InstanceState, id: Uuid) -> BTreeSet<Uuid> {
    with_inner(state, [id].into())
}

/// Without the scope itself; `None` is the process instance.
fn everything_in(state: &InstanceState, scope: Option<Uuid>) -> BTreeSet<Uuid> {
    let rows = state.elements.iter();
    let first = rows.filter(|(_, row)| scope.is_none() || row.parent == scope);
    with_inner(state, first.map(|(id, _)| *id).collect())
}

fn is_join(definition: &Definition, idx: ElementIdx) -> bool {
    let element = definition.process().element(idx);
    matches!(element.behavior, Behavior::Gateway(GatewayKind::Parallel))
        && element.incoming.len() > 1
}

/// The boundary events of an activity.
fn events_of(definition: &Definition, activity: ElementIdx) -> Vec<ElementIdx> {
    let all = (0..).map(ElementIdx).zip(&definition.process().elements);
    let events = all.filter(|(_, element)| {
        let event = element.behavior.boundary();
        event.is_some_and(|event| event.attached_to == activity)
    });
    events.map(|(idx, _)| idx).collect()
}

/// Whether the row is an event that has not fired. The history does not know it.
fn is_event(row: &ElementInstance) -> bool {
    row.attached_to.is_some()
}

fn is_boundary(state: &InstanceState, id: &Uuid) -> bool {
    let row = state.elements.get(id);
    row.is_some_and(|row| command_kind(&row.kind) == Some(2))
}

/// The elements behind `from`, also behind its events.
fn reachable(definition: &Definition, from: ElementIdx) -> BTreeSet<ElementIdx> {
    let process = definition.process();
    let mut found = BTreeSet::new();
    let mut next = vec![from];
    while let Some(idx) = next.pop() {
        let flows = process.element(idx).outgoing.iter();
        let targets = flows.map(|flow| process.flow(*flow).target);
        for target in targets.chain(events_of(definition, idx)) {
            if found.insert(target) {
                next.push(target);
            }
        }
    }
    found
}

/// Groups of elements that a path can go through again and again.
fn loops(definition: &Definition) -> Vec<(BTreeSet<ElementIdx>, Vec<FlowIdx>)> {
    let process = definition.process();
    let all = (0..).map(ElementIdx).take(process.elements.len());
    let behind: BTreeMap<_, _> = all.map(|idx| (idx, reachable(definition, idx))).collect();
    let mut loops: Vec<(BTreeSet<ElementIdx>, Vec<FlowIdx>)> = Vec::new();
    for (idx, reached) in &behind {
        if !reached.contains(idx) || loops.iter().any(|(group, _)| group.contains(idx)) {
            continue;
        }
        let back = reached.iter().filter(|other| behind[*other].contains(idx));
        let group: BTreeSet<_> = back.copied().collect();
        let incoming = group.iter().flat_map(|idx| &process.element(*idx).incoming);
        let outside = incoming.filter(|flow| !group.contains(&process.flow(**flow).source));
        let outside = outside.copied().collect();
        loops.push((group, outside));
    }
    loops
}

/// How many paths take a flow, all flows together, if every element is left on
/// all its flows and no join waits. `None` if there is a loop, or an event that can receive
/// messages without end.
fn most_paths(definition: &Definition) -> Option<usize> {
    let mut behaviors = definition.process().elements.iter().map(|e| &e.behavior);
    let is_endless =
        |of: &Behavior| of.message().is_some() && of.boundary().is_some_and(|e| !e.interrupts);
    if !loops(definition).is_empty() || behaviors.any(is_endless) {
        return None;
    }
    fn into(definition: &Definition, idx: ElementIdx) -> usize {
        let process = definition.process();
        if idx == definition.start() {
            return 1;
        }
        if let Some(event) = process.element(idx).behavior.boundary() {
            // No cycle fires more often.
            return into(definition, event.attached_to).saturating_mul(2);
        }
        let incoming = process.element(idx).incoming.iter();
        let paths = incoming.map(|flow| into(definition, process.flow(*flow).source));
        paths.fold(0, usize::saturating_add)
    }
    let flows = definition.process().flows.iter();
    let events = (0..).map(ElementIdx).zip(&definition.process().elements);
    let events = events.filter(|(_, element)| element.behavior.boundary().is_some());
    let paths = flows
        .map(|flow| flow.source)
        .chain(events.map(|(idx, _)| idx))
        .map(|idx| into(definition, idx));
    Some(paths.fold(1, usize::saturating_add))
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
        Cause::TooManyElements { .. }
            | Cause::TooMuchWritten { .. }
            | Cause::TooManyWaiting { .. }
            | Cause::TooManyVariables { .. }
    )
}

impl Checker {
    fn new(definition: Definition, mix: u64) -> Self {
        Self {
            most_paths: most_paths(&definition),
            loops: loops(&definition),
            definition,
            state: InstanceState::new(INSTANCE),
            ids: 0,
            // An odd factor never gives the same ID twice.
            mix: mix | 1,
            open: HashMap::new(),
            elements: HashSet::new(),
            boundaries: HashSet::new(),
            events: HashSet::new(),
            cycles: HashMap::new(),
            started: HashMap::new(),
            ended: HashMap::new(),
            variables: BTreeMap::new(),
            interrupted: false,
            reached: Reached::default(),
            outcomes: Vec::new(),
            nested: Vec::new(),
        }
    }

    /// Runs `command` and returns the outcome or the cause of the error, also
    /// with how many IDs it took.
    fn execute(&self, step: &Step, limits: &CommandLimits) -> (Result<Outcome, Cause>, u64) {
        let next = Cell::new(self.ids);
        let new_id = || {
            next.set(next.get() + 1);
            Uuid::from_u128(next.get().wrapping_mul(self.mix).into())
        };
        let state = self.state.clone();
        let result = match step {
            Step::Do(command) => {
                let mut command = command.clone();
                if let Command::FireTimer {
                    element_instance,
                    due,
                } = &mut command
                {
                    *due = self.cycles.get(element_instance).cloned();
                }
                run_with_ids(&self.definition, state, command, limits, &new_id)
            }
            Step::CancelElement(id) => cancel_part(&self.definition, state, *id, limits),
        };
        (result.map_err(|error| error.cause), next.get())
    }

    /// Runs `command`, checks everything and keeps the new state. After an
    /// error, the next command starts from the old one.
    fn run(&mut self, step: &Step, limits: Option<&CommandLimits>) -> Result<(), Cause> {
        let limits = limits.unwrap_or(&ENOUGH);
        let (result, ids) = self.execute(step, limits);
        let (again, _) = self.execute(step, limits);
        assert_same(&result, &again, "the same input gives another result");
        if *limits != *ENOUGH {
            let (enough, _) = self.execute(step, &ENOUGH);
            match (&result, &enough) {
                (Err(cause), Ok(enough)) if is_limit(cause) => {
                    self.check_limit_error(step, cause, enough);
                }
                // The other error comes later, so there is nothing to compare.
                (Err(cause), Err(_)) if is_limit(cause) => self.reached.add("limit not checked"),
                _ => assert_same(&result, &enough, "limits that are not exceeded matter"),
            }
        }
        match result {
            Ok(outcome) => {
                self.ids = ids;
                self.check(step, &outcome, limits);
                self.state = outcome.state.clone();
                self.outcomes.push(outcome);
                Ok(())
            }
            Err(cause) => {
                let name = format!("{cause:?}");
                let name = name.split([' ', '(']).next().unwrap_or_default();
                self.reached.add(format!("error {name}"));
                if is_limit(&cause) && *limits == *ENOUGH {
                    let enough = |most| most <= ENOUGH.max_elements.min(ENOUGH.max_waiting);
                    assert!(
                        !self.most_paths.is_some_and(enough),
                        "{cause}, without a loop"
                    );
                    self.reached.add("limit in a loop");
                }
                if let Cause::LeftBehind(id) = &cause {
                    // Or it is new, and its scope was a join that this command completed.
                    if let Some(row) = self.state.elements.get(id) {
                        // Only what goes on or is a join can end and leave it behind.
                        let ends = |outer: &Uuid| {
                            let row = self.state.elements.get(outer);
                            step.goes_on() == Some(*outer)
                                || row.is_some_and(|row| matches!(row.kind, Kind::Join { .. }))
                        };
                        let mut outer = [row.parent, row.attached_to].into_iter().flatten();
                        assert!(outer.any(|outer| ends(&outer)), "{cause}");
                    }
                }
                assert!(
                    !matches!(cause, Cause::NotSupported(_) | Cause::DamagedJoin),
                    "{cause}"
                );
                Err(cause)
            }
        }
    }

    /// Whether the command needs more than the limit in `cause`. `outcome` is that
    /// of the same command with more room.
    ///
    /// What it needs on the way is not always known exactly, but never more than
    /// what is counted here. Without joins, choices, variables and tasks, it is
    /// exact.
    fn check_limit_error(&mut self, step: &Step, cause: &Cause, outcome: &Outcome) {
        let process = self.definition.process();
        let mut elements = self.open.clone();
        let (mut started, mut chosen, mut steps, mut texts) = (0, 0, 0, 0);
        // Paths that begin to wait. At a join, all but the last one.
        let mut begin = 0;
        let mut joins = BTreeSet::new();
        for event in &outcome.history {
            steps += 1;
            match event {
                HistoryEvent::ElementStarted { id, element, .. } => {
                    elements.insert(*id, *element);
                    started += 1;
                    if is_join(&self.definition, *element) {
                        joins.insert(*id);
                    }
                    let behavior = &process.element(*element).behavior;
                    if behavior.timer().is_some() {
                        begin += 1;
                        // Its job.
                        texts += 1;
                    }
                    if behavior.message().is_some() {
                        let events = events_of(&self.definition, *element).len();
                        begin += 1 + events;
                        // Its row and name, and what the events have.
                        texts += 2 + 2 * events;
                    }
                }
                HistoryEvent::ElementEnded { id } => {
                    let element = process.element(elements[id]);
                    if is_join(&self.definition, elements[id]) {
                        joins.insert(*id);
                    }
                    // Chosen flows that wait to be followed, if not all are chosen.
                    let has_condition = |f: &FlowIdx| process.flow(*f).condition.is_some();
                    let has_choice = element.default_flow.is_some()
                        || element.outgoing.iter().any(has_condition);
                    if has_choice && !matches!(element.behavior, Behavior::Gateway(_)) {
                        chosen += element.outgoing.len() - 1;
                    }
                }
                HistoryEvent::ExternalTaskCreated { id, .. }
                | HistoryEvent::UserTaskCreated { id, .. } => {
                    let events = events_of(&self.definition, elements[id]).len();
                    begin += 1 + events;
                    // Its row, and at most four short texts, twice. The jobs of the events
                    // with their cycles.
                    texts += 9 + 2 * events;
                }
                // The row, and at most four values and keys, twice.
                HistoryEvent::VariableSet { .. } => texts += 10,
                HistoryEvent::ConditionWarnings { warnings, .. }
                | HistoryEvent::MappingWarnings { warnings, .. }
                | HistoryEvent::FieldWarnings { warnings, .. } => {
                    let sizes = warnings
                        .iter()
                        .map(|warning| 2 + warning.message.len() / 64);
                    texts += sizes.sum::<usize>();
                }
                HistoryEvent::InstanceStarted(_) => texts += 1,
                HistoryEvent::ElementCanceled { id } => {
                    steps -= 1;
                    // Paths can have arrived there before.
                    if is_join(&self.definition, elements[id]) {
                        joins.insert(*id);
                    }
                }
                HistoryEvent::BoundaryCanceled { id, .. } => {
                    steps -= 1;
                    let is_new = usize::from(!self.state.elements.contains_key(id));
                    begin += is_new;
                    // Its job.
                    texts += is_new;
                }
                HistoryEvent::InstanceEnded | HistoryEvent::FieldNotSet { .. } => {}
            }
        }
        if step
            .goes_on()
            .is_some_and(|id| self.cycles.contains_key(&id))
        {
            // The next repetition. It can be gone again, and nothing names it then.
            begin += 1;
            texts += 2;
        }
        for (id, change) in &outcome.changes.elements {
            match change {
                RowChange::Insert(row) if command_kind(&row.kind) == Some(2) => {
                    begin += 1;
                    // Its job.
                    texts += 1;
                }
                RowChange::Update(_) => {
                    joins.insert(*id);
                }
                _ => {}
            }
        }
        for id in &joins {
            let arrivals = |state: &InstanceState| match state.elements.get(id).map(|e| &e.kind) {
                Some(Kind::Join { arrivals }) => Some(arrivals.len()),
                _ => None,
            };
            let idx = elements[id];
            let all = process.element(idx).incoming.len() - 1;
            let now = arrivals(&outcome.state).unwrap_or(all);
            begin += now - arrivals(&self.state).unwrap_or(0);
            // The first change of a row counts its arrivals, whose IDs are short.
            texts += now / 16;
        }
        match cause {
            Cause::TooManyElements { max } => {
                assert!(
                    started > *max || chosen > *max,
                    "{started} are not too many"
                );
                self.reached.add("checked TooManyElements");
            }
            Cause::TooManyWaiting { max } => {
                let most = self.paths_that_stay(step) + begin;
                assert!(begin > 0 && most > *max, "{most} are not too many");
                self.reached.add("checked TooManyWaiting");
            }
            Cause::TooMuchWritten { max } => {
                let most = 64 * (steps + begin + texts);
                assert!(most > *max, "{most} bytes are not too many");
                self.reached.add("checked TooMuchWritten");
            }
            Cause::TooManyVariables { max, .. } => {
                let size = outcome.state.variables_size();
                let most = self.state.variables_size().max(*max);
                assert!(size > most, "{size} bytes of variables are not too many");
                self.reached.add("checked TooManyVariables");
            }
            _ => unreachable!("not a limit"),
        }
    }

    fn check(&mut self, step: &Step, outcome: &Outcome, limits: &CommandLimits) {
        self.check_limits(step, outcome, limits);
        self.check_canceled(step, outcome);
        self.follow_history(step, outcome);
        self.check_rows(step, outcome);
        self.check_events(step, outcome);
        self.check_joins(outcome);
        if !self.interrupted {
            self.check_paths(&outcome.state);
            self.reached.add("checked paths");
        }
        if outcome.state.is_running() {
            assert_eq!(outcome.state.business_key.as_deref(), Some("key"));
        } else {
            if !step.is_cancel() {
                self.reached.add("ended by itself");
            }
            assert!(
                outcome.state == InstanceState::new(INSTANCE),
                "rows are left"
            );
            assert!(self.open.is_empty(), "elements never end: {:?}", self.open);
            assert!(self.variables.is_empty(), "variables are left");
        }
    }

    fn check_limits(&self, step: &Step, outcome: &Outcome, limits: &CommandLimits) {
        let before = self.paths_that_stay(step);
        let waiting = paths(&outcome.state);
        assert!(waiting <= limits.max_waiting.max(before), "{waiting} wait");
        let before = self.state.variables_size();
        let size = outcome.state.variables_size();
        assert!(
            size <= limits.max_instance_variables.max(before),
            "{size} bytes of variables"
        );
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
        if step.is_cancel() {
            assert_eq!(written, 0, "canceling does more than to end");
        }
    }

    /// Whatever goes on makes room for one path, except an event that waits on.
    fn paths_that_stay(&self, step: &Step) -> usize {
        let goes_on = usize::from(!self.waits_on(step));
        paths(&self.state).saturating_sub(goes_on)
    }

    /// Whether the event of this step waits for the next message in the same row.
    fn waits_on(&self, step: &Step) -> bool {
        let row = step.goes_on().and_then(|id| self.state.elements.get(&id));
        row.is_some_and(|row| is_event(row) && row.kind == Kind::Message)
            && self.interrupted_by(step).is_none()
    }

    /// The activity that ends with this step, because its event interrupts it.
    fn interrupted_by(&self, step: &Step) -> Option<Uuid> {
        let row = self.state.elements.get(&step.goes_on()?)?;
        let element = self.definition.process().element(row.element);
        let event = element.behavior.boundary()?;
        row.attached_to.filter(|_| event.interrupts)
    }

    /// A new activity waits with all its events. One that fires starts, or waits before
    /// itself, and has its next repetition if it has one.
    fn check_events(&mut self, step: &Step, outcome: &Outcome) {
        let new = |id: &Uuid| !self.state.elements.contains_key(id);
        let rows = &outcome.state.elements;
        for (id, row) in rows.iter().filter(|(id, _)| new(id)) {
            let waits = matches!(
                row.kind,
                Kind::ExternalTask | Kind::UserTask | Kind::Message
            );
            if waits && !is_event(row) {
                let events = rows.values().filter(|event| event.attached_to == Some(*id));
                let mut waiting: Vec<_> = events.map(|event| event.element).collect();
                waiting.sort();
                assert_eq!(waiting, events_of(&self.definition, row.element));
                if waiting.len() > 1 {
                    self.reached.add("several events at an activity");
                }
                if row.parent.is_some() && !waiting.is_empty() {
                    self.reached.add("events in a scope");
                }
            }
        }
        for (id, change) in &outcome.changes.jobs {
            if let RowChange::Insert(JobRow {
                kind:
                    JobKind::Timer {
                        at,
                        repeat: Some(repeat),
                        ..
                    },
                retry_cycle,
                priority,
            }) = change
            {
                let due = DueCycle {
                    repeat: repeat.clone(),
                    planned_at: *at,
                    retry_cycle: retry_cycle.clone(),
                    priority: *priority,
                };
                self.cycles.insert(*id, due);
            }
        }
        // The activity ends without its events, too.
        if let Some(id) = step.goes_on() {
            let mut old = self.state.elements.values();
            if old.any(|row| row.attached_to == Some(id)) {
                self.reached.add("an activity ends before its event");
            }
        }
        let Some(id) = step
            .goes_on()
            .filter(|id| is_event(&self.state.elements[id]))
        else {
            return;
        };
        let row = &self.state.elements[&id];
        // One that waits on keeps its ID, and what it starts has a new one.
        let waits_on = self.waits_on(step);
        let starts = |event: &HistoryEvent| matches!(event, HistoryEvent::ElementStarted { id: started, element, .. } if *element == row.element && (*started == id) != waits_on);
        let starts = outcome.history.iter().filter(|event| starts(event)).count();
        let asynchrony = self.definition.process().element(row.element).asynchrony;
        assert_eq!(starts, usize::from(!asynchrony.before), "it does not go on");
        let activity = row.attached_to.expect("an event");
        let next = |other: &&ElementInstance| {
            other.element == row.element && other.attached_to == Some(activity)
        };
        let next = rows.values().filter(next).count();
        if self.interrupted_by(step).is_some() {
            assert!(!rows.contains_key(&activity), "the activity is still there");
            assert_eq!(next, 0);
            self.reached.add("an event interrupts");
        } else if waits_on {
            assert_eq!(next, usize::from(rows.contains_key(&activity)));
            assert_eq!(next, usize::from(rows.contains_key(&id)));
            self.reached.add("an event waits on");
        } else if next > 0 {
            assert_eq!(next, 1);
            assert!(self.cycles.contains_key(&id));
            self.reached.add("an event repeats");
        } else {
            self.reached.add("an event fires beside its activity");
        }
    }

    /// Each row of the old state that has to go is named once, except the one that goes on
    /// and the joins that were completed before, and nothing else is. No event is named that
    /// has not fired.
    fn check_canceled(&mut self, step: &Step, outcome: &Outcome) {
        let process = self.definition.process();
        let is_terminate = |idx: ElementIdx| {
            let behavior = &process.element(idx).behavior;
            matches!(behavior, Behavior::EndEvent(EndResult::Terminate))
        };
        let mut terminates = false;
        let mut canceled_elements = Vec::new();
        let mut canceled_boundaries = Vec::new();
        let mut ended = HashSet::new();
        for event in &outcome.history {
            match event {
                HistoryEvent::ElementStarted { element, .. } => {
                    terminates |= is_terminate(*element)
                }
                HistoryEvent::ElementEnded { id } => {
                    ended.insert(*id);
                }
                HistoryEvent::ElementCanceled { id } => canceled_elements.push(*id),
                HistoryEvent::BoundaryCanceled { id, .. } => canceled_boundaries.push(*id),
                _ => {}
            }
        }
        // Or it waits before it.
        let mut rows = outcome.state.elements.iter();
        terminates |= rows
            .any(|(id, row)| is_terminate(row.element) && !self.state.elements.contains_key(id));
        // Everything in the scope of the terminate end event, or in what is canceled.
        let mut expected = match step {
            Step::Do(Command::Cancel) => everything_in(&self.state, None),
            Step::CancelElement(id) => everything_with(&self.state, *id),
            Step::Do(_) if terminates => everything_in(&self.state, self.scope_of(step)),
            Step::Do(_) => BTreeSet::new(),
        };
        if let Some(activity) = self.interrupted_by(step) {
            expected.extend(everything_with(&self.state, activity));
        }
        if let Step::CancelElement(id) = step {
            self.count_part(*id, &expected, outcome);
        }
        expected.retain(|id| !is_event(&self.state.elements[id]));
        let goes_on = step.goes_on();
        let times = |canceled: &[Uuid], id| canceled.iter().filter(|other| *other == id).count();
        for (id, row) in &self.state.elements {
            let is_boundary = command_kind(&row.kind) == Some(2);
            let (here, there) = if is_boundary {
                (&canceled_boundaries, &canceled_elements)
            } else {
                (&canceled_elements, &canceled_boundaries)
            };
            assert_eq!(times(there, id), 0, "canceled as something else");
            let is_done =
                goes_on == Some(*id) || matches!(row.kind, Kind::Join { .. }) && ended.contains(id);
            let is_expected = expected.contains(id) && !is_done;
            assert_eq!(
                times(here, id),
                usize::from(is_expected),
                "not canceled once"
            );
        }
        if !terminates {
            let all = canceled_elements.iter().chain(&canceled_boundaries);
            assert_eq!(all.count(), expected.len(), "something else is canceled");
        } else {
            let named = self.state.elements.values().filter(|row| !is_event(row));
            if expected.len() < named.count() {
                self.reached.add("terminate leaves other scopes");
            }
            for id in &canceled_elements {
                let row = self.state.elements.get(id);
                let is_join = row.is_some_and(|row| matches!(row.kind, Kind::Join { .. }));
                let what = if is_join { "join" } else { "element" };
                self.reached
                    .add(format!("terminate cancels an open {what}"));
            }
            for _ in &canceled_boundaries {
                self.reached.add("terminate cancels an open boundary");
            }
        }
    }

    /// What the canceled parts were like.
    fn count_part(&mut self, id: Uuid, canceled: &BTreeSet<Uuid>, outcome: &Outcome) {
        let rows = &self.state.elements;
        let kind = match rows[&id].kind {
            Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. } => "a boundary",
            Kind::Join { .. } => "a join",
            Kind::ExternalTask => "an external task",
            Kind::UserTask => "a user task",
            _ if is_event(&rows[&id]) => "an event",
            Kind::Message => "a receiver",
            Kind::Timer => "a timer",
        };
        self.reached.add(format!("part: {kind}"));
        let is = |place: fn(&ElementInstance) -> Option<Uuid>| {
            canceled
                .iter()
                .any(|other| *other != id && place(&rows[other]).is_some())
        };
        for (what, reached) in [
            ("part: with others inside", is(|row| row.parent)),
            ("part: with others attached", is(|row| row.attached_to)),
            (
                "part: with a grandchild",
                canceled.iter().any(|other| {
                    let parent = rows[other].parent.filter(|_| *other != id);
                    parent.is_some_and(|parent| parent != id && canceled.contains(&parent))
                }),
            ),
            (
                "part: variables",
                self.state
                    .variables
                    .keys()
                    .any(|(scope, _)| canceled.contains(scope)),
            ),
            ("part: the instance goes on", outcome.state.is_running()),
            ("part: the instance ends", !outcome.state.is_running()),
            ("part: only joins are left", outcome.stuck.is_some()),
        ] {
            if reached {
                self.reached.add(what);
            }
        }
    }

    /// The scope that the step works in.
    fn scope_of(&self, step: &Step) -> Option<Uuid> {
        step.goes_on()
            .and_then(|id| self.state.elements.get(&id)?.parent)
    }

    /// Follows the steps: every element starts once, then ends once or is
    /// canceled once, and nothing happens to it before or after.
    fn follow_history(&mut self, step: &Step, outcome: &Outcome) {
        let is_start = matches!(step, Step::Do(Command::Start(_)));
        let scope = self.scope_of(step);
        let last = outcome.history.len().saturating_sub(1);
        // Then no path is lost: the one of the event goes on in its place.
        let replaced = self.interrupted_by(step);
        // One command has one scope until there are subprocesses.
        let mut is_terminated = false;
        for (i, event) in outcome.history.iter().enumerate() {
            match event {
                HistoryEvent::InstanceStarted(_) => {
                    assert!(is_start && i == 0, "the instance starts at step {i}");
                }
                HistoryEvent::VariableSet { scope, name, value } => {
                    let mut later = outcome.history[i..].iter();
                    // Of an event with a boundary before it, which can be gone again.
                    let at_boundary = is_boundary(&outcome.state, scope)
                        || later.any(|event| matches!(event, HistoryEvent::BoundaryCanceled { id, .. } if id == scope));
                    if at_boundary {
                        self.reached.add("local variables at a boundary");
                    }
                    assert!(
                        *scope == INSTANCE || self.open.contains_key(scope) || at_boundary,
                        "a variable of a scope that is not open"
                    );
                    self.variables.insert((*scope, name.clone()), value.clone());
                }
                HistoryEvent::ElementStarted {
                    id,
                    element,
                    parent,
                } => {
                    assert_eq!(*parent, scope, "it starts in another scope");
                    assert!(!is_terminated, "it starts after terminate");
                    assert!(self.elements.insert(*id), "an ID is used twice");
                    self.open.insert(*id, *element);
                    *self.started.entry(*element).or_default() += 1;
                    let behavior = &self.definition.process().element(*element).behavior;
                    if matches!(behavior, Behavior::EndEvent(EndResult::Terminate)) {
                        let inside = everything_in(&self.state, scope);
                        let old = &self.state.elements;
                        let others = self.open.keys().filter(|other| *other != id);
                        let mut left = others
                            .filter(|other| inside.contains(other) || !old.contains_key(other));
                        assert_eq!(left.next(), None, "terminate is not alone");
                        self.interrupted = true;
                        self.reached.add("terminate");
                        is_terminated = true;
                    }
                }
                HistoryEvent::ElementEnded { id } => {
                    let idx = self.close(*id);
                    let ended = self.ended.entry(idx).or_default();
                    *ended += 1;
                    let process = self.definition.process();
                    let element = process.element(idx);
                    if is_join(&self.definition, idx) {
                        self.reached.add("join completed");
                        if *ended > 1 {
                            self.reached.add("join completed again");
                        }
                    }
                    let has_condition = |f: &FlowIdx| process.flow(*f).condition.is_some();
                    if element.outgoing.iter().any(has_condition) {
                        self.reached.add("conditions");
                    }
                    if !element.io.inputs.is_empty() {
                        self.reached.add("inputs");
                    }
                    if !element.io.outputs.is_empty() {
                        self.reached.add("outputs");
                    }
                }
                HistoryEvent::ElementCanceled { id } => {
                    self.close(*id);
                    self.interrupted |= replaced != Some(*id);
                }
                HistoryEvent::BoundaryCanceled { id, element } => {
                    assert!(!self.elements.contains(id), "a boundary with a used ID");
                    match self.state.elements.get(id) {
                        Some(row) => assert_eq!(row.element, *element),
                        // It came and went within the command.
                        None => assert!(self.boundaries.insert(*id), "an ID is used twice"),
                    }
                    self.interrupted = true;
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
                    self.check_end(step, outcome);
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
        assert_eq!(ends, outcome.end.is_some());
    }

    /// What is known of the end: the variables of the instance as the history has
    /// left them, and which of them this command has set.
    fn check_end(&mut self, step: &Step, outcome: &Outcome) {
        let end = outcome.end.as_ref().expect("an end");
        self.forget_boundaries(&outcome.state);
        let left = self.variables.iter();
        let left = left.map(|((scope, name), value)| {
            assert_eq!(*scope, INSTANCE, "a variable of a task is left");
            (name.clone(), value.clone())
        });
        assert!(end.variables == left.collect(), "other final variables");
        let set = outcome.history.iter().filter_map(|event| match event {
            HistoryEvent::VariableSet { scope, name, .. } if *scope == INSTANCE => {
                Some(name.clone())
            }
            _ => None,
        });
        assert_eq!(end.changed, set.collect(), "other changed variables");
        let is_start = matches!(step, Step::Do(Command::Start(_)));
        assert_eq!(end.started.is_some(), is_start);
        assert_eq!(end.canceled, *step == Step::Do(Command::Cancel));
        assert_eq!(end.element.is_none(), end.canceled);
        if end.changed.len() < end.variables.len() && !end.canceled {
            self.reached.add("ended with an unchanged variable");
        }
        if !end.changed.is_empty() {
            self.reached.add("ended with a changed variable");
        }
    }

    /// The history does not say when a boundary goes on, and takes its variables along.
    fn forget_boundaries(&mut self, state: &InstanceState) {
        let boundaries = &self.boundaries;
        self.variables.retain(|(scope, _), _| {
            !boundaries.contains(scope) || state.elements.contains_key(scope)
        });
    }

    fn close(&mut self, id: Uuid) -> ElementIdx {
        let element = self.open.remove(&id);
        self.variables.retain(|(scope, _), _| *scope != id);
        element.expect("an element ends that is not open")
    }

    /// The state holds what the history has left open, and the new IDs are new.
    fn check_rows(&mut self, step: &Step, outcome: &Outcome) {
        let state = &outcome.state;
        let scope = self.scope_of(step);
        for (id, change) in &outcome.changes.elements {
            let RowChange::Insert(row) = change else {
                continue;
            };
            if command_kind(&row.kind) == Some(2) {
                assert!(self.boundaries.insert(*id), "an ID is used twice");
            }
            if is_event(row) {
                assert!(!self.elements.contains(id), "an ID is used twice");
                assert!(self.events.insert(*id), "an ID is used twice");
            }
        }
        self.forget_boundaries(state);
        assert!(
            self.boundaries.is_disjoint(&self.events),
            "an ID is used twice"
        );
        assert!(
            self.boundaries.is_disjoint(&self.elements),
            "an ID is used twice"
        );
        let mut open = HashMap::new();
        for (id, row) in &state.elements {
            let process = self.definition.process();
            let element = process.element(row.element);
            let old = self.state.elements.get(id);
            let boundary = element.behavior.boundary();
            match old {
                Some(old) => {
                    let place = (old.parent, old.attached_to);
                    assert_eq!((row.parent, row.attached_to), place, "another place");
                }
                None => {
                    assert_eq!(row.parent, scope, "another scope");
                    let waits =
                        boundary.filter(|_| matches!(row.kind, Kind::Timer | Kind::Message));
                    let activity = row.attached_to.map(|id| state.elements[&id].element);
                    assert_eq!(activity, waits.map(|event| event.attached_to));
                }
            }
            for outer in [row.parent, row.attached_to].into_iter().flatten() {
                assert!(state.elements.contains_key(&outer), "left behind");
            }
            match &row.kind {
                Kind::AsyncBefore { arrived_by } => {
                    let target = arrived_by.map(|flow| process.flow(flow).target);
                    let first = boundary.map_or(self.definition.start(), |_| row.element);
                    assert_eq!(target.unwrap_or(first), row.element);
                }
                Kind::AsyncAfter { flow: Some(flow) } => {
                    assert_eq!(process.flow(*flow).source, row.element);
                }
                Kind::AsyncAfter { flow: None } => assert!(element.outgoing.is_empty()),
                Kind::Timer | Kind::Message if is_event(row) => {}
                Kind::Join { .. }
                | Kind::ExternalTask
                | Kind::UserTask
                | Kind::Timer
                | Kind::Message => {
                    open.insert(*id, row.element);
                }
            }
            match (&element.behavior, &row.kind) {
                (behavior, Kind::ExternalTask) if behavior.external_task().is_some() => {
                    let what = match behavior {
                        Behavior::SendTask(_) => Some("a send task waits"),
                        Behavior::MessageThrowEvent(_) => Some("a throw event waits"),
                        Behavior::EndEvent(_) => Some("an end event waits"),
                        _ => None,
                    };
                    if let Some(what) = what.filter(|_| old.is_none()) {
                        self.reached.add(what);
                    }
                }
                (Behavior::UserTask(_), Kind::UserTask)
                | (_, Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. }) => {}
                (Behavior::IntermediateCatchEvent(_) | Behavior::BoundaryEvent(_), Kind::Timer) => {
                }
                (behavior, Kind::Message) if behavior.message().is_some() => {}
                (_, Kind::Join { .. }) => assert!(is_join(&self.definition, row.element)),
                (_, kind) => panic!("{} waits as {kind:?}", element.id),
            }
            if !self.state.elements.contains_key(id) && command_kind(&row.kind) == Some(2) {
                if is_join(&self.definition, row.element) {
                    self.reached.add("boundary at a join");
                }
                if row.kind == (Kind::AsyncBefore { arrived_by: None }) {
                    let what = boundary.map_or("the start", |_| "an event");
                    self.reached.add(format!("boundary before {what}"));
                }
            }
            // A terminate end event is alone in its scope, also when it waits before it.
            if old.is_none() && matches!(element.behavior, Behavior::EndEvent(EndResult::Terminate))
            {
                let inside = everything_in(state, scope);
                assert_eq!(inside, [*id].into(), "terminate is not alone");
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
    fn check_paths(&mut self, state: &InstanceState) {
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
        // The first path has started the process, or waits before it.
        let at_start = |row: &ElementInstance| {
            row.element == self.definition.start()
                && row.kind == Kind::AsyncBefore { arrived_by: None }
        };
        let waits = state.elements.values().filter(|row| at_start(row)).count();
        let started = count(&self.started, self.definition.start());
        assert_eq!(started + waits, 1, "the first path is lost");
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
        // How many paths have arrived by a flow, or taken it, if that is known: from
        // its target, or else from its source.
        let mut observed: HashMap<FlowIdx, usize> = HashMap::new();
        let mut arrived_at: HashMap<ElementIdx, usize> = HashMap::new();
        let all = || (0..).map(ElementIdx).zip(&process.elements);
        for (idx, element) in all().filter(|(_, element)| !element.incoming.is_empty()) {
            if is_join(&self.definition, idx) {
                for flow in &element.incoming {
                    let arrived = count(&self.ended, idx) + get(&joined, flow) + get(&before, flow);
                    observed.insert(*flow, arrived + get(&after, flow));
                }
                continue;
            }
            let waiting: usize = element.incoming.iter().map(|f| get(&before, f)).sum();
            let arrived = count(&self.started, idx) + waiting;
            arrived_at.insert(idx, arrived);
            if let [flow] = element.incoming[..] {
                observed.insert(flow, arrived + get(&after, &flow));
            }
        }
        let ended = |flow: &FlowIdx| count(&self.ended, process.flow(*flow).source);
        let known = |flow: &FlowIdx| match always(flow) {
            true => Some(ended(flow)),
            false => observed.get(flow).copied(),
        };
        for (flow, taken) in &observed {
            let id = &process.flow(*flow).id;
            if always(flow) {
                assert_eq!(*taken, ended(flow), "paths on {id}");
            }
            assert!(*taken <= ended(flow), "too many paths on {id}");
        }

        // Where several flows meet without a join, only their sum is known. If one
        // of them is a choice, this gives bounds.
        let mut met = 0;
        for (idx, arrived) in &arrived_at {
            let element = process.element(*idx);
            let (mut least, mut most) = (0, 0);
            for flow in &element.incoming {
                let waiting = get(&after, flow);
                assert!(waiting <= ended(flow), "too many paths after an element");
                least += known(flow).map_or(0, |taken| taken - waiting);
                most += known(flow).unwrap_or_else(|| ended(flow)) - waiting;
            }
            assert!(
                (least..=most).contains(arrived),
                "{arrived} paths into {}, not {least} to {most}",
                element.id
            );
            // By flows whose number of paths is not known, and so is the target.
            met += arrived - least;
        }

        // The same from the sources: what a choice has sent to such places.
        let (mut least, mut most) = (0, 0);
        let mut has_unknown = false;
        for (idx, element) in all().filter(|(_, element)| !element.outgoing.is_empty()) {
            let ended = count(&self.ended, idx);
            let is_known = |flow: &&FlowIdx| known(flow).is_some();
            let (seen, unseen): (Vec<_>, Vec<_>) = element.outgoing.iter().partition(is_known);
            let sum: usize = seen.iter().filter_map(&known).sum();
            let waiting: usize = unseen.iter().map(|flow| get(&after, flow)).sum();
            let is_exclusive =
                matches!(element.behavior, Behavior::Gateway(GatewayKind::Exclusive));
            if unseen.is_empty() {
                if is_exclusive {
                    assert_eq!(sum, ended, "an exclusive gateway takes one flow");
                    continue;
                }
                assert!(sum >= ended, "{} loses a path", element.id);
                // A path takes the default flow or others, never both.
                let default = element.default_flow.and_then(|flow| known(&flow));
                let others = element.outgoing.iter();
                let others = others.filter(|flow| element.default_flow != Some(**flow));
                let most = others.filter_map(known).max().unwrap_or(0);
                assert!(
                    default.unwrap_or(0) + most <= ended,
                    "{} takes too many flows",
                    element.id
                );
                continue;
            }
            has_unknown = true;
            // Every path takes at least one flow.
            least += ended.saturating_sub(sum).saturating_sub(waiting);
            if is_exclusive {
                assert!(
                    sum + waiting <= ended,
                    "an exclusive gateway takes one flow"
                );
                most += ended - sum - waiting;
            } else {
                most += unseen.len() * ended - waiting;
            }
        }
        assert!(
            (least..=most).contains(&met),
            "{met} paths meet behind a choice, not {least} to {most}"
        );
        if has_unknown && most > 0 {
            let what = if least == most {
                "exactly"
            } else {
                "with bounds"
            };
            self.reached
                .add(format!("checked paths behind a choice {what}"));
        }
    }

    /// Counts a loop once if a path has come back in it: some element has started
    /// more often than paths can have come from outside.
    fn count_loops(&mut self) {
        let process = self.definition.process();
        let count = |of: &HashMap<_, usize>, idx| of.get(&idx).copied().unwrap_or(0);
        for (group, outside) in &self.loops {
            let sources = outside.iter().map(|flow| process.flow(*flow).source);
            let from_outside: usize = sources.map(|idx| count(&self.ended, idx)).sum();
            // An event can fire more often than its activity starts.
            let has_event = |idx| process.element(idx).behavior.boundary().is_some();
            if !group.iter().any(|idx| has_event(*idx))
                && group
                    .iter()
                    .any(|idx| count(&self.started, *idx) > from_outside)
            {
                self.reached.add("loop");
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
        let command = |kind, id| Step::Do(command(kind, id, variables, local_variables));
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
                let (id, kind) = *pick(*index, &waiting);
                if let Err(cause) = self.run(&command(kind, id), limits) {
                    let possible = matches!(
                        cause,
                        Cause::Condition { .. } | Cause::Mapping { .. } | Cause::NoMatchingFlow
                    );
                    // `run` has checked it.
                    let left_behind = matches!(cause, Cause::LeftBehind(_));
                    assert!(possible || left_behind || is_limit(&cause), "{cause}");
                } else {
                    self.reached.add("went on");
                    if kind == 3 {
                        self.reached.add("timer fired");
                    }
                    if kind == 4 {
                        self.reached.add("message received");
                    }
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
                let (id, kind) = *pick(*index, &waiting);
                let result = self.run(&command(kind.unwrap_or(0) + 1, id), limits);
                assert!(matches!(result, Err(Cause::WrongKind { .. })), "{result:?}");
            }
            Try::UnknownId(kind) => {
                let id = Uuid::from_u128(u128::MAX);
                let result = self.run(&command(usize::from(*kind), id), limits);
                self.assert_not_found(&result, id, is_running);
            }
            Try::UsedId(index, kind) => {
                let used = self.elements.iter().chain(&self.boundaries);
                let used = used.chain(&self.events).copied();
                let mut used: Vec<_> = used
                    .filter(|id| !self.state.elements.contains_key(id))
                    .collect();
                used.sort();
                used.dedup();
                if used.is_empty() {
                    return;
                }
                let id = *pick(*index, &used);
                let result = self.run(&command(usize::from(*kind), id), limits);
                self.assert_not_found(&result, id, is_running);
            }
            Try::StartAgain if is_running => {
                let again = Step::Do(start(Small::Null, Small::Null));
                let result = self.run(&again, limits);
                assert!(matches!(result, Err(Cause::AlreadyStarted)), "{result:?}");
            }
            // The ID of an ended instance is not used again.
            Try::StartAgain => {}
            Try::Cancel => self.cancel(limits),
            Try::CancelElement(index) => {
                let ids: Vec<_> = self.state.elements.keys().copied().collect();
                if !ids.is_empty() {
                    let step = Step::CancelElement(*pick(*index, &ids));
                    self.run(&step, limits).expect("it can be canceled");
                }
            }
            Try::Nest(inner, outer) => self.nest(*inner, *outer),
        }
    }

    /// Puts something that waits into something else, as the scopes of M5 will do. No
    /// command does it yet. An activity stays where its events are, and a terminate end event
    /// that waits stays alone.
    fn nest(&mut self, inner: usize, outer: usize) {
        let rows = &self.state.elements;
        let terminates = |row: &ElementInstance| {
            let element = self.definition.process().element(row.element);
            matches!(element.behavior, Behavior::EndEvent(EndResult::Terminate))
        };
        let is_attached = |id: &Uuid| rows[id].attached_to.is_some();
        let has_attached = |id: &Uuid| rows.values().any(|row| row.attached_to == Some(*id));
        let alone = rows
            .keys()
            .filter(|id| !is_attached(id) && !has_attached(id) && !terminates(&rows[id]));
        let alone: Vec<_> = alone.copied().collect();
        if alone.is_empty() {
            return;
        }
        let inner = *pick(inner, &alone);
        let inside = everything_with(&self.state, inner);
        let is_closed = |id: &Uuid| {
            let mut rows = rows.values();
            rows.any(|row| row.parent == Some(*id) && terminates(row))
        };
        let others = rows
            .keys()
            .filter(|id| !inside.contains(id) && !is_attached(id) && !is_closed(id));
        let others: Vec<_> = others.copied().collect();
        if others.is_empty() {
            return;
        }
        let outer = *pick(outer, &others);
        let parent = Some(outer);
        if let Some(row) = self.state.elements.get_mut(&inner) {
            row.parent = parent;
        }
        self.nested.push(Nested {
            before: self.outcomes.len(),
            inner,
            parent,
        });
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
        let result = self.run(&Step::Do(Command::Cancel), limits);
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

// ---- Cases ----

pub static NOTHING: LazyLock<CommandLimits> = LazyLock::new(|| CommandLimits {
    max_elements: 0,
    max_written: 0,
    max_waiting: 0,
    max_instance_variables: 0,
    ..CommandLimits::default()
});

#[derive(Debug, Clone)]
pub struct Case {
    model: Model,
    /// The start variables.
    a: Small,
    b: Small,
    attempts: Vec<Attempt>,
    mix: u64,
}

pub fn case() -> impl Strategy<Value = Case> {
    (
        prop_oneof![any_model(), tangled_model()],
        value(),
        value(),
        prop::collection::vec(attempt(false), 0..80),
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

/// Cases with scopes and attached events, whose parts are canceled.
pub fn nested_case() -> impl Strategy<Value = Case> {
    (
        prop_oneof![
            1 => any_model(),
            1 => tangled_model(),
            3 => with_events(structured_model(true).prop_map(|(model, _)| model), false),
        ],
        number(),
        number(),
        prop::collection::vec(attempt(true), 10..60),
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

pub fn check_case(case: &Case) -> Reached {
    run_case(case).reached
}

pub fn run_case(case: &Case) -> Checker {
    let mut checker = Checker::new(case.model.definition(), case.mix);
    // Before the start, there is nothing to cancel.
    checker.cancel(None);
    if let Err(cause) = checker.run(&Step::Do(start(case.a, case.b)), None) {
        let possible = matches!(
            cause,
            Cause::Condition { .. } | Cause::Mapping { .. } | Cause::NoMatchingFlow
        );
        assert!(possible || is_limit(&cause), "{cause}");
        assert!(!checker.state.is_running());
        return checker;
    }
    checker.reached.add("started");
    if checker.most_paths.is_some() {
        checker.reached.add("without loops");
    }
    for attempt in &case.attempts {
        checker.attempt(attempt);
    }
    // Canceling needs no room.
    checker.count_loops();
    checker.cancel(Some(&NOTHING));
    checker
}

/// An order of commands for a process that must end.
#[derive(Debug, Clone)]
pub struct Structured {
    model: Model,
    parallel_depth: usize,
    a: Small,
    b: Small,
    /// What goes on next, and with which variables; again from the first one if
    /// there are too few.
    order: Vec<(usize, Values)>,
    mix: u64,
}

pub fn structured() -> impl Strategy<Value = Structured> {
    (
        structured_model(false)
            .prop_flat_map(|(model, depth)| (with_events(Just(model), true), Just(depth))),
        number(),
        number(),
        prop::collection::vec((any_index(), some_values(number())), 1..30),
        any::<u64>(),
    )
        .prop_map(|((model, parallel_depth), a, b, order, mix)| Structured {
            model,
            parallel_depth,
            a,
            b,
            order,
            mix,
        })
}

pub fn check_structured(case: &Structured) -> Reached {
    run_structured(case).reached
}

pub fn run_structured(case: &Structured) -> Checker {
    let model = &case.model;
    let mut checker = Checker::new(model.definition(), case.mix);
    checker
        .run(&Step::Do(start(case.a, case.b)), None)
        .expect("it starts");
    // Every node waits at most once before it and once in it, and after it once
    // for each flow. The start event is one more. An event fires at most twice.
    let most = 2 * (2 * (model.nodes.len() + 1) + model.flows.len());
    let mut received: HashMap<Uuid, usize> = HashMap::new();
    for (index, values) in case.order.iter().cycle().take(most) {
        if !checker.state.is_running() {
            break;
        }
        let rows = checker.state.elements.iter();
        let waiting: Vec<_> = rows
            .filter(|(id, _)| received.get(id) != Some(&2))
            .filter_map(|(id, row)| Some((*id, command_kind(&row.kind)?)))
            .collect();
        assert!(!waiting.is_empty(), "it is stuck");
        if waiting.len() > 2 {
            checker.reached.add("three wait");
        }
        let (id, kind) = *pick(*index, &waiting);
        *received.entry(id).or_default() += usize::from(kind == 4);
        let command = command(kind, id, values, &Values::new());
        checker.run(&Step::Do(command), None).expect("it goes on");
    }
    assert!(!checker.state.is_running(), "its work is done, but it runs");
    match case.parallel_depth {
        0 => {}
        1 => checker.reached.add("parallel split"),
        _ => checker.reached.add("nested parallel splits"),
    }
    checker
}

pub const REACH_CASES: usize = 3_000;

/// Prints the case if a check of it fails: `reach` does not use the runner of
/// proptest, which does that otherwise.
struct PrintOnFailure<'a, T: std::fmt::Debug>(&'a T);

impl<T: std::fmt::Debug> Drop for PrintOnFailure<'_, T> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("The case that fails: {:#?}", self.0);
        }
    }
}

/// What [`REACH_CASES`] cases reach. They are always the same.
pub fn reach<S: Strategy>(strategy: S, check: impl Fn(&S::Value) -> Reached) -> Reached {
    reach_in(REACH_CASES, strategy, check)
}

/// What the first `cases` of them reach.
pub fn reach_in<S: Strategy>(
    cases: usize,
    strategy: S,
    check: impl Fn(&S::Value) -> Reached,
) -> Reached {
    let mut runner = TestRunner::deterministic();
    let mut reached = Reached::default();
    for _ in 0..cases {
        let tree = strategy.new_tree(&mut runner).expect("a case");
        let case = tree.current();
        let _print = PrintOnFailure(&case);
        for (what, count) in check(&case).0 {
            *reached.0.entry(what).or_default() += count;
        }
    }
    println!("{reached:#?}");
    reached
}

pub fn assert_reached(reached: &Reached, least: &[(&str, usize)]) {
    for (what, least) in least {
        let count = reached.0.get(*what).copied().unwrap_or_default();
        assert!(count >= *least, "{what}: {count}, not {least}");
    }
}

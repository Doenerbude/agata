//! Running commands of the core on small models.

// Not every test file uses all of it.
#![allow(dead_code)]

use std::cell::Cell;
use std::collections::BTreeMap;

use agata_engine::Clock;
use agata_engine::core::{
    Changes, Command, CommandLimits, Ctx, Definition, DefinitionError, ElementInstance,
    ExecutionError, HistoryEvent, InstanceState, Kind, Outcome, RowChange, cancel_element, execute,
};
use agata_engine::expr::ExprOptions;
use agata_model::{CompiledProcess, ParseOptions, parse_bpmn};
use jiff::Timestamp;
use uuid::Uuid;

/// Not one of the IDs that a command gets.
pub const INSTANCE: Uuid = Uuid::from_u128(1 << 64);
pub const NOW: &str = "2026-01-15T12:00:00Z";

/// The only process of a document with `body` inside.
pub fn parse(body: &str) -> CompiledProcess {
    parse_process("", body)
}

/// [`parse`] with more `attributes` on the process. The elements `bpmn:message` in `body` go
/// where they belong, before the process.
pub fn parse_process(attributes: &str, body: &str) -> CompiledProcess {
    let mut options = ParseOptions::default();
    options.limits.max_flow_elements = 30_000;
    let mut messages = String::new();
    let mut body = body.to_owned();
    while let Some(at) = body.find("<bpmn:message ") {
        let end = at + body[at..].find("/>").expect("an empty element") + 2;
        messages.extend(body.drain(at..end));
    }
    let xml = format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">{messages}
<bpmn:process id="P" isExecutable="true" {attributes}>{body}</bpmn:process></bpmn:definitions>"#
    );
    let mut parsed = parse_bpmn(xml.as_bytes(), &options).expect("a valid model");
    parsed.processes.remove(0)
}

pub fn try_definition(body: &str) -> Result<Definition, DefinitionError> {
    Definition::new(parse(body), &ExprOptions::default()).map(|(definition, _)| definition)
}

pub fn definition(body: &str) -> Definition {
    try_definition(body).expect("an executable process")
}

/// Sequence flows from pairs such as `S>A`, with IDs from `f0` on.
pub fn flows(pairs: &str) -> String {
    pairs
        .split_whitespace()
        .enumerate()
        .map(|(i, pair)| {
            let (from, to) = pair.split_once('>').expect("a pair");
            format!(r#"<bpmn:sequenceFlow id="f{i}" sourceRef="{from}" targetRef="{to}"/>"#)
        })
        .collect()
}

/// A clock that nobody may read twice in one command.
pub struct OnceClock(std::sync::atomic::AtomicBool);

impl OnceClock {
    pub fn new() -> Self {
        Self(false.into())
    }
}

impl Clock for OnceClock {
    fn now(&self) -> Timestamp {
        let again = self.0.swap(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!again, "the clock was read twice");
        NOW.parse().expect("a timestamp")
    }
}

pub fn run_with(
    definition: &Definition,
    state: InstanceState,
    command: Command,
    limits: &CommandLimits,
) -> Result<Outcome, ExecutionError> {
    // The state has the IDs of earlier commands.
    let used = state.elements.keys().map(Uuid::as_u128).max();
    let next = Cell::new(used.unwrap_or_default());
    let new_id = || {
        next.set(next.get() + 1);
        Uuid::from_u128(next.get())
    };
    run_with_ids(definition, state, command, limits, &new_id)
}

/// [`run_with`] with IDs from the caller, which can also be new ones over
/// several commands.
pub fn run_with_ids(
    definition: &Definition,
    state: InstanceState,
    command: Command,
    limits: &CommandLimits,
    new_id: &dyn Fn() -> Uuid,
) -> Result<Outcome, ExecutionError> {
    let ctx = Ctx {
        clock: &OnceClock::new(),
        new_id,
        limits,
    };
    let outcome = execute(definition, state.clone(), command, &ctx)?;
    check_outcome(state, &outcome);
    Ok(outcome)
}

/// Cancels an element with everything in it and attached to it, as [`run_with_ids`].
pub fn cancel_part(
    definition: &Definition,
    state: InstanceState,
    element_instance: Uuid,
    limits: &CommandLimits,
) -> Result<Outcome, ExecutionError> {
    let ctx = Ctx {
        clock: &OnceClock::new(),
        new_id: &|| panic!("nothing new"),
        limits,
    };
    let outcome = cancel_element(definition, state.clone(), element_instance, &ctx)?;
    check_outcome(state, &outcome);
    Ok(outcome)
}

/// The changes, the new state and `stuck` agree.
fn check_outcome(before: InstanceState, outcome: &Outcome) {
    check_tasks(&before, &outcome.changes);
    assert!(
        apply(before, &outcome.changes) == outcome.state,
        "the changes do not lead to the new state"
    );
    let is_join = |e: &ElementInstance| matches!(e.kind, Kind::Join { .. });
    let only_joins = outcome.state.is_running() && outcome.state.elements.values().all(is_join);
    assert_eq!(outcome.stuck.is_some(), only_joins, "stuck");
}

pub fn run(
    definition: &Definition,
    state: InstanceState,
    command: Command,
) -> Result<Outcome, ExecutionError> {
    run_with(definition, state, command, &CommandLimits::default())
}

/// What the store does with the changes.
fn apply(mut state: InstanceState, changes: &Changes) -> InstanceState {
    match &changes.instance {
        Some(RowChange::Insert(row)) => {
            assert_eq!(state, InstanceState::new(state.id), "already stored");
            state.business_key.clone_from(&row.business_key);
        }
        Some(change) => {
            assert!(state.is_running(), "there is no row to change");
            state.business_key = match change {
                RowChange::Update(row) => row.business_key.clone(),
                _ => None,
            };
        }
        None => {}
    }
    apply_rows(&mut state.elements, &changes.elements);
    apply_rows(&mut state.variables, &changes.variables);
    state
}

/// The rows of the tasks, jobs and subscriptions come and go with their elements.
fn check_tasks(before: &InstanceState, changes: &Changes) {
    let of_kind = |is_kind: &dyn Fn(&Kind) -> bool| -> Vec<(Uuid, bool)> {
        let changed = |(id, change): (&Uuid, &RowChange<ElementInstance>)| {
            let (instance, new) = match change {
                RowChange::Insert(instance) => (instance, true),
                RowChange::Update(_) => return None,
                RowChange::Delete => (&before.elements[id], false),
            };
            is_kind(&instance.kind).then_some((*id, new))
        };
        changes.elements.iter().filter_map(changed).collect()
    };
    fn rows<T>(rows: &BTreeMap<Uuid, RowChange<T>>) -> Vec<(Uuid, bool)> {
        let new = |change: &RowChange<T>| match change {
            RowChange::Insert(_) => true,
            RowChange::Update(_) => panic!("the core changes no task or job"),
            RowChange::Delete => false,
        };
        rows.iter().map(|(id, change)| (*id, new(change))).collect()
    }
    let external = of_kind(&|kind| *kind == Kind::ExternalTask);
    assert_eq!(rows(&changes.external_tasks), external);
    let user = of_kind(&|kind| *kind == Kind::UserTask);
    assert_eq!(rows(&changes.user_tasks), user);
    let with_job = |kind: &_| {
        matches!(
            kind,
            Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. } | Kind::Timer
        )
    };
    assert_eq!(rows(&changes.jobs), of_kind(&with_job));
    let messages = of_kind(&|kind| *kind == Kind::Message);
    assert_eq!(rows(&changes.subscriptions), messages);
}

fn apply_rows<K: Ord + Clone, T: Clone>(
    rows: &mut BTreeMap<K, T>,
    changes: &BTreeMap<K, RowChange<T>>,
) {
    for (key, change) in changes {
        let fits = match change {
            RowChange::Insert(row) => rows.insert(key.clone(), row.clone()).is_none(),
            RowChange::Update(row) => rows.insert(key.clone(), row.clone()).is_some(),
            RowChange::Delete => rows.remove(key).is_some(),
        };
        assert!(fits, "a change does not fit the old state");
    }
}

/// The history in short: `+A` and `-A` for the start and end of element `A`,
/// `name=` for a variable, `!A` for the new task of element `A`, `?flow`, `?name` or `?field` for the warnings
/// of a condition, a parameter or a field, `~field` for a field that is not set, `xA` for the canceled element `A`,
/// `x>A` for a canceled boundary of `A`, `start` and `end` for the instance.
/// An element of an earlier command is `-`.
pub fn steps(definition: &Definition, outcome: &Outcome) -> String {
    let mut open = std::collections::HashMap::new();
    let steps: Vec<String> = outcome
        .history
        .iter()
        .map(|event| match event {
            HistoryEvent::InstanceStarted(_) => "start".into(),
            HistoryEvent::VariableSet { name, .. } => format!("{name}="),
            HistoryEvent::ElementStarted { id, element, .. } => {
                let name = &definition.process().element(*element).id;
                assert!(open.insert(*id, name).is_none(), "an ID is used twice");
                format!("+{name}")
            }
            HistoryEvent::ElementEnded { id } => {
                format!("-{}", open.get(id).map_or("", |name| name.as_str()))
            }
            HistoryEvent::ConditionWarnings { flow, .. } => {
                format!("?{}", definition.process().flow(*flow).id)
            }
            HistoryEvent::MappingWarnings { parameter, .. } => format!("?{parameter}"),
            HistoryEvent::ExternalTaskCreated { id, .. }
            | HistoryEvent::UserTaskCreated { id, .. } => format!("!{}", open[id]),
            HistoryEvent::FieldWarnings { field, .. } => format!("?{field}"),
            HistoryEvent::FieldNotSet { field, .. } => format!("~{field}"),
            HistoryEvent::ElementCanceled { id } => {
                format!("x{}", open.get(id).map_or("", |name| name.as_str()))
            }
            HistoryEvent::BoundaryCanceled { element, .. } => {
                format!("x>{}", definition.process().element(*element).id)
            }
            HistoryEvent::InstanceEnded => "end".into(),
        })
        .collect();
    steps.join(" ")
}

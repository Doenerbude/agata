//! A process that can be executed.

use std::collections::{HashMap, HashSet};

use agata_model::diagnostics::quote;
use agata_model::expr::Dialect;
use agata_model::model::{
    Behavior, BusinessRule, Element, ElementIdx, FlowIdx, IoMapping, MapKey, MappingValue,
    SequenceFlow,
};
use agata_model::{CompiledProcess, Diagnostic, Severity};

use super::stored::MAX_STORED_SOURCE;
use crate::expr::{
    CompiledExpressions, ExprOptions, compile_expressions, heap_block, load_expressions,
};
use crate::variable::MAX_STORED_DEPTH;

/// A process with its compiled expressions, checked once for all its instances.
#[derive(Debug, Clone)]
pub struct Definition {
    process: CompiledProcess,
    expressions: CompiledExpressions,
    options: ExprOptions,
    start: ElementIdx,
    /// The elements with a condition on an outgoing flow.
    conditional: HashSet<ElementIdx>,
    /// The boundary events of each activity that waits and has some, in document order.
    events: HashMap<ElementIdx, Vec<ElementIdx>>,
    /// See [`Definition::memory`].
    memory: usize,
}

/// Why a process cannot be executed at all. The messages quote and shorten the
/// IDs; the fields hold them as they are.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum DefinitionError {
    #[error("the process '{}' needs exactly one start event", quote(.process))]
    StartEvent { process: String },
    #[error("element '{}': a DMN decision cannot be executed yet", quote(.element))]
    Decision { element: String },
    /// The errors and warnings, at most `max_diagnostics` of
    /// [`ExprOptions`].
    #[error("the process has expressions with mistakes")]
    Expressions(Vec<Diagnostic>),
    /// [`MAX_STORED_DEPTH`] is the most: other nodes could not load such a
    /// variable. Only for a new process; a deployed one still loads.
    #[error("the limit max_value_depth is {0}, but at most {MAX_STORED_DEPTH} is possible")]
    MaxValueDepth(u32),
    /// [`MAX_STORED_SOURCE`] is the most: no node could load the process.
    #[error("the limit max_total_source is {0}, but at most {MAX_STORED_SOURCE} is possible")]
    MaxTotalSource(usize),
    /// Not possible for a process that comes from the parser.
    #[error("the elements and flows of the process '{}' do not fit together", quote(.process))]
    Reference { process: String },
}

/// What an activity with boundary events takes in their map, with its unused room.
const EVENTS_ENTRY: usize = 80;

impl Definition {
    /// Compiles the expressions of `process` and checks it. Its commands use
    /// the same `options`. The diagnostics are the warnings about expressions.
    ///
    /// The limits for expressions apply to this process alone.
    /// [`Deployments::deploy`](crate::runtime::Deployments::deploy) applies them
    /// to all files of a deployment together (ADR-0046), and
    /// [`compile_processes`](crate::expr::compile_processes) to one document
    /// without deploying it.
    ///
    /// # Errors
    ///
    /// A [`DefinitionError`] for the first problem, or with all diagnostics if
    /// there are mistakes in expressions.
    pub fn new(
        mut process: CompiledProcess,
        options: &ExprOptions,
    ) -> Result<(Self, Vec<Diagnostic>), DefinitionError> {
        check_options(options)?;
        let start = check(&process)?;
        let (mut expressions, diagnostics) = compile_expressions(&process, options);
        if diagnostics.iter().any(|d| d.severity == Severity::Error) {
            return Err(DefinitionError::Expressions(diagnostics));
        }
        drop_text_names(&mut process, &mut expressions);
        let definition = Self::with(process, expressions, options.clone(), start);
        Ok((definition, diagnostics))
    }

    /// One process of a document whose expressions were compiled together, with
    /// `options` and without errors.
    pub(crate) fn compiled(
        mut process: CompiledProcess,
        mut expressions: CompiledExpressions,
        options: &ExprOptions,
    ) -> Result<Self, DefinitionError> {
        check_options(options)?;
        let start = check(&process)?;
        drop_text_names(&mut process, &mut expressions);
        Ok(Self::with(process, expressions, options.clone(), start))
    }

    /// A process that was deployed earlier, with the translation of each
    /// expression from JUEL. Mistakes in expressions are only reported, and a
    /// `max_value_depth` that is too high counts as the highest possible one.
    pub(super) fn load(
        process: CompiledProcess,
        translations: &[Option<String>],
        options: ExprOptions,
    ) -> Result<(Self, Vec<Diagnostic>), DefinitionError> {
        let start = check(&process)?;
        let (expressions, diagnostics) = load_expressions(&process, translations, &options);
        let definition = Self::with(process, expressions, options, start);
        Ok((definition, diagnostics))
    }

    fn with(
        process: CompiledProcess,
        expressions: CompiledExpressions,
        options: ExprOptions,
        start: ElementIdx,
    ) -> Self {
        let conditional = process
            .flows
            .iter()
            .filter(|flow| flow.condition.is_some())
            .map(|flow| flow.source)
            .collect();
        let mut events: HashMap<ElementIdx, Vec<ElementIdx>> = HashMap::new();
        for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
            if let Some(event) = element.behavior.boundary()
                && let Some(activity) = process.get_element(event.attached_to)
                // These are over at once.
                && !matches!(activity.behavior, Behavior::Task | Behavior::ManualTask)
            {
                events.entry(event.attached_to).or_default().push(idx);
            }
        }
        let of_events = events
            .values()
            .map(|events| EVENTS_ENTRY + list_heap(events));
        let memory = size_of::<Self>()
            + process_heap(&process)
            + expressions.heap_size()
            + of_events.sum::<usize>();
        Self {
            memory,
            process,
            expressions,
            options,
            start,
            conditional,
            events,
        }
    }

    pub fn process(&self) -> &CompiledProcess {
        &self.process
    }

    pub fn expressions(&self) -> &CompiledExpressions {
        &self.expressions
    }

    /// The options that the expressions were compiled with.
    pub fn options(&self) -> &ExprOptions {
        &self.options
    }

    /// About how many bytes the definition takes in memory, for a cache with a
    /// limit. It can be far more than its stored form: a compiled expression is
    /// larger than its text.
    pub fn memory(&self) -> usize {
        self.memory
    }

    /// The start event.
    pub fn start(&self) -> ElementIdx {
        self.start
    }

    /// The boundary events that wait at an activity, in document order.
    pub(super) fn boundary_events(&self, activity: ElementIdx) -> &[ElementIdx] {
        self.events.get(&activity).map_or(&[], Vec::as_slice)
    }

    /// Whether an outgoing flow of the element has a condition.
    pub(super) fn has_conditions(&self, element: ElementIdx) -> bool {
        self.conditional.contains(&element)
    }
}

/// Names of user tasks that have turned out to be only text are no expressions any more
/// (ADR-0073), so the process is stored like one with plain names. Their places in the
/// table stay, as empty texts: the others keep their numbers.
fn drop_text_names(process: &mut CompiledProcess, expressions: &mut CompiledExpressions) {
    for element in &mut process.elements {
        let Behavior::UserTask(task) = &mut element.behavior else {
            continue;
        };
        let Some(id) = task.name.filter(|id| expressions.is_text(*id)) else {
            continue;
        };
        task.name = None;
        expressions.clear(id);
        if let Some(expression) = process.expressions.get_mut(id.0 as usize) {
            expression.dialect = Dialect::Literal;
            expression.source = String::new();
        }
    }
}

fn check_options(options: &ExprOptions) -> Result<(), DefinitionError> {
    if options.max_total_source > MAX_STORED_SOURCE {
        return Err(DefinitionError::MaxTotalSource(options.max_total_source));
    }
    match options.limits.max_value_depth {
        depth if depth > MAX_STORED_DEPTH => Err(DefinitionError::MaxValueDepth(depth)),
        _ => Ok(()),
    }
}

/// Whether the process can be executed. Returns its start event.
fn check(process: &CompiledProcess) -> Result<ElementIdx, DefinitionError> {
    let name = || process.key.clone();
    if !is_consistent(process) {
        return Err(DefinitionError::Reference { process: name() });
    }
    let mut starts = Vec::new();
    for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
        match &element.behavior {
            Behavior::StartEvent(_) => starts.push(idx),
            Behavior::BusinessRuleTask(BusinessRule::Decision(_)) => {
                return Err(DefinitionError::Decision {
                    element: element.id.clone(),
                });
            }
            _ => {}
        }
    }
    match starts[..] {
        [start] => Ok(start),
        _ => Err(DefinitionError::StartEvent { process: name() }),
    }
}

/// Whether elements and flows name each other: every flow is once in the list
/// of its source and of its target, in document order, and a default flow
/// leaves its element. A boundary event belongs to an activity in its scope, and no flow
/// leads to it. Then no lookup with one of these indices can panic.
///
/// An `ExprId` is not checked here: the functions of [`CompiledExpressions`]
/// return an error for one that does not exist.
fn is_consistent(process: &CompiledProcess) -> bool {
    let mut incoming = 0;
    let mut outgoing = 0;
    for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
        let leaves = |flow: &FlowIdx| process.get_flow(*flow).is_some_and(|f| f.source == idx);
        let arrives = |flow: &FlowIdx| process.get_flow(*flow).is_some_and(|f| f.target == idx);
        let fits = element.outgoing.iter().all(leaves)
            && element.outgoing.is_sorted_by(|a, b| a < b)
            && element.incoming.iter().all(arrives)
            && element.incoming.is_sorted_by(|a, b| a < b)
            && element.default_flow.iter().all(leaves)
            && element
                .parent
                .is_none_or(|parent| process.get_element(parent).is_some())
            && element.behavior.boundary().is_none_or(|event| {
                let activity = process.get_element(event.attached_to);
                let fits = |a: &Element| a.behavior.is_activity() && a.parent == element.parent;
                activity.is_some_and(fits) && element.incoming.is_empty()
            });
        if !fits {
            return false;
        }
        incoming += element.incoming.len();
        outgoing += element.outgoing.len();
    }
    // No flow is in two lists, so none is missing.
    incoming == process.flows.len() && outgoing == process.flows.len()
}

/// About how many bytes the process has on the heap, with unused capacity.
fn process_heap(process: &CompiledProcess) -> usize {
    // An entry of a lookup by ID, with the usual unused room of the map.
    const ENTRY: usize = 48;

    let name = |name: &Option<String>| name.as_ref().map_or(0, text_heap);
    let of_element = |element: &Element| {
        let IoMapping { inputs, outputs } = &element.io;
        let of_behavior = match &element.behavior {
            Behavior::UserTask(task) => {
                list_heap(&task.candidate_users) + list_heap(&task.candidate_groups)
            }
            _ => 0,
        };
        // Its ID is also in the lookup.
        ENTRY
            + 2 * text_heap(&element.id)
            + name(&element.name)
            + list_heap(&element.incoming)
            + list_heap(&element.outgoing)
            + list_heap(inputs)
            + list_heap(outputs)
            + inputs
                .iter()
                .chain(outputs)
                .map(|parameter| text_heap(&parameter.name) + mapping_heap(&parameter.value))
                .sum::<usize>()
            + list_heap(&element.properties)
            + element
                .properties
                .iter()
                .map(|(key, value)| text_heap(key) + text_heap(value))
                .sum::<usize>()
            + of_behavior
    };
    let of_flow = |flow: &SequenceFlow| ENTRY + 2 * text_heap(&flow.id) + name(&flow.name);
    list_heap(&process.elements)
        + list_heap(&process.flows)
        + list_heap(&process.expressions)
        + list_heap(&process.root)
        + process.elements.iter().map(of_element).sum::<usize>()
        + process.flows.iter().map(of_flow).sum::<usize>()
        + process
            .expressions
            .iter()
            .map(|expression| text_heap(&expression.source))
            .sum::<usize>()
}

/// Recursive: a process with deeper values than the parser allows cannot be
/// stored.
fn mapping_heap(value: &MappingValue) -> usize {
    match value {
        MappingValue::Null | MappingValue::Expr(_) => 0,
        MappingValue::List(items) => {
            list_heap(items) + items.iter().map(mapping_heap).sum::<usize>()
        }
        MappingValue::Map(entries) => {
            let of_entry = |(key, value): &(MapKey, MappingValue)| {
                let key = match key {
                    MapKey::Literal(text) => text_heap(text),
                    MapKey::Expr(_) => 0,
                };
                key + mapping_heap(value)
            };
            list_heap(entries) + entries.iter().map(of_entry).sum::<usize>()
        }
    }
}

fn text_heap(text: &String) -> usize {
    heap_block(text.capacity())
}

fn list_heap<T>(list: &Vec<T>) -> usize {
    heap_block(list.capacity() * size_of::<T>())
}

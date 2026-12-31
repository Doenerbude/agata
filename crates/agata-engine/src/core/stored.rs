//! The stored form of a definition (ADR-0063): versioned JSON, which decides
//! how a deployed process runs, also after an update of Agata.
//!
//! What follows from the rest is not stored: the lookups by ID, the elements
//! outside of any scope, and the flows of each element. [`Document::link`] makes
//! them, so they always fit.
//!
//! The format is made of the types here and those of `agata_model::model`.
//! Changing it:
//! - A new field has a default, which is left out and never changes. A definition
//!   that uses a new field or variant gets a higher format, and all others keep
//!   theirs. [`Uses`] decides this, and does not compile without a decision.
//! - What was stored once must stay readable. The files in
//!   `tests/fixtures/format-1` never change.
//! - A new FEEL function, new syntax and new translations from JUEL keep the
//!   format. A node that does not know them loads the definition, but reports the
//!   expression and answers [`ExprError::NotCompiled`](crate::expr::ExprError) when
//!   it is evaluated. As the deployment refuses such expressions, this always
//!   means "this node cannot", never "the model is wrong". A text that an older
//!   version would compile to something else needs a higher format.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use agata_feel::{DefaultZone, TemporalError};
use agata_model::diagnostics::quote;
use agata_model::expr::{Dialect, ExprId, Expression, Owner};
use agata_model::model::{
    Async, Behavior, Binding, BoundaryEventDef, BoundaryTrigger, BusinessRule, CatchEvent, Element,
    ElementIdx, EndResult, ExternalTaskDef, FlowIdx, FormDef, GatewayKind, IoMapping, IoParam,
    MapKey, MappingValue, MessageDef, RepeatingTimerDef, SequenceFlow, StartEventDef, TimerDef,
    TopicOrigin, UserTaskDef,
};
use agata_model::{CompiledProcess, Diagnostic};
use serde::{Deserialize, Serialize};

use super::{Definition, DefinitionError};
use crate::expr::{CompiledExpression, ExprOptions};

/// The highest format that this version reads.
///
/// | Format | New |
/// |---|---|
/// | 1 | the first one |
/// | 2 | async boundaries, whose jobs an older node would not create |
/// | 3 | expressions in the names of user tasks |
/// | 4 | priorities of jobs, which an older node would ignore |
/// | 5 | intermediate catch events with a timer |
/// | 6 | start events with a timer |
/// | 7 | boundary events with a timer |
/// | 8 | send tasks, and message throw and end events with an implementation |
/// | 9 | receive tasks, and message catch and boundary events |
pub const STORED_FORMAT: i16 = 9;

/// The longest stored form in bytes. A model at the default limits of the parser
/// stays below it.
pub const MAX_STORED_LEN: usize = 64 * 1024 * 1024;

/// The most text in bytes that the FEEL and JUEL expressions of a definition and
/// their translations have together. It is the same on every node and does not
/// depend on settings, so all nodes load the same definitions.
pub const MAX_STORED_SOURCE: usize = 8 * 1024 * 1024;
const _: () = assert!(
    MAX_STORED_SOURCE >= 8 * 1024 * 1024,
    "definitions with 8 MiB exist"
);

/// A definition as it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDefinition {
    /// The oldest format that a reader must know.
    pub format: i16,
    pub json: Vec<u8>,
}

/// Why a definition cannot be stored.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EncodeError {
    /// It was loaded, and this version or its limits refuse an expression.
    #[error("the definition has expressions that were not compiled")]
    NotCompiled,
    #[error("the definition cannot be written as JSON")]
    Json(#[source] serde_json::Error),
    /// It would be stored, but no node could load it.
    #[error("the stored definition could not be read: {0}")]
    Unreadable(#[source] DecodeError),
    /// Not possible for a process that comes from the parser.
    #[error("the lookups of the process do not fit its elements and flows")]
    Inconsistent,
}

/// Why a stored definition cannot be loaded. The messages are short and escaped,
/// whatever the document holds.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DecodeError {
    /// A newer version of Agata has stored it.
    #[error(
        "the definition has the format {format}, but this version reads only 1 to {STORED_FORMAT}"
    )]
    Format { format: i16 },
    #[error("the stored definition has {len} bytes, more than {MAX_STORED_LEN}")]
    TooLarge { len: usize },
    #[error("the expressions of the stored definition have more than {MAX_STORED_SOURCE} bytes")]
    TooMuchSource,
    /// No JSON, or fields that are missing or not known.
    #[error("the stored definition is damaged at line {line} column {column}: {message}")]
    Json {
        line: usize,
        column: usize,
        /// Quoted and shortened, because it can have text of the document.
        message: String,
    },
    /// Its parts do not fit together.
    #[error("the stored definition is damaged: {0}")]
    Damaged(String),
    /// It has a part that the core cannot run and no format has yet. The parser
    /// refuses the same, or the deployment.
    #[error("{0} cannot be stored yet")]
    NotStorable(String),
    #[error("the time zone of the stored definition cannot be used: {0}")]
    TimeZone(#[source] TemporalError),
    #[error(transparent)]
    Definition(#[from] DefinitionError),
}

impl Definition {
    /// The form that is stored at the deployment.
    ///
    /// It is read once to compare it, so a definition that no node could load
    /// is not deployed.
    ///
    /// # Errors
    ///
    /// An [`EncodeError`]. For a process that comes from the parser, only a
    /// size above [`MAX_STORED_LEN`] or [`MAX_STORED_SOURCE`] is known to cause
    /// one.
    pub fn encode(&self) -> Result<StoredDefinition, EncodeError> {
        let json = serde_json::to_vec(&Document::new(self)?).map_err(EncodeError::Json)?;
        let stored = read(&json).map_err(EncodeError::Unreadable)?;
        if stored.process != *self.process() {
            return Err(EncodeError::Inconsistent);
        }
        Ok(StoredDefinition {
            format: stored.format,
            json,
        })
    }

    /// Loads what [`Definition::encode`] has stored, also in an older version.
    ///
    /// The time zone is that of the deployment. All other `options` are those of
    /// this node; `strict_expressions` and `max_total_source` have no effect,
    /// because they are for the deployment. The diagnostics are about expressions
    /// that this version or its limits for one expression refuse. Only evaluating
    /// one of them is an error,
    /// [`ExprError::NotCompiled`](crate::expr::ExprError): this node cannot
    /// evaluate it, but another one may.
    ///
    /// # Errors
    ///
    /// A [`DecodeError`] if the format is not known or the bytes are damaged.
    pub fn decode(
        format: i16,
        json: &[u8],
        options: &ExprOptions,
    ) -> Result<(Self, Vec<Diagnostic>), DecodeError> {
        if !is_readable(format) {
            return Err(DecodeError::Format { format });
        }
        let stored = read(json)?;
        if stored.format > format {
            let message = format!("it uses parts of format {}", stored.format);
            return Err(DecodeError::Damaged(message));
        }
        let options = ExprOptions {
            default_zone: stored.default_zone,
            ..options.clone()
        };
        Ok(Self::load(stored.process, &stored.translations, options)?)
    }
}

/// Whether a node whose highest format is `highest` reads this one.
fn is_known(format: i16, highest: i16) -> bool {
    (1..=highest).contains(&format)
}

/// Whether this version reads definitions of this format.
pub fn is_readable(format: i16) -> bool {
    is_known(format, STORED_FORMAT)
}

/// What a document holds.
struct Stored {
    /// The oldest format that has everything it uses.
    format: i16,
    process: CompiledProcess,
    /// One for each expression of the process.
    translations: Vec<Option<String>>,
    default_zone: DefaultZone,
}

fn read(json: &[u8]) -> Result<Stored, DecodeError> {
    if json.len() > MAX_STORED_LEN {
        return Err(DecodeError::TooLarge { len: json.len() });
    }
    // `serde_json` refuses more than 128 levels. The deepest mapping of the
    // parser needs less.
    let document: Document<'_> = serde_json::from_slice(json).map_err(|e| json_error(&e))?;
    let expressions = document.process.expressions.iter();
    let source: usize = expressions
        .filter(|e| e.dialect != Dialect::Literal)
        .map(|e| e.source.len() + e.translation.as_ref().map_or(0, |t| t.len()))
        .sum();
    if source > MAX_STORED_SOURCE {
        return Err(DecodeError::TooMuchSource);
    }
    let format = document.format().map_err(DecodeError::NotStorable)?;
    let default_zone = document.time_zone.parse().map_err(DecodeError::TimeZone)?;
    let (process, translations) = document.link().map_err(DecodeError::Damaged)?;
    Ok(Stored {
        format,
        process,
        translations,
        default_zone,
    })
}

fn json_error(error: &serde_json::Error) -> DecodeError {
    let (line, column) = (error.line(), error.column());
    let message = error.to_string();
    let position = format!(" at line {line} column {column}");
    DecodeError::Json {
        line,
        column,
        message: quote(message.strip_suffix(&position).unwrap_or(&message)),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document<'a> {
    /// The default time zone at the deployment. Always written: what a missing
    /// one means should not need an explanation.
    time_zone: Cow<'a, str>,
    process: Process<'a>,
}

/// [`CompiledProcess`] without what follows from the rest.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Process<'a> {
    key: Cow<'a, str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<Cow<'a, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version_tag: Option<Cow<'a, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_ttl_days: Option<u32>,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    startable_in_tasklist: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task_priority: Option<ExprId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job_priority: Option<ExprId>,
    line: u32,
    elements: Cow<'a, [Element]>,
    flows: Cow<'a, [SequenceFlow]>,
    expressions: Vec<StoredExpression<'a>>,
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

/// An [`Expression`] with its translation next to the source.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredExpression<'a> {
    dialect: Dialect,
    source: Cow<'a, str>,
    /// The FEEL text of an expression from JUEL. Without one, it had no
    /// translation at the deployment, and never gets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    translation: Option<Cow<'a, str>>,
    owner: Owner,
    offset: u32,
    line: u32,
    column: u32,
}

impl<'a> Document<'a> {
    fn new(definition: &'a Definition) -> Result<Self, EncodeError> {
        // Not `..`: a new field must be stored, or follow from the others.
        let CompiledProcess {
            key,
            name,
            version_tag,
            history_ttl_days,
            startable_in_tasklist,
            task_priority,
            job_priority,
            elements,
            flows,
            expressions,
            root: _,
            by_id: _,
            flow_by_id: _,
            line,
        } = definition.process();
        let expressions = expressions
            .iter()
            .zip(definition.expressions().iter())
            .map(|(expression, compiled)| {
                let translation = match compiled {
                    CompiledExpression::Juel { feel, .. } => Some(Cow::Borrowed(feel.as_str())),
                    CompiledExpression::Literal(_)
                    | CompiledExpression::Feel(_)
                    | CompiledExpression::NotTranslated => None,
                    CompiledExpression::Skipped | CompiledExpression::Failed => {
                        return Err(EncodeError::NotCompiled);
                    }
                };
                Ok(StoredExpression {
                    dialect: expression.dialect,
                    source: Cow::Borrowed(&expression.source),
                    translation,
                    owner: expression.owner,
                    offset: expression.offset,
                    line: expression.line,
                    column: expression.column,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            time_zone: Cow::Owned(definition.options().default_zone.to_string()),
            process: Process {
                key: Cow::Borrowed(key),
                name: name.as_deref().map(Cow::Borrowed),
                version_tag: version_tag.as_deref().map(Cow::Borrowed),
                history_ttl_days: *history_ttl_days,
                startable_in_tasklist: *startable_in_tasklist,
                task_priority: *task_priority,
                job_priority: *job_priority,
                line: *line,
                elements: Cow::Borrowed(elements),
                flows: Cow::Borrowed(flows),
                expressions,
            },
        })
    }

    /// The oldest format that has everything that the document uses, or which part
    /// no format has. Every field is named here and in [`Uses`], so a new one does
    /// not compile before its format is decided.
    fn format(&self) -> Result<i16, String> {
        let Self {
            time_zone: _,
            process,
        } = self;
        let Process {
            key: _,
            name: _,
            version_tag: _,
            history_ttl_days: _,
            startable_in_tasklist: _,
            task_priority: _,
            job_priority,
            line: _,
            elements,
            flows,
            expressions,
        } = process;
        let mut uses = Uses::default();
        uses.format(if job_priority.is_some() { 4 } else { 1 });
        for element in elements.iter() {
            uses.element(element)
                .map_err(|part| format!("element '{}': {part}", quote(&element.id)))?;
        }
        flows.iter().for_each(|flow| uses.flow(flow));
        for expression in expressions {
            let StoredExpression {
                dialect,
                source: _,
                translation: _,
                owner,
                offset: _,
                line: _,
                column: _,
            } = expression;
            uses.format(match dialect {
                Dialect::Literal | Dialect::Feel | Dialect::Juel => 1,
            });
            uses.format(match owner {
                Owner::Process | Owner::Element(_) | Owner::Flow(_) => 1,
            });
        }
        Ok(uses.format)
    }

    /// The process with its lookups, and the translation of each expression.
    /// Every index is checked, so that no later use can panic or take what
    /// belongs to another element.
    fn link(self) -> Result<(CompiledProcess, Vec<Option<String>>), String> {
        let stored = self.process;
        let mut translations = Vec::with_capacity(stored.expressions.len());
        let mut expressions = Vec::with_capacity(stored.expressions.len());
        for (number, expression) in stored.expressions.into_iter().enumerate() {
            if expression.translation.is_some() && expression.dialect != Dialect::Juel {
                return Err(format!(
                    "expression {number} has a translation, but is no JUEL"
                ));
            }
            translations.push(expression.translation.map(Cow::into_owned));
            expressions.push(Expression {
                dialect: expression.dialect,
                source: expression.source.into_owned(),
                owner: expression.owner,
                offset: expression.offset,
                line: expression.line,
                column: expression.column,
            });
        }
        let mut process = CompiledProcess {
            key: stored.key.into_owned(),
            name: stored.name.map(Cow::into_owned),
            version_tag: stored.version_tag.map(Cow::into_owned),
            history_ttl_days: stored.history_ttl_days,
            startable_in_tasklist: stored.startable_in_tasklist,
            task_priority: stored.task_priority,
            job_priority: stored.job_priority,
            elements: stored.elements.into_owned(),
            flows: stored.flows.into_owned(),
            expressions,
            root: Vec::new(),
            by_id: BTreeMap::new(),
            flow_by_id: BTreeMap::new(),
            line: stored.line,
        };
        check_ids(&process)?;
        check_expressions(&process)?;
        link_elements(&mut process);
        link_flows(&mut process)?;
        Ok((process, translations))
    }
}

/// The IDs of a process and everything in it differ.
fn check_ids(process: &CompiledProcess) -> Result<(), String> {
    let elements = process.elements.iter().map(|e| &e.id);
    let flows = process.flows.iter().map(|f| &f.id);
    let mut seen = HashSet::from([&process.key]);
    match elements.chain(flows).find(|id| !seen.insert(id)) {
        Some(id) => Err(format!("the ID '{}' exists twice", quote(id))),
        None => Ok(()),
    }
}

fn link_elements(process: &mut CompiledProcess) {
    for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
        // No format has a parent yet.
        process.root.push(idx);
        process.by_id.insert(element.id.clone(), idx);
    }
}

fn link_flows(process: &mut CompiledProcess) -> Result<(), String> {
    for (idx, flow) in (0..).map(FlowIdx).zip(&process.flows) {
        let ends = [flow.source, flow.target].map(|end| end.0 as usize);
        if ends.iter().any(|end| *end >= process.elements.len()) {
            let id = quote(&flow.id);
            return Err(format!("the flow '{id}' has no source or target"));
        }
        process.elements[ends[0]].outgoing.push(idx);
        process.elements[ends[1]].incoming.push(idx);
        process.flow_by_id.insert(flow.id.clone(), idx);
    }
    let wrong = |element: &&Element| {
        let leaves = |flow| element.outgoing.binary_search(flow).is_ok();
        !element.default_flow.iter().all(leaves)
    };
    match process.elements.iter().find(wrong) {
        Some(element) => {
            let id = quote(&element.id);
            Err(format!(
                "the default flow of element '{id}' does not leave it"
            ))
        }
        None => Ok(()),
    }
}

/// Every expression belongs to what uses it, and that exists.
fn check_expressions(process: &CompiledProcess) -> Result<(), String> {
    for (number, expression) in process.expressions.iter().enumerate() {
        let exists = match expression.owner {
            Owner::Process => true,
            Owner::Element(idx) => process.get_element(idx).is_some(),
            Owner::Flow(idx) => process.get_flow(idx).is_some(),
        };
        if !exists {
            return Err(format!("the owner of expression {number} does not exist"));
        }
    }
    let check = |owner: Owner, id: &str, used: &[ExprId]| {
        let fits = |used: &ExprId| {
            process
                .get_expression(*used)
                .is_some_and(|e| e.owner == owner)
        };
        match used.iter().find(|used| !fits(used)) {
            Some(ExprId(number)) => Err(format!(
                "'{}' uses expression {number}, which does not exist or belongs to another element",
                quote(id)
            )),
            None => Ok(()),
        }
    };
    for priority in [process.task_priority, process.job_priority] {
        check(Owner::Process, &process.key, priority.as_slice())?;
    }
    for (idx, flow) in (0..).map(FlowIdx).zip(&process.flows) {
        check(Owner::Flow(idx), &flow.id, flow.condition.as_slice())?;
    }
    let mut uses = Uses::default();
    for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
        uses.expressions.clear();
        uses.element(element)?;
        check(Owner::Element(idx), &element.id, &uses.expressions)?;
    }
    Ok(())
}

/// What parts of a document use.
///
/// Its functions name every field and every variant, without `..` and `_`. So a
/// new one does not compile before somebody has decided here which format it needs
/// (1 for what the first one has, or an error for what cannot be stored), and
/// whether it is an expression.
struct Uses {
    /// The oldest format that has all of it.
    format: i16,
    expressions: Vec<ExprId>,
}

impl Default for Uses {
    fn default() -> Self {
        Self {
            format: 1,
            expressions: Vec::new(),
        }
    }
}

impl Uses {
    fn format(&mut self, needed: i16) {
        self.format = self.format.max(needed);
    }

    /// The error names a part that no format has.
    fn element(&mut self, element: &Element) -> Result<(), &'static str> {
        let Element {
            id: _,
            name: _,
            parent,
            behavior,
            incoming: _,
            outgoing: _,
            default_flow: _,
            asynchrony:
                Async {
                    before,
                    after,
                    exclusive: _,
                },
            retry_time_cycle,
            job_priority,
            io: IoMapping { inputs, outputs },
            properties: _,
            offset: _,
            line: _,
        } = element;
        if parent.is_some() {
            return Err("an element in another one");
        }
        // The document looks the same, but older nodes do not create the jobs.
        self.format(if *before || *after { 2 } else { 1 });
        self.format(if job_priority.is_some() { 4 } else { 1 });
        self.expressions.extend(retry_time_cycle);
        self.expressions.extend(job_priority);
        for IoParam { name: _, value } in inputs.iter().chain(outputs) {
            self.mapping(value);
        }
        match behavior {
            Behavior::StartEvent(StartEventDef {
                initiator: _,
                form,
                timer,
            }) => {
                self.form(form.as_ref());
                match timer {
                    Some(
                        RepeatingTimerDef::Date(time)
                        | RepeatingTimerDef::Duration(time)
                        | RepeatingTimerDef::Cycle(time),
                    ) => {
                        self.format(6);
                        self.expressions.push(*time);
                    }
                    None => {}
                }
            }
            Behavior::EndEvent(result) => match result {
                EndResult::None | EndResult::Terminate => self.format(1),
                EndResult::Message(task) => self.message(task),
            },
            Behavior::Gateway(kind) => self.format(match kind {
                GatewayKind::Exclusive | GatewayKind::Parallel => 1,
                GatewayKind::Inclusive => return Err("an inclusive gateway"),
                GatewayKind::EventBased => return Err("an event-based gateway"),
            }),
            Behavior::ServiceTask(task) => self.external_task(task),
            Behavior::SendTask(task) | Behavior::MessageThrowEvent(task) => self.message(task),
            Behavior::ReceiveTask(message) => self.receiver(message),
            Behavior::UserTask(task) => self.user_task(task),
            Behavior::BusinessRuleTask(rule) => match rule {
                BusinessRule::External(task) => self.external_task(task),
                // Whoever stores decisions names their fields and variants here, too.
                BusinessRule::Decision(_) => return Err("a DMN decision"),
            },
            Behavior::IntermediateCatchEvent(event) => match event {
                CatchEvent::Timer(TimerDef::Date(time) | TimerDef::Duration(time)) => {
                    self.format(5);
                    self.expressions.push(*time);
                }
                CatchEvent::Message(message) => self.receiver(message),
            },
            Behavior::BoundaryEvent(BoundaryEventDef {
                attached_to: _,
                interrupts: _,
                trigger,
            }) => {
                self.format(7);
                match trigger {
                    BoundaryTrigger::Timer(
                        RepeatingTimerDef::Date(time)
                        | RepeatingTimerDef::Duration(time)
                        | RepeatingTimerDef::Cycle(time),
                    ) => self.expressions.push(*time),
                    BoundaryTrigger::Message(message) => self.receiver(message),
                }
            }
            Behavior::IntermediateThrowEvent | Behavior::ManualTask | Behavior::Task => {
                self.format(1);
            }
        }
        Ok(())
    }

    /// What waits for a message.
    fn receiver(&mut self, MessageDef { name }: &MessageDef) {
        self.format(9);
        self.expressions.push(*name);
    }

    fn flow(&mut self, flow: &SequenceFlow) {
        let SequenceFlow {
            id: _,
            name: _,
            source: _,
            target: _,
            condition,
            offset: _,
            line: _,
        } = flow;
        self.expressions.extend(condition);
    }

    /// Sending a message: older nodes cannot read the variant.
    fn message(&mut self, task: &ExternalTaskDef) {
        self.format(8);
        self.external_task(task);
    }

    fn external_task(&mut self, task: &ExternalTaskDef) {
        let ExternalTaskDef {
            topic,
            origin,
            priority,
        } = task;
        self.format(match origin {
            TopicOrigin::External
            | TopicOrigin::JavaClass
            | TopicOrigin::DelegateExpression
            | TopicOrigin::Expression => 1,
        });
        self.expressions.push(*topic);
        self.expressions.extend(priority);
    }

    fn user_task(&mut self, task: &UserTaskDef) {
        let UserTaskDef {
            name,
            assignee,
            candidate_users,
            candidate_groups,
            due_date,
            follow_up_date,
            priority,
            form,
        } = task;
        self.expressions
            .extend(candidate_users.iter().chain(candidate_groups));
        self.format(if name.is_some() { 3 } else { 1 });
        for field in [name, assignee, due_date, follow_up_date, priority] {
            self.expressions.extend(field);
        }
        self.form(form.as_ref());
    }

    fn form(&mut self, form: Option<&FormDef>) {
        match form {
            None => {}
            Some(FormDef::Key(key)) => self.expressions.push(*key),
            Some(FormDef::Ref { form_id, binding }) => {
                self.expressions.push(*form_id);
                match binding {
                    Binding::Latest | Binding::Deployment => self.format(1),
                    Binding::Version(version) | Binding::VersionTag(version) => {
                        self.expressions.push(*version);
                    }
                }
            }
        }
    }

    /// Recursive: the value is as deep as `serde_json` or the parser allows.
    fn mapping(&mut self, value: &MappingValue) {
        match value {
            MappingValue::Null => {}
            MappingValue::Expr(expression) => self.expressions.push(*expression),
            MappingValue::List(items) => items.iter().for_each(|item| self.mapping(item)),
            MappingValue::Map(entries) => {
                for (key, value) in entries {
                    match key {
                        MapKey::Literal(_) => {}
                        MapKey::Expr(expression) => self.expressions.push(*expression),
                    }
                    self.mapping(value);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use agata_model::{ParseOptions, parse_bpmn};

    use super::{Definition, STORED_FORMAT, is_known};
    use crate::expr::ExprOptions;

    /// The format of a process with a task that has these attributes.
    fn format(attributes: &str) -> i16 {
        format_with("task", attributes)
    }

    fn format_with(kind: &str, attributes: &str) -> i16 {
        let xml = format!(
            r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">
            <process id="P" isExecutable="true"><startEvent id="S"/><{kind} id="A" {attributes}/>
            <sequenceFlow id="f" sourceRef="S" targetRef="A"/></process></definitions>"#
        );
        let parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("valid");
        let process = parsed.processes.into_iter().next().expect("a process");
        let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
        definition.encode().expect("it can be stored").format
    }

    /// The nodes before #116 know only format 1.
    #[test]
    fn a_node_that_creates_no_jobs_refuses_only_async_boundaries() {
        for boundary in ["asyncBefore", "asyncAfter", "async"] {
            let format = format(&format!(r#"camunda:{boundary}="true""#));
            assert!(!is_known(format, 1), "{boundary}");
            assert!(is_known(format, STORED_FORMAT));
        }
        for other in [
            "",
            r#"camunda:exclusive="false" camunda:asyncBefore="false""#,
        ] {
            assert!(is_known(format(other), 1), "{other}");
        }
    }

    /// The nodes before #99 know only the formats 1 and 2.
    #[test]
    fn only_a_name_with_an_expression_needs_a_newer_node() {
        for name in ["Approve ${n}", "= n"] {
            let attributes = format!(r#"name="{name}""#);
            assert_eq!(format_with("userTask", &attributes), 3, "{name}");
            // Only names of user tasks are evaluated.
            assert_eq!(format(&attributes), 1, "{name}");
        }
        assert_eq!(format_with("userTask", r#"name="Approve""#), 1);
    }

    /// The nodes before #121 know only the formats 1 to 3, and would ignore a priority.
    #[test]
    fn a_priority_of_jobs_needs_a_newer_node() {
        for attributes in [
            r#"camunda:jobPriority="5""#,
            r#"camunda:jobPriority="${n}" camunda:asyncBefore="true""#,
        ] {
            assert_eq!(format(attributes), 4, "{attributes}");
        }
        assert_eq!(format(r#"camunda:jobPriority=" ""#), 1);
    }
}

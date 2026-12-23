//! The stored form of a definition (ADR-0063): versioned JSON, which decides
//! how a deployed process runs, also after an update of Agata.
//!
//! What follows from the rest is not stored: the lookups by ID, the elements
//! outside of any scope, and the flows of each element. [`Document::link`] makes
//! them, so they always fit.
//!
//! The format is made of the types here and those of `agata_model::model`.
//! Changing it:
//! - A new field has a default, which is left out. A definition that uses a new
//!   field or variant gets a higher format, and all others keep theirs.
//! - What was stored once must stay readable. The files in
//!   `tests/fixtures/format-1` never change.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use agata_feel::{DefaultZone, TemporalError};
use agata_model::diagnostics::quote;
use agata_model::expr::{Dialect, ExprId, Expression, Owner};
use agata_model::model::{
    Behavior, Binding, BusinessRule, DecisionRefDef, Element, ElementIdx, ExternalTaskDef, FlowIdx,
    FormDef, IoMapping, MapKey, MappingValue, SequenceFlow, StartEventDef, UserTaskDef,
};
use agata_model::{CompiledProcess, Diagnostic};
use serde::{Deserialize, Serialize};

use super::{Definition, DefinitionError};
use crate::expr::{CompiledExpression, ExprOptions};

/// The highest format that this version reads.
pub const STORED_FORMAT: i16 = 1;

/// The longest stored form in bytes. A model at the default limits of the parser
/// stays below it.
pub const MAX_STORED_LEN: usize = 64 * 1024 * 1024;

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

/// Why a stored definition cannot be loaded.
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
    /// No JSON, or fields that are missing or not known.
    #[error("the stored definition is damaged: {0}")]
    Json(#[source] serde_json::Error),
    /// Its parts do not fit together.
    #[error("the stored definition is damaged: {0}")]
    Damaged(String),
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
    /// size above [`MAX_STORED_LEN`] is known to cause one.
    pub fn encode(&self) -> Result<StoredDefinition, EncodeError> {
        let json = serde_json::to_vec(&Document::new(self)?).map_err(EncodeError::Json)?;
        let (process, ..) = read(&json).map_err(EncodeError::Unreadable)?;
        if process != *self.process() {
            return Err(EncodeError::Inconsistent);
        }
        // Everything that can be stored is in the first format.
        Ok(StoredDefinition { format: 1, json })
    }

    /// Loads what [`Definition::encode`] has stored, also in an older version.
    ///
    /// The time zone is that of the deployment. All other `options` are those of
    /// this node; `strict_expressions` has no effect. The diagnostics are about
    /// expressions that this version or its limits refuse. Only evaluating one
    /// of them is an error.
    ///
    /// # Errors
    ///
    /// A [`DecodeError`] if the format is not known or the bytes are damaged.
    pub fn decode(
        format: i16,
        json: &[u8],
        options: &ExprOptions,
    ) -> Result<(Self, Vec<Diagnostic>), DecodeError> {
        if !(1..=STORED_FORMAT).contains(&format) {
            return Err(DecodeError::Format { format });
        }
        let (process, translations, default_zone) = read(json)?;
        let options = ExprOptions {
            default_zone,
            ..options.clone()
        };
        Ok(Self::load(process, &translations, options)?)
    }
}

/// The process, the translation of each of its expressions, and the time zone.
type Parts = (CompiledProcess, Vec<Option<String>>, DefaultZone);

fn read(json: &[u8]) -> Result<Parts, DecodeError> {
    if json.len() > MAX_STORED_LEN {
        return Err(DecodeError::TooLarge { len: json.len() });
    }
    // `serde_json` refuses more than 128 levels. The deepest mapping of the
    // parser needs less.
    let document: Document<'_> = serde_json::from_slice(json).map_err(DecodeError::Json)?;
    let default_zone = document.time_zone.parse().map_err(DecodeError::TimeZone)?;
    let (process, translations) = document.link().map_err(DecodeError::Damaged)?;
    Ok((process, translations, default_zone))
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
                line: *line,
                elements: Cow::Borrowed(elements),
                flows: Cow::Borrowed(flows),
                expressions,
            },
        })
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
        link_elements(&mut process)?;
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

fn link_elements(process: &mut CompiledProcess) -> Result<(), String> {
    for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
        match element.parent {
            None => process.root.push(idx),
            // A scope comes before what is in it, so no scope is in itself.
            Some(parent) if parent < idx => {}
            Some(_) => {
                let id = quote(&element.id);
                return Err(format!(
                    "the parent of element '{id}' does not come before it"
                ));
            }
        }
        process.by_id.insert(element.id.clone(), idx);
    }
    Ok(())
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
    check(
        Owner::Process,
        &process.key,
        process.task_priority.as_slice(),
    )?;
    for (idx, flow) in (0..).map(FlowIdx).zip(&process.flows) {
        check(Owner::Flow(idx), &flow.id, flow.condition.as_slice())?;
    }
    let mut used = Vec::new();
    for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
        used.clear();
        of_element(element, &mut used);
        check(Owner::Element(idx), &element.id, &used)?;
    }
    Ok(())
}

/// Adds the expressions that the element uses. Without `..` and `_`, so that a
/// new one cannot be forgotten.
fn of_element(element: &Element, used: &mut Vec<ExprId>) {
    let Element {
        id: _,
        name: _,
        parent: _,
        behavior,
        incoming: _,
        outgoing: _,
        default_flow: _,
        asynchrony: _,
        retry_time_cycle,
        io: IoMapping { inputs, outputs },
        properties: _,
        offset: _,
        line: _,
    } = element;
    used.extend(retry_time_cycle);
    for parameter in inputs.iter().chain(outputs) {
        of_mapping(&parameter.value, used);
    }
    match behavior {
        Behavior::StartEvent(StartEventDef { initiator: _, form }) => of_form(form.as_ref(), used),
        Behavior::ServiceTask(task) | Behavior::BusinessRuleTask(BusinessRule::External(task)) => {
            let ExternalTaskDef {
                topic,
                origin: _,
                priority,
            } = task;
            used.push(*topic);
            used.extend(priority);
        }
        Behavior::BusinessRuleTask(BusinessRule::Decision(DecisionRefDef {
            decision,
            binding,
            tenant_id,
            result_variable: _,
            map_result: _,
        })) => {
            used.push(*decision);
            of_binding(binding, used);
            used.extend(tenant_id);
        }
        Behavior::UserTask(UserTaskDef {
            assignee,
            candidate_users,
            candidate_groups,
            due_date,
            follow_up_date,
            priority,
            form,
        }) => {
            used.extend(candidate_users.iter().chain(candidate_groups));
            for field in [assignee, due_date, follow_up_date, priority] {
                used.extend(field);
            }
            of_form(form.as_ref(), used);
        }
        Behavior::EndEvent(_)
        | Behavior::IntermediateThrowEvent
        | Behavior::Gateway(_)
        | Behavior::ManualTask
        | Behavior::Task => {}
    }
}

fn of_form(form: Option<&FormDef>, used: &mut Vec<ExprId>) {
    match form {
        None => {}
        Some(FormDef::Key(key)) => used.push(*key),
        Some(FormDef::Ref { form_id, binding }) => {
            used.push(*form_id);
            of_binding(binding, used);
        }
    }
}

fn of_binding(binding: &Binding, used: &mut Vec<ExprId>) {
    match binding {
        Binding::Latest | Binding::Deployment => {}
        Binding::Version(version) | Binding::VersionTag(version) => used.push(*version),
    }
}

/// Recursive: the value is as deep as `serde_json` or the parser allows.
fn of_mapping(value: &MappingValue, used: &mut Vec<ExprId>) {
    match value {
        MappingValue::Null => {}
        MappingValue::Expr(expression) => used.push(*expression),
        MappingValue::List(items) => items.iter().for_each(|item| of_mapping(item, used)),
        MappingValue::Map(entries) => {
            for (key, value) in entries {
                match key {
                    MapKey::Literal(_) => {}
                    MapKey::Expr(expression) => used.push(*expression),
                }
                of_mapping(value, used);
            }
        }
    }
}

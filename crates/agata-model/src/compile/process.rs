//! Definitions, process selection, the ID registry and process attributes
//! (ADR-0024 point 1, plan section 2.8 rules 1-3 and 15).

use std::collections::{BTreeMap, HashMap};

use roxmltree::{Document, Node};

use super::content::{Open, check_names, is_bpmn, namespace, reject_child};
use super::flows::compile_flows;
use super::nodes::{FLOW_ELEMENTS, compile_nodes};
use super::tasks::process_priority;
use super::validate::validate;
use super::{Compiled, Sink, check_identifier, events, to_u32, unread};
use crate::diagnostics::{Code, Severity, is_unsafe_char, quote};
use crate::expr::{Dialect, ExprId, Expression, Owner};
use crate::ext::{audit_attributes, parse_bool, vendor_attr, vendor_attribute};
use crate::model::CompiledProcess;
use crate::ns;
use crate::options::{JavaDelegatePolicy, Limits, ParseOptions};

const BPMNDI: &str = "http://www.omg.org/spec/BPMN/20100524/DI";

const PROCESS_ATTRS: &[&str] = &[
    "id",
    "name",
    "processType",
    "isClosed",
    "isExecutable",
    "definitionalCollaborationRef",
];

/// `n` or `P<n>D` as days.
fn parse_ttl_days(value: &str) -> Option<u32> {
    let digits = value
        .strip_prefix('P')
        .and_then(|s| s.strip_suffix('D'))
        .unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub(super) fn compile_document(
    doc: &Document<'_>,
    opts: &ParseOptions,
    sink: &mut Sink,
) -> Vec<Compiled> {
    let limits = &opts.limits;
    let root = doc.root_element();
    if !is_bpmn(root, "definitions") {
        sink.error(
            Code::NotBpmnDefinitions,
            "the root element must be bpmn:definitions".into(),
            None,
            root.range().start,
        );
        return Vec::new();
    }
    let misplaced = check_ids_and_places(doc, sink);

    let mut ctx = Context {
        limits,
        java_delegates: opts.java_delegates,
        flow_elements: 0,
        limit_reported: false,
        expressions: 0,
        expression_limit_reported: false,
        messages: events::messages(root),
        target_namespace: root.attribute("targetNamespace").map(str::to_owned),
        message_name_bytes: 0,
    };
    let mut compiled = Vec::new();
    let mut executable = 0_usize;
    for node in root.children().filter(|n| is_bpmn(*n, "process")) {
        let at = node.range().start;
        let id = node.attribute("id");
        match node.attribute("isExecutable") {
            None => sink.warning(
                Code::MissingIsExecutable,
                "the process has no isExecutable attribute and is skipped".into(),
                id,
                at,
            ),
            Some(v) => match parse_bool(v, false) {
                Some(false) => {}
                Some(true) => {
                    executable += 1;
                    compiled.push(compile_process(node, &mut ctx, sink));
                }
                None => sink.error(
                    Code::InvalidAttribute,
                    format!("isExecutable must be true or false, not '{}'", quote(v)),
                    id,
                    at,
                ),
            },
        }
    }
    for (node, id) in misplaced {
        // Not again if it was reported, or if it is in an element that was.
        let reported = node
            .ancestors()
            .any(|n| sink.is_unsupported(n.range().start));
        if !reported {
            reject_child(sink, id, node);
        }
    }
    unread::report(doc, sink);
    if executable == 0 {
        sink.warning(
            Code::NoExecutableProcess,
            "the document has no executable process".into(),
            None,
            root.range().end,
        );
    }
    compiled
}

/// IDs are unique across the whole document, including skipped processes and
/// the diagram interchange.
///
/// Returns the flow nodes, flows and conditions that do not stand where BPMN
/// has them, each with the nearest ID. Skipped processes and `extensionElements` are not searched.
fn check_ids_and_places<'a, 'i>(
    doc: &'a Document<'i>,
    sink: &mut Sink,
) -> Vec<(Node<'a, 'i>, Option<&'a str>)> {
    let mut first: HashMap<&str, usize> = HashMap::new();
    let mut misplaced = Vec::new();
    let mut skip_to = 0;
    let mut open = Open::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        let own = node.attribute("id");
        let id = own.or(open.parent(node).flatten());
        open.enter(node, id);
        if node.range().start >= skip_to {
            if is_bpmn(node, "extensionElements") || is_skipped_process(node) {
                skip_to = node.range().end;
            } else if is_misplaced(node) {
                misplaced.push((node, id));
            }
        }
        let namespace = node.tag_name().namespace();
        if namespace != Some(ns::BPMN) && namespace != Some(BPMNDI) {
            continue;
        }
        let Some(id) = own else {
            continue;
        };
        let at = node.range().start;
        if let Some(&earlier) = first.get(id) {
            sink.error_related(
                Code::DuplicateId,
                format!("duplicate id '{}'", quote(id)),
                Some(id),
                at,
                earlier,
            );
        } else {
            first.insert(id, at);
        }
    }
    misplaced
}

pub(super) fn is_skipped_process(node: Node<'_, '_>) -> bool {
    is_bpmn(node, "process")
        && node
            .attribute("isExecutable")
            .and_then(|v| parse_bool(v, false))
            != Some(true)
}

/// Whether `node` is a flow node, flow or condition with a parent that cannot
/// have one.
fn is_misplaced(node: Node<'_, '_>) -> bool {
    const CONTAINERS: &[&str] = &[
        "process",
        "subProcess",
        "transaction",
        "adHocSubProcess",
        "choreography",
        "subChoreography",
    ];
    let parents = match node.tag_name().name() {
        "conditionExpression" => &["sequenceFlow"],
        name if FLOW_ELEMENTS.contains(&name) => CONTAINERS,
        _ => return false,
    };
    namespace(node).is_none_or(|uri| uri == ns::BPMN)
        && node
            .parent_element()
            .is_none_or(|p| !parents.contains(&p.tag_name().name()))
}

pub(super) struct Context<'l> {
    pub(super) limits: &'l Limits,
    pub(super) java_delegates: JavaDelegatePolicy,
    pub(super) flow_elements: u32,
    pub(super) limit_reported: bool,
    pub(super) expressions: u32,
    pub(super) expression_limit_reported: bool,
    /// The messages of the document by their ID.
    pub(super) messages: HashMap<String, events::Message>,
    pub(super) target_namespace: Option<String>,
    /// The length of the message names so far. Each element has its own copy.
    pub(super) message_name_bytes: usize,
}

/// The process `versionTag`, a literal (ADR-0023): trimmed, absent if empty,
/// capped at `max` bytes and checked like other identifiers.
fn version_tag(node: Node<'_, '_>, max: usize, sink: &mut Sink) -> Option<String> {
    let (attr, _) = vendor_attribute(node, "versionTag")?;
    let value = attr.value().trim();
    if value.is_empty() {
        return None;
    }
    let eid = node.attribute("id");
    let at = attr.range_value().start;
    if value.len() > max {
        let message = format!("attribute 'versionTag' is longer than {max} bytes");
        sink.error(Code::ValueTooLong, message, eid, at);
        return None;
    }
    check_identifier(sink, eid, "attribute 'versionTag'", value, at);
    Some(value.to_owned())
}

fn compile_process(node: Node<'_, '_>, ctx: &mut Context<'_>, sink: &mut Sink) -> Compiled {
    let at = node.range().start;
    let id = required_id(node, ctx, sink);
    let eid = node.attribute("id");

    check_names(sink, eid, node, PROCESS_ATTRS, Severity::Warning);
    audit_attributes(
        node,
        &[
            "versionTag",
            "historyTimeToLive",
            "isStartableInTasklist",
            "taskPriority",
            "jobPriority",
        ],
        &["candidateStarterUsers", "candidateStarterGroups"],
        sink,
    );
    let history_ttl_days = vendor_attr(node, "historyTimeToLive").and_then(|v| {
        let days = parse_ttl_days(v);
        if days.is_none() {
            sink.error(
                Code::InvalidAttribute,
                format!(
                    "historyTimeToLive must be a number of days or P<n>D, not '{}'",
                    quote(v)
                ),
                eid,
                at,
            );
        }
        days
    });
    let startable_in_tasklist = match vendor_attr(node, "isStartableInTasklist") {
        None => true,
        Some(v) => parse_bool(v, true).unwrap_or_else(|| {
            sink.error(
                Code::InvalidAttribute,
                format!(
                    "isStartableInTasklist must be a boolean, not '{}'",
                    quote(v)
                ),
                eid,
                at,
            );
            true
        }),
    };

    let version_tag = version_tag(node, ctx.limits.max_name_len, sink);

    let mut process = CompiledProcess {
        key: id.unwrap_or_default().to_owned(),
        name: node.attribute("name").map(str::to_owned),
        version_tag,
        history_ttl_days,
        startable_in_tasklist,
        task_priority: None,
        job_priority: None,
        elements: Vec::new(),
        flows: Vec::new(),
        expressions: Vec::new(),
        root: Vec::new(),
        by_id: BTreeMap::new(),
        flow_by_id: BTreeMap::new(),
        line: 0,
    };

    process.task_priority = process_priority("taskPriority", node, ctx, sink, &mut process);
    process.job_priority = process_priority("jobPriority", node, ctx, sink, &mut process);
    let graph = compile_nodes(node, ctx, sink, &mut process);
    compile_flows(&graph, ctx, sink, &mut process);
    validate(at, &graph, sink, &process);
    Compiled {
        process,
        offset: to_u32(at),
    }
}

/// Counts one flow node or flow; reports `limit-flow-elements` once.
/// Returns false when the limit is exceeded.
pub(super) fn count_flow_element(ctx: &mut Context<'_>, sink: &mut Sink, at: usize) -> bool {
    ctx.flow_elements = ctx.flow_elements.saturating_add(1);
    if ctx.flow_elements <= ctx.limits.max_flow_elements {
        return true;
    }
    if !ctx.limit_reported {
        ctx.limit_reported = true;
        sink.error(
            Code::LimitFlowElements,
            format!(
                "the document has more than {} flow nodes and flows",
                ctx.limits.max_flow_elements
            ),
            None,
            at,
        );
    }
    false
}

/// The `id` of `node`, reporting `missing-id` and `id-too-long`.
pub(super) fn required_id<'a>(
    node: Node<'a, '_>,
    ctx: &Context<'_>,
    sink: &mut Sink,
) -> Option<&'a str> {
    let at = node.range().start;
    let Some(id) = node.attribute("id").filter(|id| !id.is_empty()) else {
        sink.error(
            Code::MissingId,
            format!("<{}> has no id", node.tag_name().name()),
            None,
            at,
        );
        return None;
    };
    if id.len() > ctx.limits.max_id_len {
        sink.error(
            Code::IdTooLong,
            format!(
                "the id '{}' is longer than {} bytes",
                quote(id),
                ctx.limits.max_id_len
            ),
            None,
            at,
        );
        return None;
    }
    if !is_ncname(id) {
        sink.error(
            Code::InvalidAttribute,
            format!("the id '{}' is not a valid NCName (xsd:ID)", quote(id)),
            None,
            at,
        );
        return None;
    }
    Some(id)
}

/// An XML NCName: a name without colons (BPMN `xsd:ID`). Control and
/// invisible characters never qualify, whatever the XML name ranges say.
pub(super) fn is_ncname(s: &str) -> bool {
    let start = |c: char| {
        matches!(c,
            'A'..='Z' | '_' | 'a'..='z' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}'
            | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
            | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}'
            | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
            | '\u{10000}'..='\u{EFFFF}')
    };
    let part = |c: char| {
        start(c)
            || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
    };
    let mut chars = s.chars();
    chars.next().is_some_and(|c| start(c) && !is_unsafe_char(c))
        && chars.all(|c| part(c) && !is_unsafe_char(c))
}

/// An expression to add to the table of a process.
pub(super) struct NewExpression<'a> {
    pub(super) owner: Owner,
    /// The element or flow named in a `limit-expressions` diagnostic.
    pub(super) element_id: Option<&'a str>,
    /// Where such a diagnostic points.
    pub(super) at: usize,
    pub(super) dialect: Dialect,
    pub(super) source: &'a str,
    /// Byte offset where `source` starts.
    pub(super) offset: usize,
}

/// Adds an expression, enforcing `max_expressions` for the whole document.
/// Returns `None` once the limit is exceeded; `limit-expressions` is
/// reported only for the first excess expression.
pub(super) fn add_expression(
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
    new: NewExpression<'_>,
) -> Option<ExprId> {
    ctx.expressions = ctx.expressions.saturating_add(1);
    if ctx.expressions > ctx.limits.max_expressions {
        if !ctx.expression_limit_reported {
            ctx.expression_limit_reported = true;
            sink.error(
                Code::LimitExpressions,
                format!(
                    "the document has more than {} expressions",
                    ctx.limits.max_expressions
                ),
                new.element_id,
                new.at,
            );
        }
        return None;
    }
    let id = ExprId(to_u32(process.expressions.len()));
    process.expressions.push(Expression {
        dialect: new.dialect,
        source: new.source.to_owned(),
        owner: new.owner,
        offset: to_u32(new.offset),
        line: 0,
        column: 0,
    });
    Some(id)
}

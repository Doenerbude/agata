//! Definitions, process selection, the ID registry and process attributes
//! (ADR-0024 point 1, plan section 2.8 rules 1-3 and 15).

use std::collections::{BTreeMap, HashMap};

use roxmltree::{Document, Node};

use super::flows::compile_flows;
use super::nodes::compile_nodes;
use super::validate::validate;
use super::{Compiled, Sink, to_u32};
use crate::diagnostics::Code;
use crate::expr::{Dialect, ExprId, Expression, Owner};
use crate::ext::{audit_attributes, parse_bool, vendor_attr};
use crate::model::CompiledProcess;
use crate::ns;
use crate::options::{JavaDelegatePolicy, Limits, ParseOptions};

const BPMNDI: &str = "http://www.omg.org/spec/BPMN/20100524/DI";

fn is_bpmn(node: Node, local: &str) -> bool {
    node.is_element()
        && node.tag_name().namespace() == Some(ns::BPMN)
        && node.tag_name().name() == local
}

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
    check_unique_ids(doc, sink);

    let mut ctx = Context {
        limits,
        java_delegates: opts.java_delegates,
        flow_elements: 0,
        limit_reported: false,
        expressions: 0,
        expression_limit_reported: false,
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
                    format!("isExecutable must be true or false, not '{}'", excerpt(v)),
                    id,
                    at,
                ),
            },
        }
    }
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
fn check_unique_ids(doc: &Document<'_>, sink: &mut Sink) {
    let mut first: HashMap<&str, usize> = HashMap::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        let namespace = node.tag_name().namespace();
        if namespace != Some(ns::BPMN) && namespace != Some(BPMNDI) {
            continue;
        }
        let Some(id) = node.attribute("id") else {
            continue;
        };
        let at = node.range().start;
        if let Some(&earlier) = first.get(id) {
            sink.error_related(
                Code::DuplicateId,
                format!("duplicate id '{}'", excerpt(id)),
                Some(id),
                at,
                earlier,
            );
        } else {
            first.insert(id, at);
        }
    }
}

pub(super) struct Context<'l> {
    pub(super) limits: &'l Limits,
    pub(super) java_delegates: JavaDelegatePolicy,
    pub(super) flow_elements: u32,
    pub(super) limit_reported: bool,
    pub(super) expressions: u32,
    pub(super) expression_limit_reported: bool,
}

fn compile_process(node: Node<'_, '_>, ctx: &mut Context<'_>, sink: &mut Sink) -> Compiled {
    let at = node.range().start;
    let id = required_id(node, ctx, sink);
    let eid = node.attribute("id");

    audit_attributes(
        node,
        &["versionTag", "historyTimeToLive", "isStartableInTasklist"],
        &[
            "taskPriority",
            "jobPriority",
            "candidateStarterUsers",
            "candidateStarterGroups",
        ],
        sink,
    );
    let history_ttl_days = vendor_attr(node, "historyTimeToLive").and_then(|v| {
        let days = parse_ttl_days(v);
        if days.is_none() {
            sink.error(
                Code::InvalidAttribute,
                format!(
                    "historyTimeToLive must be a number of days or P<n>D, not '{}'",
                    excerpt(v)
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
                    excerpt(v)
                ),
                eid,
                at,
            );
            true
        }),
    };

    let mut process = CompiledProcess {
        key: id.unwrap_or_default().to_owned(),
        name: node.attribute("name").map(str::to_owned),
        version_tag: vendor_attr(node, "versionTag").map(str::to_owned),
        history_ttl_days,
        startable_in_tasklist,
        elements: Vec::new(),
        flows: Vec::new(),
        expressions: Vec::new(),
        root: Vec::new(),
        by_id: BTreeMap::new(),
        flow_by_id: BTreeMap::new(),
        line: 0,
    };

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
                excerpt(id),
                ctx.limits.max_id_len
            ),
            None,
            at,
        );
        return None;
    }
    Some(id)
}

/// At most 120 characters of input in a message.
fn excerpt(s: &str) -> String {
    match s.char_indices().nth(120) {
        None => s.to_owned(),
        Some((cut, _)) => format!("{}…", &s[..cut]),
    }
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
    });
    Some(id)
}

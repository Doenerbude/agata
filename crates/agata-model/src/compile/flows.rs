//! Sequence flows, defaults, conditions and the gateway rules (plan section
//! 2.8, rules 4 and 7-11).

use roxmltree::Node;

use super::content::{
    EXPRESSION_ATTRS, check_attributes, expression_text, is_bpmn, is_foreign, reject_child,
    reject_text,
};
use super::extensions::report_unread;
use super::nodes::Graph;
use super::process::{Context, NewExpression, add_expression};
use super::{Sink, to_u32};
use crate::diagnostics::{Code, quote};
use crate::expr::{ExprId, Owner, classify_condition};
use crate::ext::vendor_attr;
use crate::model::{Behavior, CompiledProcess, FlowIdx, GatewayKind, SequenceFlow};

const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

const CONDITION: &str = "conditionExpression";
const FLOW_ATTRS: &[&str] = &["id", "name", "sourceRef", "targetRef", "isImmediate"];

/// Elements of a flow that have no effect, also not in Camunda 7.
const NO_EFFECT: &[&str] = &[
    "documentation",
    "auditing",
    "monitoring",
    "categoryValueRef",
];

/// Checks the attributes and the content of a flow and returns its condition.
/// A condition in a wrong namespace is reported and only returned if there is no
/// other one, so that no rule reports it as missing.
fn check_flow<'a, 'i>(node: Node<'a, 'i>, id: &str, sink: &mut Sink) -> Option<Node<'a, 'i>> {
    check_attributes(sink, Some(id), node, FLOW_ATTRS, &[]);
    reject_text(sink, Some(id), node);
    let mut condition: Option<Node<'a, 'i>> = None;
    let mut wrong = None;
    for child in node.children().filter(|n| n.is_element()) {
        if child.tag_name().name() == CONDITION {
            if !is_bpmn(child, CONDITION) {
                reject_child(sink, Some(id), child);
                wrong = Some(child);
                continue;
            }
            if let Some(first) = condition {
                sink.error_related(
                    Code::UnsupportedElement,
                    "the sequence flow has more than one <conditionExpression>".into(),
                    Some(id),
                    child.range().start,
                    first.range().start,
                );
            }
            condition.get_or_insert(child);
        } else if is_bpmn(child, "extensionElements") {
            report_unread(sink, Some(id), child);
        } else if !NO_EFFECT.iter().any(|name| is_bpmn(child, name)) && !is_foreign(child, &[]) {
            reject_child(sink, Some(id), child);
        }
    }
    condition.or(wrong)
}

pub(super) fn compile_flows<'a>(
    graph: &Graph<'a, '_>,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) {
    // Pass 1: flows, in document order.
    let mut condition_nodes: Vec<Option<Node<'a, '_>>> = Vec::new();
    for &node in &graph.flow_nodes {
        let id = node.attribute("id").unwrap_or_default();
        let at = node.range().start;
        let condition = check_flow(node, id, sink);
        let mut endpoint = |attr: &str| -> Option<Option<crate::model::ElementIdx>> {
            let Some(reference) = node.attribute(attr) else {
                sink.error(
                    Code::MissingAttribute,
                    format!("the sequence flow has no {attr}"),
                    Some(id),
                    at,
                );
                return None;
            };
            if let Some(&idx) = process.by_id.get(reference) {
                return Some(Some(idx));
            }
            if graph.dropped || graph.rejected.contains(reference) {
                return Some(None);
            }
            sink.error(
                Code::UnresolvedReference,
                format!(
                    "{attr} '{}' is not a flow node of this process",
                    quote(reference)
                ),
                Some(id),
                at,
            );
            None
        };
        let source = endpoint("sourceRef");
        let target = endpoint("targetRef");
        let (Some(Some(source)), Some(Some(target))) = (source, target) else {
            continue;
        };
        let idx = FlowIdx(to_u32(process.flows.len()));
        process.flows.push(SequenceFlow {
            id: id.to_owned(),
            name: node.attribute("name").map(str::to_owned),
            source,
            target,
            condition: None,
            offset: to_u32(at),
            line: 0,
        });
        process.flow_by_id.insert(id.to_owned(), idx);
        process.elements[source.0 as usize].outgoing.push(idx);
        process.elements[target.0 as usize].incoming.push(idx);
        condition_nodes.push(condition);
    }

    // Pass 2: `default` attributes.
    for (ei, &node) in graph.element_nodes.iter().enumerate() {
        let Some(default) = node.attribute("default") else {
            continue;
        };
        let element = &process.elements[ei];
        let at = node.range().start;
        let allowed = matches!(
            element.behavior,
            Behavior::Task
                | Behavior::ManualTask
                | Behavior::UserTask(_)
                | Behavior::ServiceTask(_)
                | Behavior::SendTask(_)
                | Behavior::ReceiveTask(_)
                | Behavior::BusinessRuleTask(_)
                | Behavior::Gateway(GatewayKind::Exclusive | GatewayKind::Inclusive)
        );
        let id = Some(element.id.clone());
        if !allowed {
            sink.error(
                Code::InvalidAttribute,
                "default is only valid on activities and exclusive or inclusive gateways".into(),
                id.as_deref(),
                at,
            );
            continue;
        }
        match process.flow_by_id.get(default).copied() {
            None if graph.dropped => {}
            None => sink.error(
                Code::UnresolvedReference,
                format!(
                    "default '{}' is not a sequence flow of this process",
                    quote(default)
                ),
                id.as_deref(),
                at,
            ),
            Some(f) if process.flows[f.0 as usize].source.0 as usize != ei => sink.error(
                Code::InvalidDefaultFlow,
                format!("default '{}' does not leave this element", quote(default)),
                id.as_deref(),
                at,
            ),
            Some(f) => process.elements[ei].default_flow = Some(f),
        }
    }

    // Pass 3: conditions.
    for (fi, cond) in condition_nodes.iter().enumerate() {
        let Some(cond) = *cond else { continue };
        let flow = &process.flows[fi];
        let source = &process.elements[flow.source.0 as usize];
        let ignored = match source.behavior {
            Behavior::Gateway(GatewayKind::Parallel) => true,
            Behavior::StartEvent(_)
            | Behavior::EndEvent(_)
            | Behavior::IntermediateThrowEvent
            | Behavior::MessageThrowEvent(_)
            | Behavior::Gateway(_) => false,
            _ => source.default_flow == Some(FlowIdx(to_u32(fi))),
        };
        let flow_id = flow.id.clone();
        if ignored {
            sink.warning(
                Code::ConditionIgnored,
                "a condition on this flow is ignored".into(),
                Some(&flow_id),
                cond.range().start,
            );
            continue;
        }
        let expr = compile_condition(cond, &flow_id, FlowIdx(to_u32(fi)), ctx, sink, process);
        process.flows[fi].condition = expr;
    }

    // Pass 4: gateway rules.
    for (ei, &node) in graph.element_nodes.iter().enumerate() {
        let element = &process.elements[ei];
        let Behavior::Gateway(kind) = element.behavior else {
            continue;
        };
        let at = node.range().start;
        let id = element.id.as_str();
        let outgoing = &element.outgoing;
        let has_condition = |f: &FlowIdx| condition_nodes[f.0 as usize].is_some();
        match kind {
            GatewayKind::Parallel if outgoing.is_empty() => no_outgoing(sink, id, at),
            GatewayKind::Exclusive => {
                let mut err =
                    |msg: &str| sink.error(Code::ExclusiveGatewayFlows, msg.into(), Some(id), at);
                match (outgoing.as_slice(), element.default_flow) {
                    ([], _) => no_outgoing(sink, id, at),
                    ([only], _) => {
                        if has_condition(only) {
                            err("a gateway with one outgoing flow must not have a condition");
                        }
                    }
                    (flows, Some(default)) => {
                        if has_condition(&default) {
                            err("the default flow must not have a condition");
                        } else if flows.iter().any(|f| *f != default && !has_condition(f)) {
                            err("with a default flow, every other flow needs a condition");
                        }
                    }
                    (flows, None) => {
                        let mut unconditioned = flows.iter().filter(|f| !has_condition(f));
                        let first = unconditioned.next();
                        if unconditioned.next().is_some() {
                            err(
                                "more than one outgoing flow has no condition and there is no default flow",
                            );
                        } else if let Some(flow) = first {
                            sink.warning(
                                Code::ExclusiveGatewayFlows,
                                format!(
                                    "the outgoing flow '{}' has no condition and is not the default flow: \
                                     it is taken if no flow before it matches, and the conditions of \
                                     the flows after it are never evaluated",
                                    quote(&process.flows[flow.0 as usize].id)
                                ),
                                Some(id),
                                at,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn no_outgoing(sink: &mut Sink, id: &str, at: usize) {
    sink.error(
        Code::GatewayWithoutOutgoing,
        "the gateway has no outgoing flow".into(),
        Some(id),
        at,
    );
}

/// Compiles a `conditionExpression` (ADR-0023, rules 1-3).
fn compile_condition(
    cond: Node<'_, '_>,
    flow_id: &str,
    flow: FlowIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Option<ExprId> {
    let at = cond.range().start;
    check_attributes(sink, Some(flow_id), cond, EXPRESSION_ATTRS, &["resource"]);
    let (text, first) = expression_text(sink, Some(flow_id), cond);
    let mut invalid = |code: Code, message: String| {
        sink.error(code, message, Some(flow_id), at);
        None
    };
    if let Some(t) = cond
        .attributes()
        .find(|a| a.namespace() == Some(XSI) && a.name() == "type")
    {
        let local = t.value().rsplit(':').next().unwrap_or_default();
        if local != "tFormalExpression" {
            return invalid(
                Code::InvalidAttribute,
                "a condition must have xsi:type tFormalExpression".into(),
            );
        }
    }
    if vendor_attr(cond, "resource").is_some() {
        return invalid(
            Code::InvalidAttribute,
            "a condition with camunda:resource is not supported".into(),
        );
    }
    let (dialect, source, skip) =
        match classify_condition(&text, cond.attribute("language"), ctx.limits.max_expr_len) {
            Ok(v) => v,
            Err(Code::ValueTooLong) => {
                return invalid(
                    Code::ValueTooLong,
                    format!(
                        "the condition is longer than {} bytes",
                        ctx.limits.max_expr_len
                    ),
                );
            }
            Err(Code::UnsupportedExpressionLanguage) => {
                return invalid(
                    Code::UnsupportedExpressionLanguage,
                    format!(
                        "the condition language '{}' is not supported (planned: ENG-12 (S))",
                        quote(cond.attribute("language").unwrap_or_default())
                    ),
                );
            }
            Err(code) => return invalid(code, "the condition is empty".into()),
        };
    add_expression(
        ctx,
        sink,
        process,
        NewExpression {
            owner: Owner::Flow(flow),
            element_id: Some(flow_id),
            at,
            dialect,
            source,
            offset: first.unwrap_or(at) + skip,
        },
    )
}

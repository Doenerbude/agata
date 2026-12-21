//! Sequence flows, defaults, conditions and the gateway rules (plan section
//! 2.8, rules 4 and 7-11).

use roxmltree::Node;

use super::nodes::Graph;
use super::process::Context;
use super::{Sink, to_u32};
use crate::diagnostics::Code;
use crate::expr::{ExprId, Expression, Owner, classify_condition};
use crate::ext::vendor_attr;
use crate::model::{Behavior, CompiledProcess, FlowIdx, GatewayKind, SequenceFlow};
use crate::ns;

const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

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
            if graph.rejected.contains(reference) {
                return Some(None);
            }
            sink.error(
                Code::UnresolvedReference,
                format!(
                    "{attr} '{}' is not a flow node of this process",
                    excerpt(reference)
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
        condition_nodes.push(
            node.children()
                .find(|n| n.is_element() && is_bpmn(*n, "conditionExpression")),
        );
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
            None => sink.error(
                Code::UnresolvedReference,
                format!(
                    "default '{}' is not a sequence flow of this process",
                    excerpt(default)
                ),
                id.as_deref(),
                at,
            ),
            Some(f) if process.flows[f.0 as usize].source.0 as usize != ei => sink.error(
                Code::InvalidDefaultFlow,
                format!("default '{}' does not leave this element", excerpt(default)),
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
                        let unconditioned = flows.iter().filter(|f| !has_condition(f)).count();
                        if unconditioned > 1 {
                            err(
                                "more than one outgoing flow has no condition and there is no default flow",
                            );
                        } else if unconditioned == 1 {
                            sink.warning(
                                Code::ExclusiveGatewayFlows,
                                "one outgoing flow has no condition and acts as the default".into(),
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

fn is_bpmn(node: Node<'_, '_>, local: &str) -> bool {
    node.tag_name().namespace() == Some(ns::BPMN) && node.tag_name().name() == local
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
    let mut text = String::new();
    let mut first = None;
    for t in cond.children().filter(|n| n.is_text()) {
        first.get_or_insert(t.range().start);
        text.push_str(t.text().unwrap_or_default());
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
                        excerpt(cond.attribute("language").unwrap_or_default())
                    ),
                );
            }
            Err(code) => return invalid(code, "the condition is empty".into()),
        };
    ctx.expressions = ctx.expressions.saturating_add(1);
    if ctx.expressions > ctx.limits.max_expressions {
        if !ctx.expression_limit_reported {
            ctx.expression_limit_reported = true;
            return invalid(
                Code::LimitExpressions,
                format!(
                    "the document has more than {} expressions",
                    ctx.limits.max_expressions
                ),
            );
        }
        return None;
    }
    let id = ExprId(to_u32(process.expressions.len()));
    process.expressions.push(Expression {
        dialect,
        source: source.to_owned(),
        owner: Owner::Flow(flow),
        offset: to_u32(first.unwrap_or(at) + skip),
        line: 0,
    });
    Some(id)
}

fn excerpt(s: &str) -> String {
    match s.char_indices().nth(120) {
        None => s.to_owned(),
        Some((cut, _)) => format!("{}…", &s[..cut]),
    }
}

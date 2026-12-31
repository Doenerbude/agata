//! Flow nodes: the element classification table (ADR-0024 point 2, plan
//! section 2.7) and their compilation.

use std::collections::HashSet;

use roxmltree::Node;

use super::content::{check_names, is_foreign, reject_child};
use super::process::{Context, count_flow_element, required_id};
use super::tasks;
use super::{Sink, to_u32};
use super::{events, extensions};
use crate::diagnostics::{Code, Severity, quote};
use crate::model::{Behavior, CompiledProcess, Element, ElementIdx, EndResult, GatewayKind};
use crate::ns;

/// Local names of BPMN flow nodes and flows: they need an ID and count
/// towards `max_flow_elements`.
pub(super) const FLOW_ELEMENTS: &[&str] = &[
    "startEvent",
    "endEvent",
    "intermediateCatchEvent",
    "intermediateThrowEvent",
    "boundaryEvent",
    "exclusiveGateway",
    "parallelGateway",
    "inclusiveGateway",
    "eventBasedGateway",
    "complexGateway",
    "task",
    "serviceTask",
    "userTask",
    "manualTask",
    "scriptTask",
    "businessRuleTask",
    "sendTask",
    "receiveTask",
    "subProcess",
    "transaction",
    "adHocSubProcess",
    "callActivity",
    "sequenceFlow",
];

/// Children of a process that are skipped silently.
const IGNORED: &[&str] = &[
    "documentation",
    "extensionElements",
    "laneSet",
    "textAnnotation",
    "association",
    "group",
    "dataObject",
    "dataObjectReference",
    "dataStoreReference",
    "property",
    "auditing",
    "monitoring",
];

/// Children of a flow node that this module or [`tasks`] reads or reports,
/// besides the event definitions.
const NODE_CONTENT: &[&str] = &[
    "performer",
    "resourceRole",
    "humanPerformer",
    "potentialOwner",
    "dataInputAssociation",
    "dataOutputAssociation",
    "multiInstanceLoopCharacteristics",
    "standardLoopCharacteristics",
    "ioSpecification",
];

/// Children of a flow node that have no effect, also not in Camunda 7.
const NODE_NO_EFFECT: &[&str] = &[
    "documentation",
    "extensionElements",
    "auditing",
    "monitoring",
    "categoryValueRef",
    "incoming",
    "outgoing",
    "property",
    "rendering",
    "dataInput",
    "dataOutput",
    "inputSet",
    "outputSet",
];

/// The attributes that BPMN has for the supported flow nodes. Whether one fits
/// the element is not checked, except for `default`.
const NODE_ATTRS: &[&str] = &[
    "id",
    "name",
    "default",
    "isForCompensation",
    "startQuantity",
    "completionQuantity",
    "implementation",
    "operationRef",
    "messageRef",
    "gatewayDirection",
    "instantiate",
    "eventGatewayType",
    "isInterrupting",
    "parallelMultiple",
    "attachedToRef",
    "cancelActivity",
];

pub(super) const PLANNED_M5: &str = "planned: M5";
const PLANNED_ENG4: &str = "planned: ENG-4 (S)";

/// Rejected flow nodes and their hints.
fn rejected_element(local: &str) -> Option<Option<&'static str>> {
    match local {
        "subProcess" | "callActivity" => Some(Some(PLANNED_M5)),
        "scriptTask" | "complexGateway" | "transaction" | "adHocSubProcess" => Some(None),
        _ => None,
    }
}

/// The compiled flow nodes of a process, with the XML needed by the flow pass.
pub(super) struct Graph<'a, 'i> {
    /// Parallel to `CompiledProcess::elements`.
    pub(super) element_nodes: Vec<Node<'a, 'i>>,
    pub(super) flow_nodes: Vec<Node<'a, 'i>>,
    /// IDs of flow nodes that were rejected: references to them are not
    /// reported again.
    pub(super) rejected: HashSet<&'a str>,
    /// A flow node or flow was dropped for a missing or invalid ID. Errors
    /// that only follow from the missing element are suppressed.
    pub(super) dropped: bool,
}

pub(super) fn compile_nodes<'a, 'i>(
    process_node: Node<'a, 'i>,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Graph<'a, 'i> {
    let mut graph = Graph {
        element_nodes: Vec::new(),
        flow_nodes: Vec::new(),
        rejected: HashSet::new(),
        dropped: false,
    };
    for child in process_node.children().filter(|n| n.is_element()) {
        let local = child.tag_name().name();
        if child.tag_name().namespace() != Some(ns::BPMN) {
            if !is_foreign(child, FLOW_ELEMENTS) {
                reject_child(sink, child.attribute("id"), child);
                graph.dropped |= FLOW_ELEMENTS.contains(&local);
            }
            continue;
        }
        if !FLOW_ELEMENTS.contains(&local) {
            if !IGNORED.contains(&local) {
                sink.error(
                    Code::UnsupportedElement,
                    format!("<{}> is not supported", quote(local)),
                    child.attribute("id"),
                    child.range().start,
                );
            }
            continue;
        }
        if !count_flow_element(ctx, sink, child.range().start) {
            break;
        }
        let Some(id) = required_id(child, ctx, sink) else {
            graph.dropped = true;
            continue;
        };
        if local == "sequenceFlow" {
            graph.flow_nodes.push(child);
            continue;
        }
        let idx = ElementIdx(to_u32(process.elements.len()));
        let Some(behavior) = classify(local, child, idx, ctx, sink, process) else {
            graph.rejected.insert(id);
            continue;
        };
        let audited = match local {
            "startEvent" | "serviceTask" | "sendTask" | "userTask" | "businessRuleTask" => true,
            _ => message_definition(local, child).is_some(),
        };
        let ext = extensions::compile(child, idx, &behavior, audited, ctx, sink, process);
        process.elements.push(Element {
            id: id.to_owned(),
            name: child.attribute("name").map(str::to_owned),
            parent: None,
            behavior,
            incoming: Vec::new(),
            outgoing: Vec::new(),
            default_flow: None,
            asynchrony: ext.asynchrony,
            retry_time_cycle: ext.retry_time_cycle,
            job_priority: ext.job_priority,
            io: ext.io,
            properties: ext.properties,
            offset: to_u32(child.range().start),
            line: 0,
        });
        graph.element_nodes.push(child);
        process.root.push(idx);
        process.by_id.insert(id.to_owned(), idx);
    }
    events::attach(&graph, sink, process);
    graph
}

fn reject(sink: &mut Sink, code: Code, node: Node<'_, '_>, what: &str, hint: Option<&str>) {
    let message = match hint {
        Some(h) => format!("{what} is not supported ({h})"),
        None => format!("{what} is not supported"),
    };
    sink.error(code, message, node.attribute("id"), node.range().start);
}

/// The first message definition of a throw or end event.
fn message_definition<'a, 'i>(local: &str, node: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    if !matches!(local, "endEvent" | "intermediateThrowEvent") {
        return None;
    }
    let mut definitions = events::definitions(node).into_iter();
    definitions.find(|n| n.tag_name().name() == "messageEventDefinition")
}

/// Compiles one flow node to its behavior. `None` means it was rejected (an
/// error is reported).
fn classify<'a>(
    local: &str,
    node: Node<'a, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Option<Behavior> {
    if let Some(hint) = rejected_element(local) {
        reject(
            sink,
            Code::UnsupportedElement,
            node,
            &format!("<{local}>"),
            hint,
        );
        return None;
    }
    check_names(
        sink,
        node.attribute("id"),
        node,
        NODE_ATTRS,
        Severity::Warning,
    );
    let mut result = if local == "intermediateCatchEvent" {
        events::compile_catch_event(node, idx, ctx, sink, process)
    } else if local == "startEvent" {
        events::compile_start_event(node, idx, ctx, sink, process)
    } else if local == "boundaryEvent" {
        events::compile_boundary_event(node, idx, ctx, sink, process)
    } else if local == "receiveTask" {
        events::compile_receive_task(node, idx, ctx, sink, process)
    } else {
        Some(match local {
            "endEvent" => Behavior::EndEvent(EndResult::None),
            "intermediateThrowEvent" => Behavior::IntermediateThrowEvent,
            "exclusiveGateway" => Behavior::Gateway(GatewayKind::Exclusive),
            "parallelGateway" => Behavior::Gateway(GatewayKind::Parallel),
            "inclusiveGateway" | "eventBasedGateway" => {
                let (kind, name) = if local == "inclusiveGateway" {
                    (GatewayKind::Inclusive, "<inclusiveGateway>")
                } else {
                    (GatewayKind::EventBased, "<eventBasedGateway>")
                };
                // Parsed (so flows resolve) but rejected.
                reject(
                    sink,
                    Code::UnsupportedElement,
                    node,
                    name,
                    Some(PLANNED_ENG4),
                );
                Behavior::Gateway(kind)
            }
            "task" => Behavior::Task,
            "manualTask" => Behavior::ManualTask,
            "userTask" | "serviceTask" | "sendTask" | "businessRuleTask" => {
                tasks::compile_task(local, node, idx, ctx, sink, process)
            }
            _ => {
                // Unreachable while `FLOW_ELEMENTS` and this match agree.
                reject(
                    sink,
                    Code::UnsupportedElement,
                    node,
                    &format!("<{}>", quote(local)),
                    None,
                );
                return None;
            }
        })
    };
    // Camunda 7 reads the implementation at this definition.
    if let Some(definition) = message_definition(local, node) {
        if events::definitions(node).len() > 1 {
            sink.error(
                Code::UnsupportedEventDefinition,
                format!("<{local}> with more than one event definition is not supported"),
                node.attribute("id"),
                node.range().start,
            );
            return None;
        }
        if let Some(task) = tasks::compile_message_event(node, definition, idx, ctx, sink, process)
        {
            result = Some(match local {
                "endEvent" => Behavior::EndEvent(EndResult::Message(task)),
                _ => Behavior::MessageThrowEvent(task),
            });
        }
    }
    for child in node.children().filter(|n| n.is_element()) {
        let name = child.tag_name().name();
        if child.tag_name().namespace() != Some(ns::BPMN) {
            if name.ends_with("EventDefinition") || !is_foreign(child, NODE_CONTENT) {
                reject_child(sink, node.attribute("id"), child);
            } else if name == "extensionElements" {
                sink.warning(
                    Code::UnknownExtension,
                    "<extensionElements> is not in the namespace of BPMN and is ignored".into(),
                    node.attribute("id"),
                    child.range().start,
                );
            }
            continue;
        }
        match name {
            // User tasks read these two.
            "humanPerformer" | "potentialOwner" if local == "userTask" => {}
            "humanPerformer" | "potentialOwner" | "performer" | "resourceRole" => sink.warning(
                Code::UnsupportedElement,
                format!("<{name}> assigns nobody in <{local}> and is ignored"),
                node.attribute("id"),
                child.range().start,
            ),
            "dataInputAssociation" | "dataOutputAssociation" => sink.warning(
                Code::DataAssociationIgnored,
                format!("<{}> is ignored; use camunda:inputOutput", quote(name)),
                node.attribute("id"),
                child.range().start,
            ),
            "multiInstanceLoopCharacteristics" => {
                reject(
                    sink,
                    Code::UnsupportedElement,
                    child_of(node, child),
                    "<multiInstanceLoopCharacteristics>",
                    Some(PLANNED_M5),
                );
                result = None;
            }
            "standardLoopCharacteristics" | "ioSpecification" => {
                reject(
                    sink,
                    Code::UnsupportedElement,
                    child_of(node, child),
                    &format!("<{}>", quote(name)),
                    None,
                );
                result = None;
            }
            _ if name.ends_with("EventDefinition") => {
                if matches!(
                    (local, name),
                    ("intermediateCatchEvent" | "boundaryEvent", _)
                        | ("startEvent", "timerEventDefinition")
                        | (
                            "endEvent" | "intermediateThrowEvent",
                            "messageEventDefinition"
                        )
                ) {
                    // It has been read or refused.
                } else if let Some(hint) = event_definition_rejection(local, name) {
                    reject(
                        sink,
                        Code::UnsupportedEventDefinition,
                        node,
                        &format!("<{}> with <{}>", quote(local), quote(name)),
                        hint,
                    );
                    result = None;
                } else if let (Some(Behavior::EndEvent(r)), "terminateEventDefinition") =
                    (result.as_mut(), name)
                {
                    *r = EndResult::Terminate;
                }
            }
            _ if NODE_CONTENT.contains(&name) || NODE_NO_EFFECT.contains(&name) => {}
            _ => reject_child(sink, node.attribute("id"), child),
        }
    }
    result
}

/// Errors on a child are reported on the owning element.
fn child_of<'a, 'i>(owner: Node<'a, 'i>, _child: Node<'a, 'i>) -> Node<'a, 'i> {
    owner
}

/// `Some(hint)` if the event definition is not supported on this event.
fn event_definition_rejection(event: &str, definition: &str) -> Option<Option<&'static str>> {
    let planned = match (event, definition) {
        ("startEvent", "messageEventDefinition") => true,
        ("endEvent", "errorEventDefinition") => true,
        ("endEvent", "terminateEventDefinition") => return None,
        _ => false,
    };
    Some(planned.then_some(PLANNED_M5))
}

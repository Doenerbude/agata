//! Events that wait (ENG-2, ENG-6, ENG-7, ADR-0077, ADR-0078, ADR-0079): so far, start events
//! with a timer, boundary events with a timer or a message, intermediate catch events with a
//! date, a duration or a message, and receive tasks.

use std::collections::{HashMap, HashSet};

use roxmltree::Node;

use super::Sink;
use super::content::{check_attributes, is_bpmn, is_foreign, reject_child, reject_text};
use super::nodes::{Graph, PLANNED_M5};
use super::process::Context;
use super::tasks::{self, Content, Tc};
use crate::diagnostics::{Code, quote};
use crate::expr::{Dialect, Owner};
use crate::ext::{VendorNs, parse_bool};
use crate::model::{
    Behavior, BoundaryEventDef, BoundaryTrigger, CatchEvent, CompiledProcess, ElementIdx,
    MAX_MESSAGE_NAME, MessageDef, RepeatingTimerDef, StartEventDef, TimerDef,
};
use crate::ns;

/// The children of a `timerEventDefinition` that say when it fires.
const TIMES: &[&str] = &["timeDate", "timeDuration", "timeCycle"];

const WITHOUT_DEFINITION: &str =
    "without an event definition, such as <timerEventDefinition>, is not possible";

/// The most bytes that the message names of a document have together, counted at each element
/// that waits. Otherwise, a small document could make a large process.
const MAX_MESSAGE_NAMES: usize = 1024 * 1024;

/// A `bpmn:message`. It is checked only where an element waits for it.
#[derive(Debug, Clone)]
pub(super) struct Message {
    /// The name and where it starts in the document.
    name: Option<(String, usize)>,
}

/// The messages of a document. Of those with the same ID, which is an error, the first counts.
pub(super) fn messages(root: Node<'_, '_>) -> HashMap<String, Message> {
    let mut messages = HashMap::new();
    for node in root.children().filter(|n| is_bpmn(*n, "message")) {
        let Some(id) = node.attribute("id") else {
            continue;
        };
        let name = node.attribute_node("name");
        let message = Message {
            name: name.map(|name| (name.value().to_owned(), name.range_value().start)),
        };
        messages.entry(id.to_owned()).or_insert(message);
    }
    messages
}

/// The definitions of an event, such as `timerEventDefinition`.
pub(super) fn definitions<'a, 'i>(node: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    node.children()
        .filter(|n| n.is_element() && n.tag_name().namespace() == Some(ns::BPMN))
        .filter(|n| n.tag_name().name().ends_with("EventDefinition"))
        .collect()
}

/// `None` if the event is refused; an error is reported then. Definitions without a timer
/// are left to the caller.
pub(super) fn compile_start_event<'a>(
    node: Node<'a, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Option<Behavior> {
    let start = tasks::compile_start_event(node, idx, ctx, sink, process);
    let mut tc = Tc::new(node, Owner::Element(idx), ctx, sink, process);
    let definitions = definitions(node);
    let timers = definitions
        .iter()
        .filter(|n| is_bpmn(**n, "timerEventDefinition"));
    let Some(definition) = timers.copied().next() else {
        return Some(Behavior::StartEvent(start));
    };
    if definitions.len() > 1 {
        let message = "<startEvent> with more than one event definition is not supported".into();
        tc.error_at(Code::UnsupportedEventDefinition, message, tc.at());
        return None;
    }
    let timer = Some(tc.timer(definition)?);
    Some(Behavior::StartEvent(StartEventDef { timer, ..start }))
}

/// `None` if the event is refused; an error is reported then.
pub(super) fn compile_catch_event<'a>(
    node: Node<'a, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Option<Behavior> {
    let mut tc = Tc::new(node, Owner::Element(idx), ctx, sink, process);
    let problem = match definitions(node)[..] {
        [definition] if is_bpmn(definition, "timerEventDefinition") => {
            let timer = match tc.timer(definition)? {
                RepeatingTimerDef::Date(time) => TimerDef::Date(time),
                RepeatingTimerDef::Duration(time) => TimerDef::Duration(time),
                RepeatingTimerDef::Cycle(_) => {
                    let message = format!("<timeCycle> is not supported ({PLANNED_M5})");
                    tc.error_at(Code::UnsupportedEventDefinition, message, tc.at());
                    return None;
                }
            };
            return Some(Behavior::IntermediateCatchEvent(CatchEvent::Timer(timer)));
        }
        [definition] if is_bpmn(definition, "messageEventDefinition") => {
            let message = tc.message_event(definition)?;
            return Some(Behavior::IntermediateCatchEvent(CatchEvent::Message(
                message,
            )));
        }
        [definition] => {
            let name = definition.tag_name().name();
            let hint = match name {
                "linkEventDefinition" => format!(" ({PLANNED_M5})"),
                _ => String::new(),
            };
            format!("with <{}> is not supported{hint}", quote(name))
        }
        [] => WITHOUT_DEFINITION.into(),
        _ => "with more than one event definition is not supported".into(),
    };
    let message = format!("<intermediateCatchEvent> {problem}");
    tc.error_at(Code::UnsupportedEventDefinition, message, tc.at());
    None
}

/// `None` if the task is refused; an error is reported then.
pub(super) fn compile_receive_task<'a>(
    node: Node<'a, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Option<Behavior> {
    let mut tc = Tc::new(node, Owner::Element(idx), ctx, sink, process);
    Some(Behavior::ReceiveTask(tc.message(node)?))
}

/// `None` if the event is refused; an error is reported then. Its activity can come later
/// in the document, so [`attach`] finds it.
pub(super) fn compile_boundary_event<'a>(
    node: Node<'a, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Option<Behavior> {
    let mut tc = Tc::new(node, Owner::Element(idx), ctx, sink, process);
    let trigger = match definitions(node)[..] {
        [definition] if is_bpmn(definition, "timerEventDefinition") => {
            BoundaryTrigger::Timer(tc.timer(definition)?)
        }
        [definition] if is_bpmn(definition, "messageEventDefinition") => {
            BoundaryTrigger::Message(tc.message_event(definition)?)
        }
        ref definitions => {
            let problem = match definitions {
                [definition] => {
                    let name = definition.tag_name().name();
                    let hint = match name {
                        "errorEventDefinition" => format!(" ({PLANNED_M5})"),
                        _ => String::new(),
                    };
                    format!("with <{}> is not supported{hint}", quote(name))
                }
                [] => WITHOUT_DEFINITION.into(),
                _ => "with more than one event definition is not supported".into(),
            };
            let message = format!("<boundaryEvent> {problem}");
            tc.error_at(Code::UnsupportedEventDefinition, message, tc.at());
            return None;
        }
    };
    let interrupts = match node.attribute("cancelActivity") {
        None => true,
        Some(value) => match parse_bool(value, false) {
            Some(interrupts) => interrupts,
            None => {
                let message = "attribute 'cancelActivity' must be true or false".to_owned();
                tc.error_at(Code::InvalidAttribute, message, tc.at());
                return None;
            }
        },
    };
    Some(Behavior::BoundaryEvent(BoundaryEventDef {
        attached_to: idx,
        interrupts,
        trigger,
    }))
}

/// Finds the activities of the boundary events, after all elements are there, and warns
/// about what surprises.
pub(super) fn attach(graph: &Graph<'_, '_>, sink: &mut Sink, process: &mut CompiledProcess) {
    // Those whose outputs an event can prevent.
    let mut warned = vec![false; process.elements.len()];
    // The messages of the boundary events that are attached so far.
    let mut names = HashSet::new();
    for (idx, node) in graph.element_nodes.iter().enumerate() {
        if process.elements[idx].behavior.boundary().is_none() {
            continue;
        }
        let at = node.range().start;
        let id = process.elements[idx].id.clone();
        let mut error = |code, message| sink.error(code, message, Some(&id), at);
        let Some(reference) = node.attribute("attachedToRef") else {
            let message = "the boundary event has no attachedToRef".to_owned();
            error(Code::MissingAttribute, message);
            continue;
        };
        let Some(&activity) = process.by_id.get(reference) else {
            if !graph.dropped && !graph.rejected.contains(reference) {
                let name = quote(reference);
                let message = format!(
                    "attachedToRef '{name}' is not an activity in the scope of the boundary event"
                );
                error(Code::UnresolvedReference, message);
            }
            continue;
        };
        let host = &process.elements[activity.0 as usize];
        if !host.behavior.is_activity() {
            let name = quote(reference);
            let message = format!(
                "a boundary event needs an activity, and attachedToRef '{name}' is no activity"
            );
            error(Code::InvalidAttribute, message);
            continue;
        }
        let waits = !matches!(host.behavior, Behavior::Task | Behavior::ManualTask);
        let sets_outputs = !host.io.outputs.is_empty();
        let (host_id, host_at) = (host.id.clone(), host.offset as usize);
        let Behavior::BoundaryEvent(event) = &mut process.elements[idx].behavior else {
            continue;
        };
        event.attached_to = activity;
        let event = event.clone();
        if let BoundaryTrigger::Message(message) = &event.trigger {
            // Two equal expressions have the same value, because they are evaluated together.
            let text = |message: &MessageDef| {
                let name = &process.expressions[message.name.0 as usize];
                (name.dialect, name.source.clone())
            };
            let own = text(message);
            let host = &process.elements[activity.0 as usize].behavior;
            let is_second = host.message().is_some_and(|message| text(message) == own)
                || !names.insert((activity, own));
            if is_second {
                let message = format!(
                    "the activity '{}' waits for the same message more than once",
                    quote(&host_id)
                );
                sink.error(Code::DuplicateMessageName, message, Some(&id), at);
                continue;
            }
        }
        if !waits {
            let message = format!(
                "the boundary event never fires, because the activity '{}' does not wait",
                quote(&host_id)
            );
            sink.warning(Code::BoundaryEventNeverFires, message, Some(&id), at);
            continue;
        }
        if !event.interrupts {
            continue;
        }
        if let BoundaryTrigger::Timer(RepeatingTimerDef::Cycle(_)) = event.trigger {
            let message = "the <timeCycle> fires only once, because the event ends its activity; with cancelActivity=\"false\", it repeats";
            sink.warning(Code::CycleFiresOnce, message.into(), Some(&id), at);
        }
        if sets_outputs && !std::mem::replace(&mut warned[activity.0 as usize], true) {
            let message = format!(
                "the output parameters are not set if the boundary event '{}' ends this activity",
                quote(&id)
            );
            sink.warning(Code::OutputsNotSet, message, Some(&host_id), host_at);
        }
    }
}

impl<'a, 'i> Tc<'a, 'i, '_, '_> {
    /// The message of an event that waits for it.
    fn message_event(&mut self, definition: Node<'a, 'i>) -> Option<MessageDef> {
        let id = self.node.attribute("id");
        let allowed = &["id", "messageRef"];
        check_attributes(self.sink, id, definition, allowed, &[]);
        reject_text(self.sink, id, definition);
        for child in definition.children().filter(|n| n.is_element()) {
            // Only a service would use the operation.
            let is_skipped = ["documentation", "extensionElements", "operationRef"]
                .iter()
                .any(|name| is_bpmn(child, name));
            if !is_skipped && !is_foreign(child, &[]) {
                reject_child(self.sink, id, child);
            }
        }
        self.message(definition)
    }

    /// The message that the attribute `messageRef` of `node` refers to.
    fn message(&mut self, node: Node<'a, 'i>) -> Option<MessageDef> {
        let at = node.range().start;
        let reference = node.attribute("messageRef").map(str::trim);
        let Some(reference) = reference.filter(|reference| !reference.is_empty()) else {
            let message = "messageRef is missing: it says for which <message> to wait".to_owned();
            self.error_at(Code::MissingAttribute, message, at);
            return None;
        };
        // The prefix of the document itself has no meaning (`BpmnParse.resolveName`).
        let local = match reference.split_once(':') {
            Some((prefix, local)) => {
                let own = self.ctx.target_namespace.as_deref();
                let namespace = node.lookup_namespace_uri(Some(prefix));
                (namespace.is_some() && namespace == own).then_some(local)
            }
            None => Some(reference),
        };
        let found = local.and_then(|local| self.ctx.messages.get(local));
        let Some(message) = found.cloned() else {
            let name = quote(reference);
            let message = format!("messageRef '{name}' is not a <message> of this document");
            self.error_at(Code::UnresolvedReference, message, at);
            return None;
        };
        let (name, start) = message.name.unwrap_or_default();
        self.ctx.message_name_bytes += name.len();
        if self.ctx.message_name_bytes > MAX_MESSAGE_NAMES {
            // Only once, because the elements after it have the same mistake.
            if !std::mem::replace(&mut self.ctx.expression_limit_reported, true) {
                let message = format!(
                    "the names of the messages have more than {MAX_MESSAGE_NAMES} bytes in total, counted at each element that waits"
                );
                self.error_at(Code::LimitExpressions, message, at);
            }
            return None;
        }
        let before = self.ok;
        let what = "the name of the message";
        let vendor = Some(VendorNs::Camunda);
        let expression = self.classify(Content::Identifier, what, &name, start, vendor);
        let Some(name) = expression else {
            // Otherwise it is too long, or there are too many, which is reported.
            if self.ok == before {
                let message = format!("the message '{}' has no name", quote(reference));
                self.error_at(Code::MissingAttribute, message, at);
            }
            return None;
        };
        let expression = &self.process.expressions[name.0 as usize];
        if expression.dialect == Dialect::Literal && expression.source.len() > MAX_MESSAGE_NAME {
            let message = format!("{what} is longer than {MAX_MESSAGE_NAME} bytes");
            self.error_at(Code::ValueTooLong, message, start);
            return None;
        }
        Some(MessageDef { name })
    }

    /// When a timer fires: exactly one of [`TIMES`].
    fn timer(&mut self, definition: Node<'a, 'i>) -> Option<RepeatingTimerDef> {
        let id = self.node.attribute("id");
        check_attributes(self.sink, id, definition, &["id"], &[]);
        reject_text(self.sink, id, definition);
        let mut time: Option<Node<'a, 'i>> = None;
        for child in definition.children().filter(|n| n.is_element()) {
            let is_time = TIMES.iter().any(|name| is_bpmn(child, name));
            let is_skipped = is_bpmn(child, "documentation") || is_bpmn(child, "extensionElements");
            if is_time {
                if time.is_some() {
                    let message = "the timer has more than one time".to_owned();
                    self.error_at(Code::UnsupportedElement, message, child.range().start);
                    return None;
                }
                time = Some(child);
            } else if !is_skipped && !is_foreign(child, TIMES) {
                reject_child(self.sink, id, child);
            }
        }
        let Some(time) = time else {
            let message = if is_bpmn(self.node, "intermediateCatchEvent") {
                "the timer needs a <timeDate> or a <timeDuration>"
            } else {
                "the timer needs a <timeDate>, a <timeDuration> or a <timeCycle>"
            };
            let message = message.to_owned();
            self.error_at(Code::MissingAttribute, message, definition.range().start);
            return None;
        };
        let name = time.tag_name().name();
        let at = time.range().start;
        let (text, start) = self.formal_expression(time, "a timer");
        let start = start.unwrap_or(at);
        let before = self.ok;
        let expression = self.classify(Content::FreeText, &format!("<{name}>"), &text, start, None);
        let Some(expression) = expression else {
            // Otherwise it is too long, or there are too many, which is reported.
            if self.ok == before {
                let message = format!("<{name}> is empty");
                self.error_at(Code::MissingAttribute, message, at);
            }
            return None;
        };
        Some(match name {
            "timeDate" => RepeatingTimerDef::Date(expression),
            "timeDuration" => RepeatingTimerDef::Duration(expression),
            _ => RepeatingTimerDef::Cycle(expression),
        })
    }
}

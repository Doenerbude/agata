//! Events that wait (ENG-2, ENG-6, ADR-0077): so far, start events with a timer, and
//! intermediate catch events with a date or a duration.

use roxmltree::Node;

use super::Sink;
use super::content::{check_attributes, is_bpmn, is_foreign, reject_child, reject_text};
use super::nodes::PLANNED_M5;
use super::process::Context;
use super::tasks::{self, Content, Tc};
use crate::diagnostics::{Code, quote};
use crate::expr::Owner;
use crate::model::{
    Behavior, CatchEvent, CompiledProcess, ElementIdx, StartEventDef, StartTimerDef, TimerDef,
};
use crate::ns;

/// The children of a `timerEventDefinition` that say when it fires.
const TIMES: &[&str] = &["timeDate", "timeDuration", "timeCycle"];

/// The definitions of an event, such as `timerEventDefinition`.
fn definitions<'a, 'i>(node: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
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
                StartTimerDef::Date(time) => TimerDef::Date(time),
                StartTimerDef::Duration(time) => TimerDef::Duration(time),
                StartTimerDef::Cycle(_) => {
                    let message = format!("<timeCycle> is not supported ({PLANNED_M5})");
                    tc.error_at(Code::UnsupportedEventDefinition, message, tc.at());
                    return None;
                }
            };
            return Some(Behavior::IntermediateCatchEvent(CatchEvent::Timer(timer)));
        }
        [definition] => {
            let name = definition.tag_name().name();
            let hint = match name {
                "messageEventDefinition" | "linkEventDefinition" => format!(" ({PLANNED_M5})"),
                _ => String::new(),
            };
            format!("with <{}> is not supported{hint}", quote(name))
        }
        [] => "without an event definition, such as <timerEventDefinition>, is not possible".into(),
        _ => "with more than one event definition is not supported".into(),
    };
    let message = format!("<intermediateCatchEvent> {problem}");
    tc.error_at(Code::UnsupportedEventDefinition, message, tc.at());
    None
}

impl<'a, 'i> Tc<'a, 'i, '_, '_> {
    /// When a timer fires: exactly one of [`TIMES`].
    fn timer(&mut self, definition: Node<'a, 'i>) -> Option<StartTimerDef> {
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
            let message = if is_bpmn(self.node, "startEvent") {
                "the timer needs a <timeDate>, a <timeDuration> or a <timeCycle>"
            } else {
                "the timer needs a <timeDate> or a <timeDuration>"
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
            "timeDate" => StartTimerDef::Date(expression),
            "timeDuration" => StartTimerDef::Duration(expression),
            _ => StartTimerDef::Cycle(expression),
        })
    }
}

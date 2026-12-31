//! Graph validation after all flows are resolved (plan section 2.8 rules 5,
//! 6, 8 and 16). Walks are iterative: process size is bounded only by
//! `max_flow_elements`, not by the stack.

use super::Sink;
use super::nodes::Graph;
use crate::diagnostics::Code;
use crate::model::{Behavior, CompiledProcess};

pub(super) fn validate(
    process_at: usize,
    graph: &Graph<'_, '_>,
    sink: &mut Sink,
    process: &CompiledProcess,
) {
    for element in &process.elements {
        let at = element.offset as usize;
        match element.behavior {
            Behavior::StartEvent(_) if !element.incoming.is_empty() => sink.error(
                Code::StartEventHasIncoming,
                "a start event must not have an incoming flow".into(),
                Some(&element.id),
                at,
            ),
            Behavior::EndEvent(_) if !element.outgoing.is_empty() => sink.error(
                Code::EndEventHasOutgoing,
                "an end event must not have an outgoing flow".into(),
                Some(&element.id),
                at,
            ),
            Behavior::BoundaryEvent(_) if !element.incoming.is_empty() => sink.error(
                Code::BoundaryEventHasIncoming,
                "a boundary event must not have an incoming flow".into(),
                Some(&element.id),
                at,
            ),
            _ => {}
        }
    }
    let starts = process
        .elements
        .iter()
        .filter(|e| matches!(e.behavior, Behavior::StartEvent(_)))
        .count();
    // A rejected or dropped start event already failed the parse.
    if starts == 0 && graph.rejected.is_empty() && !graph.dropped {
        sink.error(
            Code::NoStartEvent,
            "the process has no start event".into(),
            Some(&process.key),
            process_at,
        );
    } else if starts > 1 {
        sink.error(
            Code::MultipleNoneStartEvents,
            format!("the process has {starts} start events; only one is allowed, with or without a timer"),
            Some(&process.key),
            process_at,
        );
    }
    warn_unreachable(graph, sink, process);
}

/// Warns about elements that no start event reaches. The walk uses an
/// explicit stack. Skipped when an element was rejected, because its flows
/// are missing and the result would be noise.
fn warn_unreachable(graph: &Graph<'_, '_>, sink: &mut Sink, process: &CompiledProcess) {
    if !graph.rejected.is_empty() || graph.dropped {
        return;
    }
    let mut seen = vec![false; process.elements.len()];
    let mut stack: Vec<usize> = Vec::new();
    let mut events: Vec<Vec<usize>> = vec![Vec::new(); process.elements.len()];
    for (i, e) in process.elements.iter().enumerate() {
        if let Some(event) = e.behavior.boundary() {
            events[event.attached_to.0 as usize].push(i);
        }
    }
    for (i, e) in process.elements.iter().enumerate() {
        if matches!(e.behavior, Behavior::StartEvent(_)) {
            seen[i] = true;
            stack.push(i);
        }
    }
    while let Some(i) = stack.pop() {
        let flows = process.elements[i].outgoing.iter();
        let targets = flows.map(|flow| process.flows[flow.0 as usize].target.0 as usize);
        for target in targets.chain(std::mem::take(&mut events[i])) {
            if !seen[target] {
                seen[target] = true;
                stack.push(target);
            }
        }
    }
    for (e, _) in process.elements.iter().zip(&seen).filter(|(_, s)| !**s) {
        sink.warning(
            Code::Unreachable,
            "no start event reaches this element".into(),
            Some(&e.id),
            e.offset as usize,
        );
    }
}

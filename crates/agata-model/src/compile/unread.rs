//! Reports what no other part of the compiler has read or reported, so that
//! nothing with an effect in Camunda 7 is ignored without a word (DEP-3,
//! ADR-0024 point 4). All of it are warnings.

use roxmltree::{Document, Node};

use super::Sink;
use super::content::{Open, is_bpmn};
use super::extensions::{is_fox_retry_cycle, is_known_extension};
use super::process::is_skipped_process;
use crate::diagnostics::{Code, Severity, quote};
use crate::ext::VendorNs;
use crate::ns;

/// What is known about an open element.
#[derive(Clone, Copy)]
struct Place<'a> {
    /// The ID of the nearest BPMN element that has one.
    id: Option<&'a str>,
    /// Whether it is in something that was refused, or is refused itself.
    refused: bool,
}

/// Searches the document, but not the processes that are not executable.
/// Everything else has to be compiled before.
pub(super) fn report(doc: &Document<'_>, sink: &mut Sink) {
    let root = doc.root_element();
    let mut skip_to = 0;
    let mut open = Open::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.range().start < skip_to {
            continue;
        }
        if is_skipped_process(node) {
            skip_to = node.range().end;
            continue;
        }
        let outer = open.parent(node).unwrap_or(Place {
            id: None,
            refused: false,
        });
        let own = is_in(node, ns::BPMN).then(|| node.attribute("id"));
        let place = Place {
            id: own.flatten().or(outer.id),
            refused: outer.refused || sink.is_unsupported(node.range().start),
        };
        open.enter(node, place);
        activiti_attributes(node, place.id, sink);
        let Some(parent) = node.parent_element() else {
            continue;
        };
        if parent == root && is_other_process(node) {
            let message = "<process> is not in the namespace of BPMN and is ignored";
            sink.warning(
                Code::UnsupportedElement,
                message.into(),
                node.attribute("id"),
                node.range().start,
            );
            continue;
        }
        let uri = node.tag_name().namespace();
        let older = match uri {
            Some(ns::ACTIVITI) => Some("activiti"),
            _ if is_fox_retry_cycle(node) => Some("fox"),
            _ => None,
        };
        let candidate = if older.is_some() {
            // Only a retry cycle of `fox:` can have been read.
            parent.tag_name().namespace() != uri && !sink.is_read(node)
        } else {
            uri.and_then(VendorNs::from_uri).is_some()
                && parent.tag_name().namespace() == Some(ns::BPMN)
                && !(is_bpmn(parent, "extensionElements")
                    // `properties` are data for other tools.
                    && (sink.is_read(parent) || node.tag_name().name() == "properties"))
        };
        // Not again if it was refused, and no work for a message that is dropped.
        let at = node.range().start;
        if !candidate || place.refused || sink.drop_if_full(Severity::Warning, at) {
            continue;
        }
        let name = quote(node.tag_name().name());
        let (code, message) = if let Some(prefix) = older.filter(|prefix| *prefix != "fox") {
            (
                Code::IgnoredExtension,
                format!(
                    "<{name}> of the namespace {prefix}: is not read and is ignored; use camunda:"
                ),
            )
        } else if older.is_some() || is_known_extension(node.tag_name().name()) {
            (
                Code::IgnoredExtension,
                format!("<{name}> has no effect here and is ignored"),
            )
        } else {
            (
                Code::UnknownExtension,
                format!("<{name}> is unknown and is ignored"),
            )
        };
        sink.warning(code, message, outer.id, at);
    }
}

fn activiti_attributes(node: Node<'_, '_>, id: Option<&str>, sink: &mut Sink) {
    // The attributes of an ignored element say nothing new.
    if node.tag_name().namespace() == Some(ns::ACTIVITI) {
        return;
    }
    for attribute in node.attributes() {
        let at = attribute.range().start;
        if attribute.namespace() == Some(ns::ACTIVITI) && !sink.drop_if_full(Severity::Warning, at)
        {
            let name = quote(attribute.name());
            let message = format!(
                "attribute '{name}' of the namespace activiti: is not read and is ignored; use camunda:"
            );
            sink.warning(Code::IgnoredExtension, message, id, at);
        }
    }
}

fn is_other_process(node: Node<'_, '_>) -> bool {
    node.tag_name().name() == "process" && !is_bpmn(node, "process")
}

fn is_in(node: Node<'_, '_>, namespace: &str) -> bool {
    node.tag_name().namespace() == Some(namespace)
}

//! Reports what no other part of the compiler has read or reported, so that
//! nothing with an effect in Camunda 7 is ignored without a word (DEP-3,
//! ADR-0024 point 4). All of it are warnings.

use roxmltree::{Document, Node};

use super::Sink;
use super::content::is_bpmn;
use super::extensions::is_known_extension;
use super::process::is_skipped_process;
use crate::diagnostics::{Code, quote};
use crate::ext::VendorNs;
use crate::ns;

/// Searches the document, but not the processes that are not executable.
/// Everything else has to be compiled before.
pub(super) fn report(doc: &Document<'_>, sink: &mut Sink) {
    let root = doc.root_element();
    let mut skip_to = 0;
    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.range().start < skip_to {
            continue;
        }
        if is_skipped_process(node) {
            skip_to = node.range().end;
            continue;
        }
        activiti_attributes(node, sink);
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
        let activiti = uri == Some(ns::ACTIVITI);
        let candidate = if activiti {
            parent.tag_name().namespace() != Some(ns::ACTIVITI)
        } else {
            uri.and_then(VendorNs::from_uri).is_some()
                && parent.tag_name().namespace() == Some(ns::BPMN)
                && !(is_bpmn(parent, "extensionElements")
                    // `properties` are data for other tools.
                    && (sink.is_read(parent) || node.tag_name().name() == "properties"))
        };
        // Not again if it is in something that was refused.
        if !candidate
            || node
                .ancestors()
                .any(|n| sink.is_unsupported(n.range().start))
        {
            continue;
        }
        let name = quote(node.tag_name().name());
        let (code, message) = if activiti {
            (
                Code::IgnoredExtension,
                format!(
                    "<{name}> of the namespace activiti: is not read and is ignored; use camunda:"
                ),
            )
        } else if is_known_extension(node.tag_name().name()) {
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
        sink.warning(code, message, owner(parent), node.range().start);
    }
}

fn activiti_attributes(node: Node<'_, '_>, sink: &mut Sink) {
    // The attributes of an ignored element say nothing new.
    if node.tag_name().namespace() == Some(ns::ACTIVITI) {
        return;
    }
    for attribute in node.attributes() {
        if attribute.namespace() == Some(ns::ACTIVITI) {
            let name = quote(attribute.name());
            let message = format!(
                "attribute '{name}' of the namespace activiti: is not read and is ignored; use camunda:"
            );
            let at = attribute.range().start;
            sink.warning(Code::IgnoredExtension, message, owner(node), at);
        }
    }
}

fn is_other_process(node: Node<'_, '_>) -> bool {
    node.tag_name().name() == "process" && !is_bpmn(node, "process")
}

/// The ID of the nearest BPMN element that has one.
fn owner<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.ancestors()
        .filter(|n| n.tag_name().namespace() == Some(ns::BPMN))
        .find_map(|n| n.attribute("id"))
}

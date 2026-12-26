//! Strict checks of the content of elements (DEP-3, ADR-0024 point 2): what
//! BPMN does not allow is an error, and extensions of other tools are skipped.

use roxmltree::Node;

use super::extensions::report_unread;
use super::{Sink, text_of};
use crate::diagnostics::{Code, Severity, quote};
use crate::ext::{VendorNs, audit_attributes_of};
use crate::ns;

/// The attributes of a BPMN expression.
pub(super) const EXPRESSION_ATTRS: &[&str] = &["id", "language", "evaluatesToTypeRef"];

pub(super) fn is_bpmn(node: Node<'_, '_>, local: &str) -> bool {
    node.is_element()
        && node.tag_name().namespace() == Some(ns::BPMN)
        && node.tag_name().name() == local
}

/// The open elements during a walk in document order, so that nobody has to go
/// through the ancestors of each element.
pub(super) struct Open<T> {
    /// Each with the offset where it ends.
    elements: Vec<(usize, T)>,
}

impl<T: Copy> Open<T> {
    pub(super) fn new() -> Self {
        Self {
            elements: Vec::new(),
        }
    }

    /// What was noted for the parent of `node`, the next element of the walk.
    pub(super) fn parent(&mut self, node: Node<'_, '_>) -> Option<T> {
        let start = node.range().start;
        while self.elements.last().is_some_and(|(end, _)| *end <= start) {
            self.elements.pop();
        }
        self.elements.last().map(|(_, note)| *note)
    }

    /// Notes something for `node`, after [`Self::parent`].
    pub(super) fn enter(&mut self, node: Node<'_, '_>, note: T) {
        self.elements.push((node.range().end, note));
    }
}

/// The namespace of `node`; `xmlns=""` means none.
pub(super) fn namespace<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.tag_name().namespace().filter(|uri| !uri.is_empty())
}

/// Whether `node` is an extension of another tool, which is skipped. An
/// element with a name in `reserved` is not: it is a BPMN element with a wrong
/// namespace.
pub(super) fn is_foreign(node: Node<'_, '_>, reserved: &[&str]) -> bool {
    namespace(node).is_some_and(|uri| uri != ns::BPMN && VendorNs::from_uri(uri).is_none())
        && !reserved.contains(&node.tag_name().name())
}

/// Reports `child`, which is not allowed in its parent.
pub(super) fn reject_child(sink: &mut Sink, element_id: Option<&str>, child: Node<'_, '_>) {
    let tag = child.tag_name();
    let origin = match namespace(child) {
        None => " without a namespace".to_owned(),
        Some(ns::BPMN) => String::new(),
        Some(uri) => format!(" of the namespace '{}'", quote(uri)),
    };
    let parent = child.parent_element().map_or("", |p| p.tag_name().name());
    let message = format!(
        "<{}>{origin} is not allowed in <{}>",
        quote(tag.name()),
        quote(parent)
    );
    sink.error(
        Code::UnsupportedElement,
        message,
        element_id,
        child.range().start,
    );
}

/// Reports text in `node`, which only has elements.
pub(super) fn reject_text(sink: &mut Sink, element_id: Option<&str>, node: Node<'_, '_>) {
    let (text, start) = text_of(node);
    if !text.is_empty() {
        sink.error(
            Code::UnsupportedElement,
            format!("text is not allowed in <{}>", quote(node.tag_name().name())),
            element_id,
            start.unwrap_or_else(|| node.range().start),
        );
    }
}

/// [`text_of`] for an element that holds an expression. A child element would
/// be missing in it, so it is an error; a BPMN expression may be annotated.
pub(super) fn expression_text(
    sink: &mut Sink,
    element_id: Option<&str>,
    node: Node<'_, '_>,
) -> (String, Option<usize>) {
    let bpmn = node.tag_name().namespace() == Some(ns::BPMN);
    for child in node.children().filter(|n| n.is_element()) {
        if bpmn && is_bpmn(child, "extensionElements") {
            report_unread(sink, element_id, child);
        } else if !(bpmn && is_bpmn(child, "documentation")) {
            reject_child(sink, element_id, child);
        }
    }
    text_of(node)
}

/// Checks the attributes of an element that belongs to `element_id`. BPMN has
/// the ones in `allowed`, the engine reads the vendor attributes in `vendor`.
pub(super) fn check_attributes(
    sink: &mut Sink,
    element_id: Option<&str>,
    node: Node<'_, '_>,
    allowed: &[&str],
    vendor: &[&str],
) {
    check_names(sink, element_id, node, allowed, Severity::Error);
    audit_attributes_of(node, element_id, vendor, &[], sink);
}

/// Reports the attributes without a namespace, or in the one of BPMN, that are
/// not in `allowed`.
pub(super) fn check_names(
    sink: &mut Sink,
    element_id: Option<&str>,
    node: Node<'_, '_>,
    allowed: &[&str],
    severity: Severity,
) {
    for attr in node.attributes() {
        let known = match attr.namespace() {
            None => allowed.contains(&attr.name()),
            Some(uri) => uri != ns::BPMN,
        };
        if !known {
            let prefix = if attr.namespace().is_some() {
                " with a namespace"
            } else {
                ""
            };
            let message = format!(
                "attribute '{}'{prefix} is not allowed in <{}>",
                quote(attr.name()),
                quote(node.tag_name().name())
            );
            let at = attr.range().start;
            sink.push(
                severity,
                Code::InvalidAttribute,
                message,
                element_id,
                at,
                None,
            );
        }
    }
}

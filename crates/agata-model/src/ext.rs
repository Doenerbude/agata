//! Vendor extension access (ADR-0024 points 3-5): `camunda:`, `operaton:` and
//! `agata:` attributes are equivalent (DEP-5).

use roxmltree::{Attribute, Node};

use crate::compile::Sink;
use crate::diagnostics::{Code, quote};
use crate::ns;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VendorNs {
    Camunda,
    Operaton,
    Agata,
}

impl VendorNs {
    pub(crate) fn from_uri(uri: &str) -> Option<Self> {
        match uri {
            ns::CAMUNDA => Some(Self::Camunda),
            ns::OPERATON => Some(Self::Operaton),
            ns::AGATA => Some(Self::Agata),
            _ => None,
        }
    }

    /// The usual prefix of the namespace.
    pub(crate) fn prefix(self) -> &'static str {
        match self {
            Self::Camunda => "camunda",
            Self::Operaton => "operaton",
            Self::Agata => "agata",
        }
    }
}

/// The first vendor attribute `local` on `node`, in any vendor namespace.
/// [`audit_attributes`] reports the same name in two namespaces.
pub(crate) fn vendor_attr<'a>(node: Node<'a, '_>, local: &str) -> Option<&'a str> {
    vendor_attribute(node, local).map(|(a, _)| a.value())
}

/// Like [`vendor_attr`], but returns the attribute (for its position) and the
/// vendor namespace it was found in.
pub(crate) fn vendor_attribute<'a, 'i>(
    node: Node<'a, 'i>,
    local: &str,
) -> Option<(Attribute<'a, 'i>, VendorNs)> {
    node.attributes().find_map(|a| {
        let vendor = a.namespace().and_then(VendorNs::from_uri)?;
        (a.name() == local).then_some((a, vendor))
    })
}

/// Whether `node` has `camunda:type="external"`, in any case as in Camunda 7.
pub(crate) fn has_external_type(node: Node<'_, '_>) -> bool {
    vendor_attr(node, "type").is_some_and(|value| value.trim().eq_ignore_ascii_case("external"))
}

/// Checks the vendor attributes of `node`: the same name in two vendor
/// namespaces is an error (`conflicting-extension`); a name in `ignored` is a
/// warning (`ignored-extension`); a name in neither list is a warning
/// (`unknown-extension`). Foreign namespaces (`zeebe:`, `modeler:`) are
/// ignored silently.
pub(crate) fn audit_attributes(
    node: Node<'_, '_>,
    known: &[&str],
    ignored: &[&str],
    sink: &mut Sink,
) {
    audit_attributes_of(node, node.attribute("id"), known, ignored, sink);
}

/// [`audit_attributes`] for a `node` that belongs to the element `id`.
pub(crate) fn audit_attributes_of(
    node: Node<'_, '_>,
    id: Option<&str>,
    known: &[&str],
    ignored: &[&str],
    sink: &mut Sink,
) {
    let at = node.range().start;
    let mut seen: Vec<&str> = Vec::new();
    for attr in node.attributes() {
        if attr.namespace().and_then(VendorNs::from_uri).is_none() {
            continue;
        }
        let name = attr.name();
        if seen.contains(&name) {
            sink.error(
                Code::ConflictingExtension,
                format!("'{}' is set in more than one vendor namespace", quote(name)),
                id,
                at,
            );
            continue;
        }
        seen.push(name);
        if known.contains(&name) {
            continue;
        }
        let (code, what) = if ignored.contains(&name) {
            (Code::IgnoredExtension, "is not executed and is ignored")
        } else {
            (Code::UnknownExtension, "is unknown and is ignored")
        };
        sink.warning(code, format!("attribute '{}' {what}", quote(name)), id, at);
    }
}

/// BPMN booleans are `true`/`false`; vendor attributes also accept Camunda's
/// synonyms (ADR-0024 point 5). Case-insensitive.
pub(crate) fn parse_bool(value: &str, vendor: bool) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        "on" | "yes" | "enabled" | "active" if vendor => Some(true),
        "off" | "no" | "disabled" | "inactive" if vendor => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR-0024 point 5.
    #[test]
    fn booleans_bpmn_strict_vendor_synonyms() {
        for v in ["true", "TRUE", "True"] {
            assert_eq!(parse_bool(v, false), Some(true));
        }
        assert_eq!(parse_bool("false", false), Some(false));
        for v in ["on", "yes", "Enabled", "ACTIVE"] {
            assert_eq!(parse_bool(v, false), None, "{v}");
            assert_eq!(parse_bool(v, true), Some(true), "{v}");
        }
        for v in ["off", "no", "disabled", "inactive"] {
            assert_eq!(parse_bool(v, false), None, "{v}");
            assert_eq!(parse_bool(v, true), Some(false), "{v}");
        }
        for v in ["", "1", "maybe", " true"] {
            assert_eq!(parse_bool(v, true), None, "{v:?}");
        }
    }
}

//! Parser options and hardening limits (ADR-0021, proposed NFR-15).

/// Options for [`crate::parse_bpmn`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParseOptions {
    pub limits: Limits,
    pub java_delegates: JavaDelegatePolicy,
}

/// How `camunda:class`, `delegateExpression` and `expression` on service and
/// business rule tasks are handled (ADR-0025).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JavaDelegatePolicy {
    /// Map the delegate to an external task with a derived topic, with the
    /// warning `java-delegate-as-external-task`.
    #[default]
    AsExternalTask,
    /// Reject the delegate with the error `java-delegate-rejected`.
    Reject,
}

/// Limits that bound the work and memory spent on untrusted input
/// (ADR-0021). All are configurable; the defaults cover Camunda Modeler output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Input size in bytes, checked before decoding.
    pub max_bytes: usize,
    /// Element nesting depth (pre-scan).
    pub max_depth: u32,
    /// Elements per document (pre-scan).
    pub max_elements: u32,
    /// Attributes on one element (pre-scan).
    pub max_attributes_per_element: u32,
    /// Attributes per document (pre-scan).
    pub max_attributes: u32,
    /// Namespace bindings in scope at any element (pre-scan).
    pub max_ns_in_scope: u32,
    /// Namespace declarations on one element (pre-scan).
    pub max_ns_decls_per_element: u32,
    /// Length of a namespace URI (`xmlns`, `xmlns:*` value) in bytes
    /// (pre-scan). roxmltree compares URIs as strings, which is quadratic
    /// work for long ones.
    pub max_ns_uri_len: usize,
    /// Raw length of one attribute value in bytes (pre-scan).
    pub max_attr_value_len: usize,
    /// Raw length of a merged text run, comment or PI in bytes (pre-scan).
    pub max_text_len: usize,
    /// Length of a decoded, merged expression source in bytes.
    pub max_expr_len: usize,
    /// roxmltree node limit (backstop behind the pre-scan).
    pub max_nodes: u32,
    /// Flow nodes plus sequence flows per document.
    pub max_flow_elements: u32,
    /// Length of an element ID in bytes.
    pub max_id_len: usize,
    /// Length of topics, variable names, literal assignees/candidates and keys.
    pub max_name_len: usize,
    /// Entries per candidate field: the candidate users and the candidate
    /// groups of a task, each over all sources (ADR-0049).
    pub max_list_items: usize,
    /// Expressions per document.
    pub max_expressions: u32,
    /// Diagnostics collected before `too-many-diagnostics`.
    pub max_diagnostics: usize,
}

impl Default for Limits {
    fn default() -> Self {
        const KIB: usize = 1024;
        Self {
            max_bytes: 10 * KIB * KIB,
            max_depth: 64,
            max_elements: 100_000,
            max_attributes_per_element: 256,
            max_attributes: 250_000,
            max_ns_in_scope: 64,
            max_ns_decls_per_element: 32,
            max_ns_uri_len: 512,
            max_attr_value_len: 64 * KIB,
            max_text_len: 64 * KIB,
            max_expr_len: 64 * KIB,
            max_nodes: 250_000,
            max_flow_elements: 10_000,
            max_id_len: 255,
            max_name_len: KIB,
            max_list_items: 256,
            max_expressions: 100_000,
            max_diagnostics: 200,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NFR-15 (proposed), owner decision Q2: the plan's default limits.
    #[test]
    fn limits_default_values() {
        let l = Limits::default();
        assert_eq!(l.max_bytes, 10 * 1024 * 1024);
        assert_eq!(l.max_depth, 64);
        assert_eq!(l.max_elements, 100_000);
        assert_eq!(l.max_attributes_per_element, 256);
        assert_eq!(l.max_attributes, 250_000);
        assert_eq!(l.max_ns_in_scope, 64);
        assert_eq!(l.max_ns_decls_per_element, 32);
        assert_eq!(l.max_ns_uri_len, 512);
        assert_eq!(l.max_attr_value_len, 64 * 1024);
        assert_eq!(l.max_text_len, 64 * 1024);
        assert_eq!(l.max_expr_len, 64 * 1024);
        assert_eq!(l.max_nodes, 250_000);
        assert_eq!(l.max_flow_elements, 10_000);
        assert_eq!(l.max_id_len, 255);
        assert_eq!(l.max_name_len, 1024);
        assert_eq!(l.max_list_items, 256);
        assert_eq!(l.max_expressions, 100_000);
        assert_eq!(l.max_diagnostics, 200);

        let o = ParseOptions::default();
        assert_eq!(o.limits, l);
        assert_eq!(o.java_delegates, JavaDelegatePolicy::AsExternalTask);
    }
}

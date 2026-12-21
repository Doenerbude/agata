//! Diagnostics reported by the BPMN parser (DEP-3, ADR-0024 point 6).

use std::fmt;

use serde::{Deserialize, Serialize};

/// Declares [`Code`] with one string per variant, so `as_str`, `Display`
/// and serde can never disagree.
macro_rules! codes {
    ($($(#[$doc:meta])* $variant:ident => $s:literal,)+) => {
        /// A stable diagnostic code. The strings are public API (CLI, REST
        /// problem details, UI): a variant may be added, never renamed.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[non_exhaustive]
        pub enum Code {
            $($(#[$doc])* #[serde(rename = $s)] $variant,)+
        }

        impl Code {
            /// Every code, in declaration order.
            pub const ALL: &[Code] = &[$(Code::$variant,)+];

            /// The stable kebab-case string of this code.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Code::$variant => $s,)+
                }
            }
        }
    };
}

codes! {
    // Front end (ADR-0021)
    XmlMalformed => "xml-malformed",
    XmlDtdForbidden => "xml-dtd-forbidden",
    XmlEncoding => "xml-encoding",
    LimitSize => "limit-size",
    LimitDepth => "limit-depth",
    LimitElements => "limit-elements",
    LimitAttributes => "limit-attributes",
    LimitNamespaces => "limit-namespaces",
    LimitValueLength => "limit-value-length",
    LimitNodes => "limit-nodes",
    // Document limits
    LimitFlowElements => "limit-flow-elements",
    LimitExpressions => "limit-expressions",
    TooManyDiagnostics => "too-many-diagnostics",
    // Structure
    NotBpmnDefinitions => "not-bpmn-definitions",
    NoExecutableProcess => "no-executable-process",
    MissingIsExecutable => "missing-is-executable",
    MissingId => "missing-id",
    DuplicateId => "duplicate-id",
    IdTooLong => "id-too-long",
    ValueTooLong => "value-too-long",
    UnresolvedReference => "unresolved-reference",
    // Element policy (ADR-0024)
    UnsupportedElement => "unsupported-element",
    UnsupportedEventDefinition => "unsupported-event-definition",
    UnsupportedExpressionLanguage => "unsupported-expression-language",
    ConflictingExtension => "conflicting-extension",
    UnknownExtension => "unknown-extension",
    IgnoredExtension => "ignored-extension",
    DataAssociationIgnored => "data-association-ignored",
    // Attributes and expressions
    InvalidAttribute => "invalid-attribute",
    MissingAttribute => "missing-attribute",
    AmbiguousFeelPrefix => "ambiguous-feel-prefix",
    // Graph
    NoStartEvent => "no-start-event",
    MultipleNoneStartEvents => "multiple-none-start-events",
    StartEventHasIncoming => "start-event-has-incoming",
    EndEventHasOutgoing => "end-event-has-outgoing",
    GatewayWithoutOutgoing => "gateway-without-outgoing",
    InvalidDefaultFlow => "invalid-default-flow",
    ExclusiveGatewayFlows => "exclusive-gateway-flows",
    ConditionIgnored => "condition-ignored",
    Unreachable => "unreachable",
    // Tasks and mappings
    ServiceTaskWithoutImplementation => "service-task-without-implementation",
    JavaDelegateAsExternalTask => "java-delegate-as-external-task",
    JavaDelegateRejected => "java-delegate-rejected",
    ConflictingFormDefinition => "conflicting-form-definition",
    ConflictingAssignment => "conflicting-assignment",
    InvalidIoMapping => "invalid-io-mapping",
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether a diagnostic fails the parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Error,
    Warning,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        })
    }
}

/// One problem or ignored part of a BPMN document.
///
/// `line` and `column` are 1-based; `column` counts UTF-16 code units
/// (ADR-0021). `message` quotes at most 120 characters of input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: Code,
    pub message: String,
    pub element_id: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}[{}]", self.severity, self.code)?;
        match (self.line, self.column) {
            (Some(line), Some(column)) => write!(f, " at {line}:{column}")?,
            (Some(line), None) => write!(f, " at {line}")?,
            _ => {}
        }
        if let Some(id) = &self.element_id {
            write!(f, " (element '{id}')")?;
        }
        write!(f, ": {}", self.message)
    }
}

/// A BPMN document that failed to parse or validate.
///
/// `diagnostics` holds all errors and warnings in document order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("BPMN model is invalid: {} error(s){}", self.error_count(), self.first_error_suffix())]
pub struct ParseError {
    pub diagnostics: Vec<Diagnostic>,
}

impl ParseError {
    /// "; first: <diagnostic>" for the first error, if any.
    fn first_error_suffix(&self) -> String {
        self.diagnostics
            .iter()
            .find(|d| d.severity == Severity::Error)
            .map_or_else(String::new, |first| format!("; first: {first}"))
    }

    /// Number of diagnostics with severity [`Severity::Error`].
    pub fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count()
    }
}

/// Longest quoted input in a diagnostic, in characters.
pub(crate) const MAX_QUOTE: usize = 120;

/// Whether `c` must not reach a log or a terminal as is: control characters
/// (C0, DEL, C1), bidirectional formatting characters, and invisible or
/// line-separating characters.
pub(crate) fn is_unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            // bidi formatting
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            // invisible, line and paragraph separators, filler characters
            | '\u{200B}'..='\u{200D}' | '\u{2028}' | '\u{2029}' | '\u{2060}'..='\u{2064}'
            | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}'
            | '\u{180E}' | '\u{3164}' | '\u{115F}' | '\u{1160}'
        )
}

/// Input echoed in a diagnostic: at most [`MAX_QUOTE`] characters, with
/// control and bidi characters escaped as `\u{XXXX}`. This is the only way
/// input gets into a message.
pub(crate) fn quote(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i == MAX_QUOTE {
            out.push('…');
            break;
        }
        if is_unsafe_char(c) {
            out.push_str(&format!("\\u{{{:04X}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// Collects diagnostics in document order, up to a cap (`Limits::max_diagnostics`).
///
/// After the cap, further diagnostics are dropped and one
/// `too-many-diagnostics` marker is appended. The marker is an error as soon
/// as a dropped diagnostic is an error, so dropping never turns a failing
/// document into a passing one.
#[derive(Debug)]
pub(crate) struct Collector {
    max: usize,
    items: Vec<Diagnostic>,
    overflow: Option<Diagnostic>,
}

impl Collector {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            max,
            items: Vec::new(),
            overflow: None,
        }
    }

    pub(crate) fn push(&mut self, diagnostic: Diagnostic) {
        if self.items.len() < self.max {
            self.items.push(diagnostic);
            return;
        }
        let max = self.max;
        let marker = self.overflow.get_or_insert_with(|| Diagnostic {
            severity: Severity::Warning,
            code: Code::TooManyDiagnostics,
            message: format!("more than {max} diagnostics; the rest were dropped"),
            element_id: None,
            line: None,
            column: None,
        });
        if diagnostic.severity == Severity::Error {
            marker.severity = Severity::Error;
        }
    }

    pub(crate) fn has_errors(&self) -> bool {
        self.items
            .iter()
            .chain(&self.overflow)
            .any(|d| d.severity == Severity::Error)
    }

    pub(crate) fn into_diagnostics(self) -> Vec<Diagnostic> {
        let mut items = self.items;
        items.extend(self.overflow);
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DEP-3: codes are public API; their strings must never change.
    #[test]
    fn code_strings_are_stable_kebab_case() {
        let expected = [
            (Code::XmlMalformed, "xml-malformed"),
            (Code::XmlDtdForbidden, "xml-dtd-forbidden"),
            (Code::XmlEncoding, "xml-encoding"),
            (Code::LimitSize, "limit-size"),
            (Code::LimitDepth, "limit-depth"),
            (Code::LimitElements, "limit-elements"),
            (Code::LimitAttributes, "limit-attributes"),
            (Code::LimitNamespaces, "limit-namespaces"),
            (Code::LimitValueLength, "limit-value-length"),
            (Code::LimitNodes, "limit-nodes"),
            (Code::LimitFlowElements, "limit-flow-elements"),
            (Code::LimitExpressions, "limit-expressions"),
            (Code::TooManyDiagnostics, "too-many-diagnostics"),
            (Code::NotBpmnDefinitions, "not-bpmn-definitions"),
            (Code::NoExecutableProcess, "no-executable-process"),
            (Code::MissingIsExecutable, "missing-is-executable"),
            (Code::MissingId, "missing-id"),
            (Code::DuplicateId, "duplicate-id"),
            (Code::IdTooLong, "id-too-long"),
            (Code::ValueTooLong, "value-too-long"),
            (Code::UnresolvedReference, "unresolved-reference"),
            (Code::UnsupportedElement, "unsupported-element"),
            (
                Code::UnsupportedEventDefinition,
                "unsupported-event-definition",
            ),
            (
                Code::UnsupportedExpressionLanguage,
                "unsupported-expression-language",
            ),
            (Code::ConflictingExtension, "conflicting-extension"),
            (Code::UnknownExtension, "unknown-extension"),
            (Code::IgnoredExtension, "ignored-extension"),
            (Code::DataAssociationIgnored, "data-association-ignored"),
            (Code::InvalidAttribute, "invalid-attribute"),
            (Code::MissingAttribute, "missing-attribute"),
            (Code::AmbiguousFeelPrefix, "ambiguous-feel-prefix"),
            (Code::NoStartEvent, "no-start-event"),
            (Code::MultipleNoneStartEvents, "multiple-none-start-events"),
            (Code::StartEventHasIncoming, "start-event-has-incoming"),
            (Code::EndEventHasOutgoing, "end-event-has-outgoing"),
            (Code::GatewayWithoutOutgoing, "gateway-without-outgoing"),
            (Code::InvalidDefaultFlow, "invalid-default-flow"),
            (Code::ExclusiveGatewayFlows, "exclusive-gateway-flows"),
            (Code::ConditionIgnored, "condition-ignored"),
            (Code::Unreachable, "unreachable"),
            (
                Code::ServiceTaskWithoutImplementation,
                "service-task-without-implementation",
            ),
            (
                Code::JavaDelegateAsExternalTask,
                "java-delegate-as-external-task",
            ),
            (Code::JavaDelegateRejected, "java-delegate-rejected"),
            (
                Code::ConflictingFormDefinition,
                "conflicting-form-definition",
            ),
            (Code::ConflictingAssignment, "conflicting-assignment"),
            (Code::InvalidIoMapping, "invalid-io-mapping"),
        ];
        assert_eq!(expected.len(), Code::ALL.len(), "every code is pinned");
        for (code, s) in expected {
            assert_eq!(code.as_str(), s);
            assert_eq!(code.to_string(), s);
            assert_eq!(serde_json::to_value(code).unwrap(), s);
            assert_eq!(serde_json::from_value::<Code>(s.into()).unwrap(), code);
        }
    }

    /// DEP-3: a rendered diagnostic names severity, code, position and element.
    #[test]
    fn diagnostic_display_includes_code_position_and_element() {
        let full = Diagnostic {
            severity: Severity::Error,
            code: Code::DuplicateId,
            message: "ID 'Task_1' is already used on line 3".into(),
            element_id: Some("Task_1".into()),
            line: Some(12),
            column: Some(5),
        };
        assert_eq!(
            full.to_string(),
            "error[duplicate-id] at 12:5 (element 'Task_1'): ID 'Task_1' is already used on line 3"
        );

        let bare = Diagnostic {
            severity: Severity::Warning,
            code: Code::NoExecutableProcess,
            message: "no executable process".into(),
            element_id: None,
            line: None,
            column: None,
        };
        assert_eq!(
            bare.to_string(),
            "warning[no-executable-process]: no executable process"
        );

        let line_only = Diagnostic {
            line: Some(7),
            ..bare
        };
        assert_eq!(
            line_only.to_string(),
            "warning[no-executable-process] at 7: no executable process"
        );
    }

    fn diag(severity: Severity, code: Code) -> Diagnostic {
        Diagnostic {
            severity,
            code,
            message: String::new(),
            element_id: None,
            line: None,
            column: None,
        }
    }

    /// ADR-0024 point 6: collect up to the cap, then add one `too-many-diagnostics`.
    #[test]
    fn collector_caps_diagnostics_and_appends_too_many() {
        let mut c = Collector::new(3);
        for _ in 0..5 {
            c.push(diag(Severity::Warning, Code::Unreachable));
        }
        assert!(!c.has_errors(), "only warnings were dropped");
        let out = c.into_diagnostics();
        assert_eq!(out.len(), 4);
        assert!(out[..3].iter().all(|d| d.code == Code::Unreachable));
        assert_eq!(out[3].code, Code::TooManyDiagnostics);
        assert_eq!(out[3].severity, Severity::Warning);
        assert!(out[3].message.contains('3'), "{}", out[3].message);

        // A dropped error still fails the parse: the marker becomes an error.
        let mut c = Collector::new(1);
        c.push(diag(Severity::Warning, Code::Unreachable));
        c.push(diag(Severity::Warning, Code::Unreachable));
        c.push(diag(Severity::Error, Code::MissingId));
        assert!(c.has_errors());
        let out = c.into_diagnostics();
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].code, Code::TooManyDiagnostics);
        assert_eq!(out[1].severity, Severity::Error);

        // Below the cap nothing is added.
        let mut c = Collector::new(3);
        c.push(diag(Severity::Error, Code::MissingId));
        assert!(c.has_errors());
        assert_eq!(c.into_diagnostics().len(), 1);
    }

    /// Review S-LOW-2: echoed input is capped and escaped.
    #[test]
    fn quote_caps_and_escapes_control_and_bidi_characters() {
        assert_eq!(quote("plain äö"), "plain äö");
        assert_eq!(quote("a\u{1B}[31mb"), "a\\u{001B}[31mb");
        assert_eq!(quote("a\u{85}b\u{7F}c\n"), "a\\u{0085}b\\u{007F}c\\u{000A}");
        assert_eq!(
            quote("x\u{202E}y\u{2066}z\u{200F}"),
            "x\\u{202E}y\\u{2066}z\\u{200F}"
        );
        let long = "é".repeat(500);
        let q = quote(&long);
        assert_eq!(q.chars().count(), 121);
        assert!(q.ends_with('…'));
        assert_eq!(quote(&"a".repeat(120)), "a".repeat(120));
    }

    /// DEP-3: the error message counts errors only; warnings travel along.
    #[test]
    fn parse_error_counts_errors_not_warnings() {
        let err = ParseError {
            diagnostics: vec![
                diag(Severity::Warning, Code::Unreachable),
                diag(Severity::Error, Code::MissingId),
                diag(Severity::Error, Code::DuplicateId),
            ],
        };
        assert_eq!(err.error_count(), 2);
        assert_eq!(
            err.to_string(),
            "BPMN model is invalid: 2 error(s); first: error[missing-id]: "
        );
    }
}

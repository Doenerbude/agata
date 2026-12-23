//! Shared helpers for the `agata-model` integration tests.
#![allow(dead_code)] // each test binary uses a different subset

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use agata_model::{Code, Diagnostic, ParseError, ParseOptions, ParsedBpmn, Severity, parse_bpmn};

pub const BPMN_NS: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";
pub const CAMUNDA_NS: &str = "http://camunda.org/schema/1.0/bpmn";

/// A `bpmn:definitions` document with the BPMN and Camunda namespaces.
pub fn definitions(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<bpmn:definitions xmlns:bpmn="{BPMN_NS}" xmlns:camunda="{CAMUNDA_NS}" id="Definitions_1" targetNamespace="http://bpmn.io/schema/bpmn">
{body}
</bpmn:definitions>
"#
    )
}

/// One executable process `P` with `body` inside.
pub fn process(body: &str) -> String {
    definitions(&format!(
        r#"<bpmn:process id="P" isExecutable="true">
{body}
</bpmn:process>"#
    ))
}

/// A minimal valid process: start → end.
pub fn minimal_process() -> String {
    process(
        r#"<bpmn:startEvent id="Start"><bpmn:outgoing>F1</bpmn:outgoing></bpmn:startEvent>
<bpmn:sequenceFlow id="F1" sourceRef="Start" targetRef="End" />
<bpmn:endEvent id="End"><bpmn:incoming>F1</bpmn:incoming></bpmn:endEvent>"#,
    )
}

pub fn parse(xml: impl AsRef<[u8]>) -> Result<ParsedBpmn, ParseError> {
    parse_bpmn(xml.as_ref(), &ParseOptions::default())
}

/// Asserts that `res` contains a diagnostic with `code` (and `element_id`, if given)
/// and returns it.
pub fn assert_diag(
    res: &Result<ParsedBpmn, ParseError>,
    code: Code,
    element_id: Option<&str>,
) -> Diagnostic {
    let all: &[Diagnostic] = match res {
        Ok(p) => &p.warnings,
        Err(e) => &e.diagnostics,
    };
    all.iter()
        .find(|d| d.code == code && (element_id.is_none() || d.element_id.as_deref() == element_id))
        .cloned()
        .unwrap_or_else(|| panic!("no {code} diagnostic for {element_id:?} in {all:#?}"))
}

/// Asserts that parsing failed with exactly one diagnostic, `code`, and returns it.
pub fn assert_fatal(res: &Result<ParsedBpmn, ParseError>, code: Code) -> Diagnostic {
    match res {
        Ok(p) => panic!("expected {code}, parse succeeded with {:#?}", p.warnings),
        Err(e) => {
            assert_eq!(e.diagnostics.len(), 1, "{:#?}", e.diagnostics);
            assert_eq!(e.diagnostics[0].code, code, "{:#?}", e.diagnostics);
            e.diagnostics[0].clone()
        }
    }
}

/// Runs `f` on its own thread (with `stack` bytes of stack, if given) and
/// fails if it takes longer than a generous 10 s. This is a hang guard, not a
/// timing assertion: hostile inputs are sized so that superlinear behavior
/// would take minutes.
pub fn guarded<T, F>(stack: Option<usize>, f: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let mut builder = thread::Builder::new();
    if let Some(bytes) = stack {
        builder = builder.stack_size(bytes);
    }
    let handle = builder
        .spawn(move || {
            let _ = tx.send(f());
        })
        .expect("spawn test thread");
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(v) => v,
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("hang guard: no result after 10 s"),
        Err(mpsc::RecvTimeoutError::Disconnected) => match handle.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => panic!("test thread ended without a result"),
        },
    }
}

/// Character references that a literal identifier must not contain.
pub const UNSAFE_REFS: [(&str, char); 4] = [
    ("&#xA;", '\n'),
    ("&#x9B;", '\u{9B}'),
    ("&#x202E;", '\u{202E}'),
    ("&#xAD;", '\u{AD}'),
];

/// Why `res`, for a literal `a{bad}b`, is not exactly one `invalid-attribute`
/// error on `element_id` that names `field` and echoes the value escaped.
fn unsafe_literal_problem(
    res: &Result<ParsedBpmn, ParseError>,
    element_id: &str,
    field: &str,
    bad: char,
) -> Option<String> {
    let Err(e) = res else {
        return Some("accepted".into());
    };
    let errors: Vec<_> = e
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    let escaped = format!("a\\u{{{:04X}}}b", u32::from(bad));
    match errors.as_slice() {
        [d] if d.code == Code::InvalidAttribute
            && d.element_id.as_deref() == Some(element_id)
            && d.message.contains(field)
            && d.message.contains(&escaped)
            && !d.message.contains(bad) =>
        {
            None
        }
        _ => Some(format!("{errors:?}")),
    }
}

/// Parses `xml("a{ref}b")` for every [`UNSAFE_REFS`] entry of every row
/// `(label, element id, field, xml)` and fails once, listing all bad rows.
pub fn assert_unsafe_literals_rejected(rows: &[UnsafeRow]) {
    let mut failures = Vec::new();
    for (label, element_id, field, xml) in rows {
        let problems: Vec<_> = UNSAFE_REFS
            .iter()
            .filter_map(|(reference, bad)| {
                let res = parse(xml(&format!("a{reference}b")));
                let problem = unsafe_literal_problem(&res, element_id, field, *bad)?;
                Some((reference, problem))
            })
            .collect();
        if let Some((_, first)) = problems.first() {
            let refs: Vec<_> = problems.iter().map(|(r, _)| **r).collect();
            failures.push(format!("{label} {refs:?}: {first}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// (label, element id, field named in the message, document for a value)
pub type UnsafeRow = (
    &'static str,
    &'static str,
    &'static str,
    Box<dyn Fn(&str) -> String>,
);

/// Asserts that `res` has exactly one error, `code` on `element_id`, at the
/// `<` of the first occurrence of `at` in `xml` (or its first character).
pub fn assert_only_error_at(xml: &str, code: Code, element_id: &str, at: &str) -> Diagnostic {
    let Err(e) = parse(xml) else {
        panic!("accepted: {xml}");
    };
    let errors: Vec<_> = e
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    let [d] = errors.as_slice() else {
        panic!("{at}: {errors:#?}");
    };
    let offset = xml.find(at).unwrap_or_else(|| panic!("no {at} in {xml}"));
    let before = &xml[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
    assert_eq!(
        (d.code, d.element_id.as_deref()),
        (code, Some(element_id)),
        "{at}: {d}"
    );
    assert_eq!(
        (d.line, d.column),
        (Some(line as u32), Some(column as u32)),
        "{at}: {d}"
    );
    (*d).clone()
}

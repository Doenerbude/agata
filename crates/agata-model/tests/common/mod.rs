//! Shared helpers for the `agata-model` integration tests.
#![allow(dead_code)] // each test binary uses a different subset

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use agata_model::{Code, Diagnostic, ParseError, ParseOptions, ParsedBpmn, parse_bpmn};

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

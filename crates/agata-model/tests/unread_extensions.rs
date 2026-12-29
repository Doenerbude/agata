//! Nothing in a file is ignored without a word: extensions that Agata does not
//! read where they are, and processes outside of the namespace of BPMN (DEP-3,
//! ADR-0024 point 4).

mod common;

use agata_model::{Code, ParseOptions, Severity, parse_bpmn};
use common::*;

const START: &str = r#"<bpmn:startEvent id="S"/>"#;

/// The code, element and line of each warning of a valid document.
fn warnings(xml: &str) -> Vec<(Code, Option<String>, Option<u32>)> {
    let parsed = parse(xml).expect("a valid document");
    let all = parsed.warnings.into_iter();
    all.map(|d| {
        assert_eq!(d.severity, Severity::Warning);
        (d.code, d.element_id, d.line)
    })
    .collect()
}

fn warning(code: Code, element: &str, line: u32) -> (Code, Option<String>, Option<u32>) {
    (code, Some(element.to_owned()), Some(line))
}

#[test]
fn extensions_of_the_process_without_effect_are_reported() {
    let xml = process(&format!(
        r#"<bpmn:extensionElements>
<camunda:executionListener event="start" class="a.B"/>
<camunda:bogus/>
<camunda:inputOutput/>
<camunda:script/>
<camunda:properties><camunda:property name="a" value="b"/></camunda:properties>
<zeebe:x xmlns:zeebe="urn:zeebe"/>
</bpmn:extensionElements>{START}"#
    ));
    assert_eq!(
        warnings(&xml),
        [
            warning(Code::IgnoredExtension, "P", 5),
            warning(Code::UnknownExtension, "P", 6),
            warning(Code::IgnoredExtension, "P", 7),
            warning(Code::IgnoredExtension, "P", 8),
        ]
    );
}

/// Pools, lanes, data objects and event definitions: nobody reads their
/// extensions.
#[test]
fn extensions_of_elements_that_are_skipped_are_reported() {
    let listener = "<bpmn:extensionElements><camunda:executionListener/></bpmn:extensionElements>";
    let xml = definitions(&format!(
        r#"<bpmn:collaboration id="C"><bpmn:participant id="Pool" processRef="P">{listener}</bpmn:participant></bpmn:collaboration>
<bpmn:process id="P" isExecutable="true">
<bpmn:laneSet id="L"><bpmn:lane id="Lane">{listener}</bpmn:lane></bpmn:laneSet>
<bpmn:dataObject id="Data">{listener}</bpmn:dataObject>
<bpmn:startEvent id="S"/><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="E"/>
<bpmn:endEvent id="E"><bpmn:terminateEventDefinition id="T">{listener}</bpmn:terminateEventDefinition></bpmn:endEvent>
</bpmn:process>"#
    ));
    assert_eq!(
        warnings(&xml),
        [
            warning(Code::IgnoredExtension, "Pool", 3),
            warning(Code::IgnoredExtension, "Lane", 5),
            warning(Code::IgnoredExtension, "Data", 6),
            warning(Code::IgnoredExtension, "T", 8),
        ]
    );
}

/// A vendor element that is not in `extensionElements`, where no other rule
/// refuses it.
#[test]
fn a_vendor_element_at_a_place_that_nobody_reads_is_reported() {
    let xml = definitions(&format!(
        r#"<camunda:executionListener/>
<bpmn:message id="M"><camunda:bogus><camunda:inner/></camunda:bogus></bpmn:message>
<bpmn:process id="P" isExecutable="true">{START}</bpmn:process>"#
    ));
    assert_eq!(
        warnings(&xml),
        [
            warning(Code::IgnoredExtension, "Definitions_1", 3),
            warning(Code::UnknownExtension, "M", 4),
        ]
    );
}

/// What is reported or read elsewhere is not reported twice.
#[test]
fn one_extension_gives_one_diagnostic() {
    let xml = process(&format!(
        r#"{START}<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>
<bpmn:task id="T"><bpmn:extensionElements><camunda:executionListener/><camunda:inputOutput/></bpmn:extensionElements></bpmn:task>"#
    ));
    assert_eq!(warnings(&xml), [warning(Code::IgnoredExtension, "T", 5)]);
    let xml = process(&format!("{START}\n<camunda:executionListener/>"));
    let error = parse(xml).expect_err("not allowed there");
    assert_eq!(error.diagnostics.len(), 1, "{:#?}", error.diagnostics);
}

/// Camunda 7 still reads this older namespace, so its effect would be lost.
#[test]
fn extensions_of_activiti_are_reported() {
    let xml = definitions(&format!(
        r#"<bpmn:process id="P" isExecutable="true" xmlns:activiti="http://activiti.org/bpmn">{START}
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>
<bpmn:userTask id="T" activiti:assignee="kermit">
<bpmn:extensionElements><activiti:taskListener><activiti:field/></activiti:taskListener></bpmn:extensionElements>
</bpmn:userTask>
</bpmn:process>"#
    ));
    assert_eq!(
        warnings(&xml),
        [
            warning(Code::IgnoredExtension, "T", 5),
            warning(Code::IgnoredExtension, "T", 6),
        ]
    );
    let parsed = parse(&xml).expect("valid");
    assert!(parsed.warnings[0].message.contains("activiti"));
}

/// The one element of this older namespace that Camunda 7 reads, and only where it
/// reads the one of `camunda:`.
#[test]
fn a_retry_cycle_of_fox_without_effect_is_reported() {
    let cycle = "<fox:failedJobRetryTimeCycle>R3/PT5M</fox:failedJobRetryTimeCycle>";
    let xml = definitions(&format!(
        r#"<bpmn:process id="P" isExecutable="true" xmlns:fox="http://www.camunda.com/fox">
<bpmn:extensionElements>{cycle}<fox:other/></bpmn:extensionElements>{START}
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"><bpmn:extensionElements>
{cycle}</bpmn:extensionElements></bpmn:sequenceFlow>
<bpmn:userTask id="T" camunda:asyncBefore="true"><bpmn:extensionElements>
<fox:other/></bpmn:extensionElements></bpmn:userTask></bpmn:process>"#
    ));
    assert_eq!(
        warnings(&xml),
        [
            warning(Code::IgnoredExtension, "P", 4),
            warning(Code::IgnoredExtension, "F", 6),
        ],
        "Camunda 7 does not read other elements either"
    );
    let parsed = parse(&xml).expect("valid");
    assert!(
        parsed.warnings[0].message.contains("no effect"),
        "{}",
        parsed.warnings[0].message
    );
}

#[test]
fn a_process_outside_of_the_namespace_of_bpmn_is_reported() {
    let valid = format!(r#"<bpmn:process id="P" isExecutable="true">{START}</bpmn:process>"#);
    for other in [
        r#"<process id="Q" isExecutable="true"/>"#,
        r#"<x:process xmlns:x="http://www.omg.org/spec/BPMN/20100524/WRONG" id="Q"/>"#,
        r#"<camunda:process id="Q"/>"#,
    ] {
        let xml = definitions(&format!("{valid}\n{other}"));
        let expected = [warning(Code::UnsupportedElement, "Q", 4)];
        assert_eq!(warnings(&xml), expected, "{other}");
    }
}

/// A process that is not executable is skipped with all that is in it.
#[test]
fn a_skipped_process_is_not_searched() {
    let xml = definitions(&format!(
        r#"<bpmn:process id="Q" isExecutable="false" xmlns:activiti="http://activiti.org/bpmn" activiti:x="1">
<bpmn:extensionElements><camunda:executionListener/></bpmn:extensionElements></bpmn:process>
<bpmn:process id="P" isExecutable="true">{START}</bpmn:process>"#
    ));
    assert_eq!(warnings(&xml), []);
}

/// The search is part of the limits: many of them end in one marker.
#[test]
fn many_unread_extensions_are_cut() {
    let many = "<camunda:bogus/>".repeat(20_000);
    let xml = process(&format!(
        "<bpmn:extensionElements>{many}</bpmn:extensionElements>{START}"
    ));
    let parsed = guarded(None, move || parse(xml)).expect("valid");
    assert_eq!(parsed.warnings.len(), 201);
    let last = parsed.warnings.last().expect("a marker");
    assert_eq!(last.code, Code::TooManyDiagnostics);
}

/// Finding the element of each one must not look at its ancestors again.
#[test]
fn many_unread_attributes_under_many_ancestors_take_little_work() {
    let attributes = |count| -> String {
        (0..count)
            .map(|n| format!(r#" activiti:a{n}="""#))
            .collect()
    };
    // Elements of BPMN without an ID, down to one far above.
    let outer = format!("<bpmn:message{}>", attributes(2_000)).repeat(55);
    let leaves = format!("<bpmn:x{}/>", attributes(250)).repeat(500);
    let nested = format!("{outer}{leaves}{}", "</bpmn:message>".repeat(55));
    let xml = definitions(&format!(
        r#"<bpmn:category xmlns:activiti="http://activiti.org/bpmn">{nested}</bpmn:category>
<bpmn:process id="P" isExecutable="true">{START}</bpmn:process>"#
    ));
    let parsed = guarded(None, move || {
        let mut options = ParseOptions::default();
        options.limits.max_attributes_per_element = 2_000;
        parse_bpmn(xml.as_bytes(), &options)
    })
    .expect("valid");
    assert_eq!(parsed.warnings.len(), 201);
    let first = &parsed.warnings[0];
    assert_eq!(first.element_id.as_deref(), Some("Definitions_1"));
}

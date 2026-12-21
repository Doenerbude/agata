//! XML front end (ADR-0021): size, encoding, DTD, limit pre-scan, roxmltree.

mod common;

use agata_model::{Code, Limits, ParseOptions, Severity, parse_bpmn};
use common::*;

/// NFR-15 (proposed), ADR-0021: size is checked before any decoding.
#[test]
fn rejects_oversized_input_before_decoding() {
    let max = Limits::default().max_bytes;
    let input = vec![0xFF_u8; max + 1]; // not UTF-8 either
    let d = assert_fatal(&parse(&input), Code::LimitSize);
    assert_eq!(d.severity, Severity::Error);

    let opts = ParseOptions {
        limits: Limits {
            max_bytes: 100,
            ..Limits::default()
        },
        ..ParseOptions::default()
    };
    let res = parse_bpmn(minimal_process().as_bytes(), &opts);
    assert_fatal(&res, Code::LimitSize);
}

/// ADR-0021: UTF-8 only; the error points at the first invalid byte.
#[test]
fn rejects_non_utf8_input() {
    // Latin-1 'ä' (0xE4) on line 2, after 4 characters.
    let mut input = b"<a>\n<b>x".to_vec();
    input.push(0xE4);
    input.extend_from_slice(b"</b></a>");
    let d = assert_fatal(&parse(&input), Code::XmlEncoding);
    assert_eq!((d.line, d.column), (Some(2), Some(5)));

    // UTF-16 (with BOM) is not supported either.
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain("<a/>".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    assert_fatal(&parse(&utf16), Code::XmlEncoding);
}

/// ADR-0021: a UTF-8 BOM is stripped.
#[test]
fn accepts_utf8_bom() {
    let mut input = vec![0xEF, 0xBB, 0xBF];
    input.extend_from_slice(minimal_process().as_bytes());
    let res = parse(&input);
    assert!(res.is_ok(), "{res:#?}");
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// NFR-7 (interpreted), NFR-15: no DTD, so no external entities (XXE).
#[test]
fn rejects_external_entity_doctype() {
    let d = assert_fatal(&parse(fixture("hostile/xxe.bpmn")), Code::XmlDtdForbidden);
    assert_eq!((d.line, d.column), (Some(2), Some(1)));
}

/// NFR-7 (interpreted), NFR-15: no DTD, so no entity expansion.
#[test]
fn rejects_billion_laughs() {
    assert_fatal(
        &parse(fixture("hostile/billion-laughs.bpmn")),
        Code::XmlDtdForbidden,
    );
}

/// ADR-0021: even an empty internal DTD is rejected.
#[test]
fn rejects_empty_internal_dtd() {
    let xml = minimal_process().replacen("?>\n", "?>\n<!DOCTYPE definitions>\n", 1);
    assert!(xml.contains("<!DOCTYPE definitions>"));
    assert_fatal(&parse(xml), Code::XmlDtdForbidden);
}

/// `<x a0="" a1="" … />` with `n` attributes.
fn element_with_attributes(n: usize) -> String {
    let mut s = String::from("<x");
    for i in 0..n {
        s.push_str(&format!(" a{i}=\"\""));
    }
    s.push_str("/>");
    s
}

/// NFR-15, ADR-0021 (challenge DA-1, measured case): roxmltree's duplicate
/// check is O(n²) per element, so the pre-scan caps attributes per element.
#[test]
fn rejects_attribute_flood_on_one_element() {
    let flood = element_with_attributes(65_535);
    let xml = definitions(&flood.repeat(15));
    assert!(xml.len() <= Limits::default().max_bytes, "{}", xml.len());
    let d = guarded(None, move || {
        assert_fatal(&parse(xml), Code::LimitAttributes)
    });
    assert_eq!(d.line, Some(3), "{d}");
}

/// NFR-15, ADR-0021: the attribute total per document is capped too.
#[test]
fn rejects_attribute_flood_across_document() {
    let ok = element_with_attributes(255);
    let xml = definitions(&ok.repeat(1_000));
    guarded(None, move || {
        assert_fatal(&parse(xml), Code::LimitAttributes)
    });
}

/// NFR-15, ADR-0021 (DA-1, R2-2): namespace declarations are capped per
/// element and per scope.
#[test]
fn rejects_namespace_flood() {
    // 60,000 declarations on the root → per-element limit.
    let mut decls = String::new();
    for i in 0..60_000 {
        decls.push_str(&format!(" xmlns:p{i}=\"urn:p{i}\""));
    }
    let xml = format!("<bpmn:definitions xmlns:bpmn=\"{BPMN_NS}\"{decls}/>");
    guarded(None, move || {
        assert_fatal(&parse(xml), Code::LimitNamespaces)
    });

    // 33 nested elements declaring 2 prefixes each → in-scope limit.
    let mut body = String::new();
    for i in 0..33 {
        body.push_str(&format!("<x xmlns:a{i}=\"urn:a\" xmlns:b{i}=\"urn:b\">"));
    }
    body.push_str(&"</x>".repeat(33));
    assert_fatal(&parse(definitions(&body)), Code::LimitNamespaces);
}

/// Review S-HIGH-1 (CWE-407): roxmltree compares namespace URI strings when
/// resolving same-named prefixed attributes. 63 long URIs that differ only at
/// the end plus thousands of elements using all prefixes cost 17 s of CPU. The
/// URI length cap rejects it in the pre-scan.
#[test]
fn rejects_long_namespace_uris() {
    let uri = |i: usize| format!("{}{i:04}", "u".repeat(65_000 - 4));
    let mut xml = format!("<bpmn:definitions xmlns:bpmn=\"{BPMN_NS}\"");
    for i in 1..32 {
        xml.push_str(&format!(" xmlns:p{i}=\"{}\"", uri(i)));
    }
    xml.push_str("><c");
    for i in 32..64 {
        xml.push_str(&format!(" xmlns:p{i}=\"{}\"", uri(i)));
    }
    xml.push('>');
    let mut e = String::from("<e");
    for i in 1..64 {
        e.push_str(&format!(" p{i}:a=\"\""));
    }
    e.push_str("/>");
    xml.push_str(&e.repeat(3_960));
    xml.push_str("</c></bpmn:definitions>");
    guarded(None, move || {
        let d = assert_fatal(&parse(xml), Code::LimitNamespaces);
        assert!(d.message.contains("512"), "{}", d.message);
    });

    // The default xmlns too.
    let xml = format!("<a xmlns=\"urn:{}\"/>", "x".repeat(600));
    assert_fatal(&parse(xml), Code::LimitNamespaces);
    // Exactly at the limit is fine for the pre-scan.
    let xml = format!("<a xmlns=\"{}\"/>", "x".repeat(512));
    let res = parse(xml);
    assert!(
        res.as_ref()
            .err()
            .is_none_or(|e| e.diagnostics[0].code != Code::LimitNamespaces)
    );
}

/// Review S-LOW-1: only UTF-8 may be declared.
#[test]
fn rejects_non_utf8_encoding_declaration() {
    for enc in ["ISO-8859-1", "UTF-16", "windows-1252"] {
        let xml = format!("<?xml version=\"1.0\" encoding=\"{enc}\"?><a/>");
        assert_fatal(&parse(xml), Code::XmlEncoding);
    }
    for enc in ["utf-8", "UTF-8"] {
        let xml = format!("<?xml version=\"1.0\" encoding=\"{enc}\"?><a/>");
        let res = parse(xml);
        assert!(
            res.as_ref()
                .err()
                .is_none_or(|e| e.diagnostics[0].code != Code::XmlEncoding),
            "{res:#?}"
        );
    }
}

/// Review S-LOW-1: a second BOM is not whitespace.
#[test]
fn rejects_second_bom() {
    let mut input = vec![0xEF, 0xBB, 0xBF, 0xEF, 0xBB, 0xBF];
    input.extend_from_slice(minimal_process().as_bytes());
    assert_fatal(&parse(&input), Code::XmlEncoding);
}

/// ADR-0021 (R2-2): the same binding declared on many siblings is harmless.
#[test]
fn accepts_repeated_xsi_declarations() {
    let mut shapes = String::new();
    for i in 0..100 {
        shapes.push_str(&format!(
            r#"<bpmndi:BPMNShape xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" id="Shape_{i}" bpmnElement="Start" />"#
        ));
    }
    let xml = minimal_process().replace(
        "</bpmn:definitions>",
        &format!(
            r#"<bpmndi:BPMNDiagram xmlns:bpmndi="http://www.omg.org/spec/BPMN/20100524/DI" id="Diagram_1"><bpmndi:BPMNPlane id="Plane_1" bpmnElement="P">{shapes}</bpmndi:BPMNPlane></bpmndi:BPMNDiagram>
</bpmn:definitions>"#
        ),
    );
    let res = parse(xml);
    assert!(res.is_ok(), "{res:#?}");
}

/// NFR-15, ADR-0021: element starts are capped per document.
#[test]
fn rejects_element_flood() {
    let max = Limits::default().max_elements as usize;
    let xml = definitions(&"<x/>".repeat(max + 1));
    guarded(None, move || assert_fatal(&parse(xml), Code::LimitElements));
}

/// NFR-15, ADR-0021 (DA-7): about 3.5M levels on a 2 MiB stack. The
/// pre-scan rejects at depth 65 and never builds a deep stack.
#[test]
fn rejects_deep_nesting_on_small_stack() {
    let max = Limits::default().max_bytes;
    let xml = "<a>".repeat(max / 3);
    let d = guarded(Some(2 * 1024 * 1024), move || {
        assert_fatal(&parse(xml), Code::LimitDepth)
    });
    assert_eq!((d.line, d.column), (Some(1), Some(64 * 3 + 1)));
}

/// NFR-15, ADR-0021: attribute values, text, comments and PIs are capped.
#[test]
fn rejects_overlong_attribute_value_and_text() {
    let max = Limits::default().max_attr_value_len;
    let long = "v".repeat(max + 1);
    let fits = "v".repeat(max);

    let attr = |v: &str| {
        process(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:task id="T" name="{v}" />"#
        ))
    };
    assert_fatal(&parse(attr(&long)), Code::LimitValueLength);
    assert!(parse(attr(&fits)).is_ok());

    let text = |v: &str| {
        process(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:documentation>{v}</bpmn:documentation>"#
        ))
    };
    assert_fatal(&parse(text(&long)), Code::LimitValueLength);
    assert!(parse(text(&fits)).is_ok());

    assert_fatal(
        &parse(process(&format!("<!--{long}-->"))),
        Code::LimitValueLength,
    );
    assert_fatal(
        &parse(process(&format!("<?pi {long}?>"))),
        Code::LimitValueLength,
    );
}

/// `<conditionExpression>` holding `run`, for the W2/W3 cases.
fn condition(run: &str) -> String {
    process(&format!(
        r#"<bpmn:sequenceFlow id="F" sourceRef="A" targetRef="B"><bpmn:conditionExpression xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="bpmn:tFormalExpression">{run}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
    ))
}

/// Repeats `chunk` up to just below `max_bytes` in total.
fn fill(chunk: &str) -> String {
    let budget = Limits::default().max_bytes - condition("").len();
    chunk.repeat(budget / chunk.len())
}

/// NFR-15, ADR-0021 (R2-1, case W2): roxmltree merges text split by entity
/// references into one node, so the pre-scan limits the merged run.
#[test]
fn rejects_text_split_by_entity_refs() {
    let chunk = format!("{}&amp;", "x".repeat(60_000));
    let xml = condition(&fill(&chunk));
    assert!(xml.len() <= Limits::default().max_bytes);
    guarded(None, move || {
        assert_fatal(&parse(xml), Code::LimitValueLength)
    });

    // Character references and comments in between do not split the run either.
    let chunk = format!("{}&#65;<!-- c -->", "x".repeat(60_000));
    let xml = condition(&fill(&chunk));
    guarded(None, move || {
        assert_fatal(&parse(xml), Code::LimitValueLength)
    });
}

/// NFR-15, ADR-0021 (R2-1, case W3): adjacent CDATA sections are one run.
#[test]
fn rejects_adjacent_cdata_sections() {
    let chunk = format!("<![CDATA[{}]]>", "y".repeat(60_000));
    let xml = condition(&fill(&chunk));
    guarded(None, move || {
        assert_fatal(&parse(xml), Code::LimitValueLength)
    });
}

/// DEP-3: malformed XML reports line and column.
#[test]
fn malformed_xml_reports_line_and_column() {
    // Tokenizer error (pre-scan): mismatched end tag on line 3.
    let d = assert_fatal(&parse("<a>\n  <b>\n  </c>\n</a>"), Code::XmlMalformed);
    assert_eq!(d.line, Some(3), "{d}");
    assert!(d.column.is_some(), "{d}");

    // Tree error (roxmltree): undeclared prefix `x` on line 2. roxmltree
    // counts '😀' as 1 column; the diagnostic counts 2 UTF-16 units.
    let d = assert_fatal(&parse("<a>\n  😀<x:b/>\n</a>"), Code::XmlMalformed);
    assert_eq!((d.line, d.column), (Some(2), Some(6)), "{d}");

    // Unclosed root (quick-xml accepts it, roxmltree does not).
    assert_fatal(&parse("<a><b></b>"), Code::XmlMalformed);
    // Not XML at all.
    assert_fatal(&parse("hello"), Code::XmlMalformed);
    assert_fatal(&parse(""), Code::XmlMalformed);

    // Messages quote at most 120 characters of input.
    let name = "n".repeat(100_000);
    for xml in [format!("<a></{name}>"), format!("<a><{name}:b/></a>")] {
        let d = assert_fatal(&parse(xml), Code::XmlMalformed);
        assert!(d.message.len() < 300, "{} bytes", d.message.len());
    }
}

/// ADR-0021, plan risk 6: roxmltree's own limits map to limit codes, not to
/// `xml-malformed`.
#[test]
fn maps_roxmltree_limits_to_limit_codes() {
    // Passes the pre-scan (32 declarations per element, 32 in scope), but
    // 2,100 × 32 distinct namespace URIs exceed roxmltree's u16 table.
    let mut body = String::new();
    let mut k = 0;
    for _ in 0..2_100 {
        body.push_str("<x");
        for j in 0..32 {
            body.push_str(&format!(" xmlns:p{j}=\"urn:{k}\""));
            k += 1;
        }
        body.push_str("/>");
    }
    let xml = format!("<r>{body}</r>");
    guarded(None, move || {
        assert_fatal(&parse(xml), Code::LimitNamespaces)
    });

    // Comments are nodes but not elements: the node backstop catches them.
    let max = Limits::default().max_nodes as usize;
    let xml = format!("<r>{}</r>", "<!---->".repeat(max + 1));
    guarded(None, move || assert_fatal(&parse(xml), Code::LimitNodes));
}

/// ADR-0021: a real Camunda Modeler 5.x root (10 namespaces) passes the front end.
#[test]
fn accepts_camunda_modeler_root_namespaces() {
    let res = parse(fixture("camunda7/modeler-root-namespaces.bpmn"));
    assert!(res.is_ok(), "{res:#?}");
}

mod never_panics {
    use super::*;
    use proptest::prelude::*;

    const FIXTURES: &[&str] = &[
        "hostile/xxe.bpmn",
        "hostile/billion-laughs.bpmn",
        "camunda7/modeler-root-namespaces.bpmn",
    ];

    #[derive(Debug, Clone)]
    enum Mutation {
        Flip { at: usize, byte: u8 },
        Truncate { at: usize },
        Splice { from: usize, len: usize, to: usize },
    }

    fn mutation() -> impl Strategy<Value = Mutation> {
        prop_oneof![
            (any::<usize>(), any::<u8>()).prop_map(|(at, byte)| Mutation::Flip { at, byte }),
            any::<usize>().prop_map(|at| Mutation::Truncate { at }),
            (any::<usize>(), 0..200_usize, any::<usize>())
                .prop_map(|(from, len, to)| Mutation::Splice { from, len, to }),
        ]
    }

    fn apply(mut doc: Vec<u8>, m: &Mutation) -> Vec<u8> {
        if doc.is_empty() {
            return doc;
        }
        let n = doc.len();
        match *m {
            Mutation::Flip { at, byte } => doc[at % n] = byte,
            Mutation::Truncate { at } => doc.truncate(at % n),
            Mutation::Splice { from, len, to } => {
                let from = from % n;
                let piece = doc[from..(from + len).min(n)].to_vec();
                let to = to % doc.len();
                doc.splice(to..to, piece);
            }
        }
        doc
    }

    proptest! {
        /// NFR-15: the front end never panics, whatever the bytes.
        #[test]
        fn proptest_front_end_never_panics(
            which in 0..FIXTURES.len(),
            mutations in prop::collection::vec(mutation(), 1..8),
        ) {
            let doc = mutations.iter().fold(fixture(FIXTURES[which]), apply);
            // Ok or Err are both fine; every error must carry a code.
            if let Err(e) = parse(&doc) {
                prop_assert!(!e.diagnostics.is_empty());
            }
        }
    }
}

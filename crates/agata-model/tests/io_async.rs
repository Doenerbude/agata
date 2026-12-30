//! I/O mappings, properties, async flags and retries (plan step 7).

mod common;

use agata_model::expr::{Dialect, ExprId, Owner};
use agata_model::model::{CompiledProcess, Element, MapKey, MappingValue};
use agata_model::{
    Code, Diagnostic, Limits, ParseError, ParseOptions, ParsedBpmn, Severity, parse_bpmn,
};
use common::*;

const EXTERNAL: &str = r#"camunda:type="external" camunda:topic="t""#;

/// `Start -> T -> End` where `T` is `<bpmn:{tag} id="T" {attrs}>{inner}</bpmn:{tag}>`.
fn task_xml(tag: &str, attrs: &str, inner: &str) -> String {
    process(&format!(
        r#"<bpmn:startEvent id="Start"/>
<bpmn:{tag} id="T" {attrs}>{inner}</bpmn:{tag}>
<bpmn:endEvent id="End"/>
<bpmn:sequenceFlow id="F1" sourceRef="Start" targetRef="T"/>
<bpmn:sequenceFlow id="F2" sourceRef="T" targetRef="End"/>"#
    ))
}

fn ext(inner: &str) -> String {
    format!("<bpmn:extensionElements>{inner}</bpmn:extensionElements>")
}

fn io(inner: &str) -> String {
    ext(&format!(
        "<camunda:inputOutput>{inner}</camunda:inputOutput>"
    ))
}

fn ok(res: Result<ParsedBpmn, ParseError>) -> (CompiledProcess, Vec<Diagnostic>) {
    match res {
        Ok(mut p) => (p.processes.remove(0), p.warnings),
        Err(e) => panic!("{:#?}", e.diagnostics),
    }
}

fn diagnostics(res: &Result<ParsedBpmn, ParseError>) -> &[Diagnostic] {
    match res {
        Ok(p) => &p.warnings,
        Err(e) => &e.diagnostics,
    }
}

fn count(res: &Result<ParsedBpmn, ParseError>, code: Code) -> usize {
    diagnostics(res).iter().filter(|d| d.code == code).count()
}

fn element<'p>(p: &'p CompiledProcess, id: &str) -> &'p Element {
    &p.elements[p.by_id[id].0 as usize]
}

fn show_expr(p: &CompiledProcess, id: ExprId) -> String {
    let e = &p.expressions[id.0 as usize];
    let d = match e.dialect {
        Dialect::Literal => "L",
        Dialect::Feel => "F",
        Dialect::Juel => "J",
    };
    format!("{d}:{}", e.source)
}

/// A compact rendering: `L:text`, `J:${x}`, `F:x`, `null`, `[a, b]`, `{k=v}`.
fn show(p: &CompiledProcess, v: &MappingValue) -> String {
    match v {
        MappingValue::Null => "null".into(),
        MappingValue::Expr(id) => show_expr(p, *id),
        MappingValue::List(items) => {
            let items: Vec<_> = items.iter().map(|i| show(p, i)).collect();
            format!("[{}]", items.join(", "))
        }
        MappingValue::Map(entries) => {
            let entries: Vec<_> = entries
                .iter()
                .map(|(k, v)| match k {
                    MapKey::Literal(k) => format!("{k}={}", show(p, v)),
                    MapKey::Expr(id) => format!("{}={}", show_expr(p, *id), show(p, v)),
                })
                .collect();
            format!("{{{}}}", entries.join(", "))
        }
    }
}

fn shown(p: &CompiledProcess, params: &[agata_model::model::IoParam]) -> Vec<String> {
    params
        .iter()
        .map(|i| format!("{}: {}", i.name, show(p, &i.value)))
        .collect()
}

/// ENG-13: text, `list` and `map` values, nested and empty ones.
#[test]
fn input_output_text_list_map_and_empty_nested() {
    let (p, w) = ok(parse(task_xml(
        "serviceTask",
        EXTERNAL,
        &io(r#"
<camunda:inputParameter name="text"> hello </camunda:inputParameter>
<camunda:inputParameter name="juel">${a}</camunda:inputParameter>
<camunda:inputParameter name="feel">=a + 1</camunda:inputParameter>
<camunda:inputParameter name="empty"/>
<camunda:inputParameter name="list">
  <camunda:list>
    <camunda:value>x</camunda:value>
    <camunda:value>${y}</camunda:value>
    <camunda:list><camunda:value>n</camunda:value></camunda:list>
    <camunda:map><camunda:entry key="k">v</camunda:entry></camunda:map>
    <camunda:value/>
  </camunda:list>
</camunda:inputParameter>
<camunda:inputParameter name="map">
  <camunda:map>
    <camunda:entry key="a">1</camunda:entry>
    <camunda:entry key="l"><camunda:list/></camunda:entry>
    <camunda:entry key="m"><camunda:map/></camunda:entry>
    <camunda:entry key="n"><camunda:list><camunda:map><camunda:entry key="d">${z}</camunda:entry></camunda:map></camunda:list></camunda:entry>
    <camunda:entry key="e"/>
  </camunda:map>
</camunda:inputParameter>
<camunda:outputParameter name="out">${r}</camunda:outputParameter>"#),
    )));
    assert_eq!(
        w.iter().map(|d| d.code).collect::<Vec<_>>(),
        [Code::AmbiguousFeelPrefix]
    );
    let e = element(&p, "T");
    assert_eq!(
        shown(&p, &e.io.inputs),
        [
            "text: L:hello",
            "juel: J:${a}",
            "feel: F:a + 1",
            "empty: null",
            "list: [L:x, J:${y}, [L:n], {k=L:v}, null]",
            "map: {a=L:1, l=[], m={}, n=[{d=J:${z}}], e=null}",
        ]
    );
    assert_eq!(shown(&p, &e.io.outputs), ["out: J:${r}"]);
    let first = &p.expressions[0];
    assert_eq!(first.owner, Owner::Element(p.by_id["T"]));
    assert!(first.line > 0);
}

/// Nesting is limited, and reading it never needs much stack.
#[test]
fn deeply_nested_list_is_limited() {
    let nested = |depth: usize| {
        let inner = format!(
            "{}<camunda:value>x</camunda:value>{}",
            "<camunda:list>".repeat(depth),
            "</camunda:list>".repeat(depth)
        );
        task_xml(
            "serviceTask",
            EXTERNAL,
            &io(&format!(
                r#"<camunda:inputParameter name="a">{inner}</camunda:inputParameter>"#
            )),
        )
    };
    let opts = ParseOptions {
        limits: Limits {
            max_depth: 1000,
            ..Limits::default()
        },
        ..ParseOptions::default()
    };
    for (depth, limited) in [(32, false), (33, true), (900, true)] {
        let xml = nested(depth);
        let opts = opts.clone();
        let res = guarded(Some(256 * 1024), move || {
            parse_bpmn(xml.as_bytes(), &opts).map(|p| p.processes.len())
        });
        match (limited, res) {
            (false, Ok(1)) => {}
            (true, Err(e)) => {
                assert_eq!(e.diagnostics.len(), 1, "{:#?}", e.diagnostics);
                assert_eq!(e.diagnostics[0].code, Code::LimitDepth);
            }
            (_, other) => panic!("depth {depth}: {other:?}"),
        }
    }
}

/// ENG-13: the matrix of elements that allow input and output.
#[test]
fn io_mapping_matrix() {
    // (element, attributes, input allowed, output allowed)
    let cases = [
        ("task", "", true, true),
        ("manualTask", "", true, true),
        ("userTask", "", true, true),
        ("serviceTask", EXTERNAL, true, true),
        ("businessRuleTask", EXTERNAL, true, true),
        ("intermediateThrowEvent", "", true, true),
        ("endEvent", "", true, false),
        ("startEvent", "", false, false),
        ("exclusiveGateway", "", false, false),
        ("parallelGateway", "", false, false),
    ];
    for (tag, attrs, input, output) in cases {
        for (kind, param, allowed) in [
            ("input", "inputParameter", input),
            ("output", "outputParameter", output),
        ] {
            let xml = process(&format!(
                r#"<bpmn:{tag} id="T" {attrs}>{}</bpmn:{tag}>"#,
                io(&format!(r#"<camunda:{param} name="a">1</camunda:{param}>"#))
            ));
            let res = parse(xml);
            let n = count(&res, Code::InvalidIoMapping);
            assert_eq!(n, usize::from(!allowed), "{tag} {kind}: {res:#?}");
            if !allowed {
                let d = assert_diag(&res, Code::InvalidIoMapping, Some("T"));
                assert_eq!(d.severity, Severity::Error);
            }
        }
    }
}

/// ENG-13, ADR-0024: scripts are rejected; parameter names are required.
#[test]
fn io_script_value_and_empty_name_rejected() {
    let res = parse(task_xml(
        "serviceTask",
        EXTERNAL,
        &io(
            r#"<camunda:inputParameter name="a"><camunda:script scriptFormat="groovy">1</camunda:script></camunda:inputParameter>"#,
        ),
    ));
    assert_diag(&res, Code::UnsupportedElement, Some("T"));
    assert!(res.is_err());

    // A script nested in a list item.
    let res = parse(task_xml(
        "serviceTask",
        EXTERNAL,
        &io(
            r#"<camunda:inputParameter name="a"><camunda:list><camunda:script scriptFormat="groovy">1</camunda:script></camunda:list></camunda:inputParameter>"#,
        ),
    ));
    assert_diag(&res, Code::UnsupportedElement, Some("T"));

    for name in [r#"name="""#, r#"name="  ""#, ""] {
        let res = parse(task_xml(
            "serviceTask",
            EXTERNAL,
            &io(&format!(
                r#"<camunda:outputParameter {name}>1</camunda:outputParameter>"#
            )),
        ));
        assert_diag(&res, Code::InvalidIoMapping, Some("T"));
    }

    // Map entries need a key.
    let res = parse(task_xml(
        "serviceTask",
        EXTERNAL,
        &io(
            r#"<camunda:inputParameter name="a"><camunda:map><camunda:entry>1</camunda:entry></camunda:map></camunda:inputParameter>"#,
        ),
    ));
    assert_diag(&res, Code::InvalidIoMapping, Some("T"));

    // Text next to a nested element is ambiguous.
    let res = parse(task_xml(
        "serviceTask",
        EXTERNAL,
        &io(r#"<camunda:inputParameter name="a">oops<camunda:list/></camunda:inputParameter>"#),
    ));
    assert_diag(&res, Code::InvalidIoMapping, Some("T"));
}

/// A task with a map of `entries`.
fn map_xml(entries: &str) -> String {
    let open = r#"<camunda:inputParameter name="a"><camunda:map>"#;
    let close = "</camunda:map></camunda:inputParameter>";
    task_xml("task", "", &io(&format!("{open}\n{entries}{close}")))
}

fn entry(key: &str) -> String {
    format!(r#"<camunda:entry key="{key}">1</camunda:entry>"#)
}

/// Where `needle` starts in `xml`: line and column, both from 1.
fn place(xml: &str, needle: &str) -> (Option<u32>, Option<u32>) {
    let before = &xml[..xml.find(needle).expect("the text")];
    let line = before.matches('\n').count() + 1;
    let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    (u32::try_from(line).ok(), u32::try_from(column).ok())
}

/// ENG-13, ADR-0023: a map key is a value field (#77). White space stays, as
/// in an attribute of Camunda 7.
#[test]
fn an_expression_in_a_map_key_is_an_expression() {
    let keys = ["${x}", "k-#{y}", " ${z} ", " lit ", "{x}", r"\${e}", " = f"];
    let xml = map_xml(&keys.map(entry).concat());
    let (p, warnings) = ok(parse(xml.clone()));
    assert_eq!(
        shown(&p, &element(&p, "T").io.inputs),
        [r"a: {J:${x}=L:1, J:k-#{y}=L:1, J: ${z} =L:1,  lit =L:1, {x}=L:1, J:\${e}=L:1, F: f=L:1}"]
    );
    // The key comes before its value.
    let first = &p.expressions[0];
    assert_eq!(first.source, "${x}");
    assert_eq!(first.owner, Owner::Element(p.by_id["T"]));
    assert_eq!((Some(first.line), Some(first.column)), place(&xml, "${x}"));
    let [warning] = &warnings[..] else {
        panic!("{warnings:#?}");
    };
    assert_eq!(warning.code, Code::AmbiguousFeelPrefix);
    assert_eq!((warning.line, warning.column), place(&xml, " = f"));
    let agata = xml.replace(
        "http://camunda.org/schema/1.0/bpmn",
        "http://agata.dev/schema/1.0/bpmn",
    );
    assert_ne!(agata, xml);
    assert_eq!(ok(parse(agata)).1, []);
}

#[test]
fn a_bad_map_key_is_reported_at_its_attribute() {
    let long = "a".repeat(1025);
    for (key, code) in [
        ("", Code::InvalidIoMapping),
        ("  ", Code::InvalidIoMapping),
        (" = ", Code::InvalidIoMapping),
        ("a&#8203;", Code::InvalidAttribute),
        (&long, Code::ValueTooLong),
    ] {
        let xml = map_xml(&entry(key));
        let res = parse(xml.clone());
        let d = assert_diag(&res, code, Some("T"));
        assert_eq!(count(&res, code), 1, "{res:#?}");
        let (line, column) = place(&xml, r#"key=""#);
        assert_eq!(
            (d.line, d.column),
            (line, column.map(|c| c + 5)),
            "{key:.9}"
        );
        assert_eq!(d.severity, Severity::Error);
    }
    // An expression may be longer than a literal.
    ok(parse(map_xml(&entry(&format!("${{{long}}}")))));
}

/// The same text gives the same key, and the last entry wins, as in Camunda 7.
#[test]
fn a_repeated_map_key_is_a_warning_and_the_last_entry_wins() {
    for (key, shown_key) in [("a", "a"), ("${x}", "J:${x}"), ("=x", "F:x")] {
        let entry = |value: &str| format!(r#"<camunda:entry key="{key}">{value}</camunda:entry>"#);
        let other = r#"<camunda:entry key="b">0</camunda:entry>"#;
        let entries = [&entry("${old}"), other, &entry("2"), &entry("3")].map(String::from);
        let xml = map_xml(&entries.join("\n"));
        let (p, mut warnings) = ok(parse(xml.clone()));
        warnings.retain(|d| d.code != Code::AmbiguousFeelPrefix);
        assert_eq!(
            shown(&p, &element(&p, "T").io.inputs),
            [format!("a: {{{shown_key}=L:3, b=L:0}}")]
        );
        // Problems in a dropped entry are still found.
        assert!(p.expressions.iter().any(|e| e.source == "${old}"));
        assert_eq!(warnings.len(), 2, "{warnings:#?}");
        let (line, column) = place(&xml, r#"key=""#);
        for (d, lines) in warnings.iter().zip([2, 3]) {
            assert_eq!(
                (d.code, d.severity),
                (Code::DuplicateMapKey, Severity::Warning)
            );
            assert_eq!(d.element_id.as_deref(), Some("T"));
            let expected = (line.map(|l| l + lines), column.map(|c| c + 5));
            assert_eq!((d.line, d.column), expected, "{key}");
        }
    }
    // Other texts, and the same key in another map.
    let nested = r#"<camunda:entry key="b"><camunda:map><camunda:entry key="a"/></camunda:map></camunda:entry>"#;
    let keys = ["a", " a", "A", "${a}", "=a"].map(entry).concat();
    let (_, warnings) = ok(parse(map_xml(&format!("{keys}{nested}"))));
    assert!(warnings.iter().all(|d| d.code != Code::DuplicateMapKey));
}

/// A dropped entry can be a map or list of its own.
#[test]
fn a_repeated_map_key_replaces_a_nested_value() {
    let entries = r#"<camunda:entry key="a"><camunda:map><camunda:entry key="a">1</camunda:entry></camunda:map></camunda:entry>
<camunda:entry key="a"><camunda:list><camunda:value>2</camunda:value></camunda:list></camunda:entry>"#;
    let (p, warnings) = ok(parse(map_xml(entries)));
    assert_eq!(shown(&p, &element(&p, "T").io.inputs), ["a: {a=[L:2]}"]);
    assert_eq!(warnings.len(), 1);
}

/// The key is classified after the XML parser has resolved the references.
#[test]
fn a_map_key_with_character_references_is_classified_by_its_text() {
    let (p, _) = ok(parse(map_xml(&["&#36;{x}", "&#61;x"].map(entry).concat())));
    assert_eq!(
        shown(&p, &element(&p, "T").io.inputs),
        ["a: {J:${x}=L:1, F:x=L:1}"]
    );
    let res = parse(map_xml(&entry("a&#10;b")));
    assert_diag(&res, Code::InvalidAttribute, Some("T"));
    assert!(res.is_err());
}

#[test]
fn a_nested_map_can_have_an_expression_as_key() {
    let map = format!("<camunda:map>{}</camunda:map>", entry("${x}"));
    let entries = format!(
        r#"<camunda:entry key="l"><camunda:list>{map}</camunda:list></camunda:entry>
<camunda:entry key="${{m}}">{map}</camunda:entry>"#
    );
    let (p, _) = ok(parse(map_xml(&entries)));
    assert_eq!(
        shown(&p, &element(&p, "T").io.inputs),
        ["a: {l=[{J:${x}=L:1}], J:${m}={J:${x}=L:1}}"]
    );
}

/// NFR-15: keys with an expression count towards `max_expressions`.
#[test]
fn expressions_in_map_keys_are_counted() {
    let xml = map_xml(&entry("${x}"));
    let opts = |max_expressions| ParseOptions {
        limits: Limits {
            max_expressions,
            ..Limits::default()
        },
        ..ParseOptions::default()
    };
    assert!(parse_bpmn(xml.as_bytes(), &opts(2)).is_ok());
    let res = parse_bpmn(xml.as_bytes(), &opts(1));
    assert_diag(&res, Code::LimitExpressions, None);
}

/// `camunda:properties` keep their order and duplicates.
#[test]
fn properties_kept_in_order() {
    let (p, w) = ok(parse(task_xml(
        "userTask",
        "",
        &ext(r#"<camunda:properties>
  <camunda:property name="b" value="2"/>
  <camunda:property name="a" value="1"/>
  <camunda:property name="b" value="3"/>
  <camunda:property name="empty"/>
</camunda:properties>"#),
    )));
    assert!(w.is_empty(), "{w:#?}");
    let got: Vec<_> = element(&p, "T")
        .properties
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(got, [("b", "2"), ("a", "1"), ("b", "3"), ("empty", "")]);

    let res = parse(task_xml(
        "userTask",
        "",
        &ext(r#"<camunda:properties><camunda:property value="1"/></camunda:properties>"#),
    ));
    assert_diag(&res, Code::MissingAttribute, Some("T"));
}

/// ENG-10: async flags, the legacy `async` alias and `exclusive`.
#[test]
fn async_flags_legacy_alias_exclusive_default_and_invalid_value() {
    let flags = |tag: &str, attrs: &str| {
        let xml = match tag {
            "startEvent" => process(&format!(r#"<bpmn:{tag} id="T" {attrs}/>"#)),
            "endEvent" => process(&format!(
                r#"<bpmn:startEvent id="S"/><bpmn:{tag} id="T" {attrs}/>"#
            )),
            _ => task_xml(tag, attrs, ""),
        };
        let res = parse(xml);
        let p = match &res {
            Ok(p) => p.processes[0].clone(),
            Err(e) => panic!("{tag} {attrs}: {:#?}", e.diagnostics),
        };
        let a = element(&p, "T").asynchrony;
        (a.before, a.after, a.exclusive)
    };
    assert_eq!(flags("task", ""), (false, false, true));
    assert_eq!(
        flags("task", r#"camunda:asyncBefore="true""#),
        (true, false, true)
    );
    assert_eq!(
        flags(
            "task",
            r#"camunda:asyncAfter="true" camunda:exclusive="false""#
        ),
        (false, true, false)
    );
    assert_eq!(
        flags("task", r#"camunda:async="true""#),
        (true, false, true)
    );
    assert_eq!(
        flags("task", r#"camunda:async="false" camunda:asyncAfter="yes""#),
        (false, true, true)
    );
    assert_eq!(
        flags("startEvent", r#"camunda:asyncBefore="true""#),
        (true, false, true)
    );
    assert_eq!(
        flags("endEvent", r#"camunda:asyncAfter="true""#),
        (false, true, true)
    );
    assert_eq!(
        flags(
            "serviceTask",
            &format!(
                r#"{EXTERNAL} operaton:asyncBefore="true" xmlns:operaton="http://operaton.org/schema/1.0/bpmn""#
            )
        ),
        (true, false, true)
    );

    for attr in ["asyncBefore", "asyncAfter", "exclusive", "async"] {
        for tag in ["task", "endEvent"] {
            let xml = if tag == "task" {
                task_xml(tag, &format!(r#"camunda:{attr}="maybe""#), "")
            } else {
                process(&format!(
                    r#"<bpmn:endEvent id="T" camunda:{attr}="maybe"/>"#
                ))
            };
            let res = parse(xml);
            let d = assert_diag(&res, Code::InvalidAttribute, Some("T"));
            assert!(d.message.contains(attr), "{}", d.message);
        }
    }
}

/// ENG-10, ADR-0023: `failedJobRetryTimeCycle` is a value field.
#[test]
fn failed_job_retry_time_cycle_is_value_field() {
    let cycle = |tag: &str, text: &str| {
        let (p, w) = ok(parse(task_xml(
            tag,
            "",
            &ext(&format!(
                "<camunda:failedJobRetryTimeCycle>{text}</camunda:failedJobRetryTimeCycle>"
            )),
        )));
        let id = element(&p, "T").retry_time_cycle;
        (id.map(|i| p.expressions[i.0 as usize].clone()), p, w)
    };
    let (e, p, w) = cycle("task", " R3/PT10M ");
    assert!(w.is_empty(), "{w:#?}");
    let e = e.unwrap();
    assert_eq!(
        (e.dialect, e.source.as_str()),
        (Dialect::Literal, "R3/PT10M")
    );
    assert_eq!(e.owner, Owner::Element(p.by_id["T"]));
    assert!(e.line > 0);

    let (e, ..) = cycle("userTask", "${cycle}");
    assert_eq!(e.unwrap().dialect, Dialect::Juel);
    let (e, _, w) = cycle("manualTask", "=cycle");
    let e = e.unwrap();
    assert_eq!((e.dialect, e.source.as_str()), (Dialect::Feel, "cycle"));
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].code, Code::AmbiguousFeelPrefix);

    let (e, ..) = cycle("task", "  ");
    assert_eq!(e, None);
    let (p, _) = ok(parse(task_xml("task", "", "")));
    assert_eq!(element(&p, "T").retry_time_cycle, None);
}

/// DEP-3, ADR-0066: `fox:` is read like `camunda:`, and wins if both are there.
#[test]
fn the_retry_cycle_of_fox_is_read() {
    const FOX: &str = r#"xmlns:fox="http://www.camunda.com/fox""#;
    let fox = |text: &str| {
        format!(
            "<fox:failedJobRetryTimeCycle {FOX}>{text}</fox:failedJobRetryTimeCycle><fox:other {FOX}/>"
        )
    };
    let cycle = |vendor: &str, text: &str| {
        format!("<{vendor}:failedJobRetryTimeCycle>{text}</{vendor}:failedJobRetryTimeCycle>")
    };
    let read = |inner: &str| {
        let (p, warnings) = ok(parse(task_xml("userTask", "", &ext(inner))));
        let id = element(&p, "T").retry_time_cycle;
        let source = id.map(|i| p.expressions[i.0 as usize].source.clone());
        (source, p.expressions.len(), warnings)
    };
    let (source, count, warnings) = read(&fox("R4/PT1M"));
    assert_eq!((source.as_deref(), count), (Some("R4/PT1M"), 1));
    assert!(warnings.is_empty(), "{warnings:?}");

    for (vendor, both) in [
        ("camunda", [cycle("camunda", "R3/PT1M"), fox("R4/PT1M")]),
        ("camunda", [fox("R4/PT1M"), cycle("camunda", "R3/PT1M")]),
    ] {
        let (source, count, warnings) = read(&both.concat());
        assert_eq!((source.as_deref(), count), (Some("R4/PT1M"), 1));
        let [warning] = &warnings[..] else {
            panic!("{warnings:?}");
        };
        assert_eq!(warning.code, Code::IgnoredExtension);
        assert_eq!(warning.element_id.as_deref(), Some("T"));
        let message = &warning.message;
        assert!(
            message.contains(&format!("of {vendor}: is ignored")),
            "{message}"
        );
    }

    // As in Camunda 7, also an empty one wins.
    let (source, _, warnings) = read(&(fox(" ") + &cycle("camunda", "R3/PT1M")));
    assert_eq!((source, warnings.len()), (None, 1));
    let agata = r#"<a:failedJobRetryTimeCycle xmlns:a="http://agata.dev/schema/1.0/bpmn">R2/PT1M</a:failedJobRetryTimeCycle>"#;
    let (source, _, warnings) = read(&(fox("R4/PT1M") + agata));
    assert_eq!(source.as_deref(), Some("R4/PT1M"));
    assert!(warnings[0].message.contains("of agata: is ignored"));

    for twice in [
        fox("R4/PT1M") + &fox("R5/PT1M"),
        cycle("camunda", "R3/PT1M") + &cycle("camunda", "R3/PT1M") + &fox("R4/PT1M"),
    ] {
        let res = parse(task_xml("userTask", "", &ext(&twice)));
        let d = assert_diag(&res, Code::ConflictingExtension, Some("T"));
        assert_eq!(d.severity, Severity::Error);
    }
}

/// JOB-6, ADR-0075: a value field of every flow node, also without an async boundary.
#[test]
fn the_job_priority_of_an_element_is_kept() {
    let xml = process(
        r#"<bpmn:startEvent id="A" camunda:asyncBefore="true" camunda:jobPriority="-3"/>
<bpmn:exclusiveGateway id="G" camunda:jobPriority="5"/>
<bpmn:serviceTask id="S" camunda:type="external" camunda:topic="t" camunda:jobPriority="=p + 1"/>
<bpmn:userTask id="U" camunda:jobPriority=" "/>
<bpmn:task id="T"/>
<bpmn:endEvent id="E" camunda:jobPriority="${p}"/>
<bpmn:sequenceFlow id="F" sourceRef="G" targetRef="E"/>"#,
    );
    let parsed = parse(xml).unwrap();
    let codes = parsed.warnings.iter().map(|d| d.code);
    let codes: Vec<_> = codes.filter(|code| *code != Code::Unreachable).collect();
    assert_eq!(codes, [Code::AmbiguousFeelPrefix]);
    let process = &parsed.processes[0];
    for (id, expected) in [
        ("A", Some((Dialect::Literal, "-3"))),
        ("G", Some((Dialect::Literal, "5"))),
        ("S", Some((Dialect::Feel, "p + 1"))),
        ("U", None),
        ("T", None),
        ("E", Some((Dialect::Juel, "${p}"))),
    ] {
        let idx = process.by_id[id];
        let expression = process
            .element(idx)
            .job_priority
            .map(|priority| process.get_expression(priority).expect("an expression"));
        let found = expression.map(|e| (e.dialect, e.source.as_str()));
        assert_eq!(found, expected, "{id}");
        assert!(expression.is_none_or(|e| e.owner == Owner::Element(idx)));
    }
}

/// NFR-15: I/O values and retry cycles count towards `max_expressions`, in
/// one counter shared with the conditions, and it is reported once.
#[test]
fn expression_limit_is_enforced() {
    let body = format!(
        "{}{}",
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>"#,
        r#"<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="E"><bpmn:conditionExpression>a</bpmn:conditionExpression></bpmn:sequenceFlow>"#
    );
    let task = |params: usize| {
        let params: String = (0..params)
            .map(|i| {
                format!(r#"<camunda:inputParameter name="p{i}">${{x{i}}}</camunda:inputParameter>"#)
            })
            .collect();
        process(&format!(
            r#"{body}<bpmn:task id="T">{}</bpmn:task>"#,
            io(&params)
        ))
    };
    let opts = |n| ParseOptions {
        limits: Limits {
            max_expressions: n,
            ..Limits::default()
        },
        ..ParseOptions::default()
    };
    // One condition plus three parameters.
    let xml = task(3);
    assert!(parse_bpmn(xml.as_bytes(), &opts(4)).is_ok());
    let res = parse_bpmn(xml.as_bytes(), &opts(3));
    assert_eq!(count(&res, Code::LimitExpressions), 1, "{res:#?}");
    let res = parse_bpmn(xml.as_bytes(), &opts(1));
    assert_eq!(count(&res, Code::LimitExpressions), 1, "{res:#?}");

    // A retry cycle counts too.
    let xml = process(&format!(
        r#"{body}<bpmn:task id="T">{}</bpmn:task>"#,
        ext("<camunda:failedJobRetryTimeCycle>R3/PT1M</camunda:failedJobRetryTimeCycle>")
    ));
    assert!(parse_bpmn(xml.as_bytes(), &opts(2)).is_ok());
    let res = parse_bpmn(xml.as_bytes(), &opts(1));
    assert_diag(&res, Code::LimitExpressions, None);
}

/// DEP-3, NFR-15 (S-2): parameter names, map keys and property names are
/// identifiers.
#[test]
fn names_and_keys_with_unsafe_characters_are_rejected() {
    fn row(label: &'static str, field: &'static str, ext: &'static str) -> common::UnsafeRow {
        let xml = move |v: &str| {
            common::process(&format!(
                r#"<bpmn:startEvent id="S"/><bpmn:task id="T"><bpmn:extensionElements>{}</bpmn:extensionElements></bpmn:task>"#,
                ext.replace("{}", v)
            ))
        };
        (label, "T", field, Box::new(xml))
    }
    common::assert_unsafe_literals_rejected(&[
        row(
            "inputParameter name",
            "parameter name",
            r#"<camunda:inputOutput><camunda:inputParameter name="{}">1</camunda:inputParameter></camunda:inputOutput>"#,
        ),
        row(
            "outputParameter name",
            "parameter name",
            r#"<camunda:inputOutput><camunda:outputParameter name="{}">1</camunda:outputParameter></camunda:inputOutput>"#,
        ),
        row(
            "map entry key",
            "map key",
            r#"<camunda:inputOutput><camunda:inputParameter name="a"><camunda:map><camunda:entry key="{}">1</camunda:entry></camunda:map></camunda:inputParameter></camunda:inputOutput>"#,
        ),
        row(
            "nested map entry key",
            "map key",
            r#"<camunda:inputOutput><camunda:inputParameter name="a"><camunda:list><camunda:map><camunda:entry key="o"><camunda:map><camunda:entry key="{}">1</camunda:entry></camunda:map></camunda:entry></camunda:map></camunda:list></camunda:inputParameter></camunda:inputOutput>"#,
        ),
        row(
            "property name",
            "property name",
            r#"<camunda:properties><camunda:property name="{}" value="1"/></camunda:properties>"#,
        ),
    ]);
}

/// DEP-3: a value has text or one `list`, `map` or `script`, nothing else.
#[test]
fn unexpected_content_of_a_value_is_an_error() {
    let list = |inner: &str| format!("<camunda:list>{inner}</camunda:list>");
    let value = |inner: &str| format!("<camunda:value>{inner}</camunda:value>");
    let map = |inner: &str| format!("<camunda:map>{inner}</camunda:map>");
    let entry = |inner: &str| {
        map(&format!(
            r#"<camunda:entry key="k">{inner}</camunda:entry>"#
        ))
    };
    for child in [
        "<list/>",
        r#"<x:b xmlns:x="urn:x">b</x:b>"#,
        "<bpmn:text>b</bpmn:text>",
    ] {
        for inner in [
            child.to_owned(),
            list(child),
            list(&value(child)),
            map(child),
            entry(child),
        ] {
            let xml = task_xml(
                "userTask",
                "",
                &io(&format!(
                    r#"<camunda:inputParameter name="p">{inner}</camunda:inputParameter>"#
                )),
            );
            common::assert_only_error_at(&xml, Code::InvalidIoMapping, "T", child);
        }
    }
    let both = task_xml(
        "userTask",
        "",
        &io(r#"<camunda:inputParameter name="p">a<b/></camunda:inputParameter>"#),
    );
    assert!(count(&parse(both), Code::InvalidIoMapping) > 0);
}

/// DEP-3: extensions and parameters that are skipped are reported.
#[test]
fn misplaced_extensions_are_reported() {
    let cycle = |n: u32| {
        format!("<camunda:failedJobRetryTimeCycle>R{n}/PT1M</camunda:failedJobRetryTimeCycle>")
    };
    let agata = r#"<a:failedJobRetryTimeCycle xmlns:a="http://agata.dev/schema/1.0/bpmn">R2/PT1M</a:failedJobRetryTimeCycle>"#;
    for (inner, code, at) in [
        (ext("<inputOutput/>"), Code::UnsupportedElement, "<inputO"),
        (
            ext("<bpmn:inputOutput/>"),
            Code::UnsupportedElement,
            "<bpmn:inputO",
        ),
        (
            ext("<camunda:failedJobRetryTimeCycle>R3/PT1M<b/></camunda:failedJobRetryTimeCycle>"),
            Code::UnsupportedElement,
            "<b/>",
        ),
        (
            ext(&format!("{}{}", cycle(1), cycle(2))),
            Code::ConflictingExtension,
            "<camunda:failedJobRetryTimeCycle>R2",
        ),
        (
            ext(&format!("{}{agata}", cycle(1))),
            Code::ConflictingExtension,
            "<a:failed",
        ),
    ] {
        common::assert_only_error_at(&task_xml("userTask", "", &inner), code, "T", at);
    }
    // Camunda 7 deploys this and skips the parameter as well.
    let res = parse(task_xml(
        "userTask",
        "",
        &io(r#"<inputParameter name="p">a</inputParameter><x:y xmlns:x="urn:x"/>"#),
    ));
    let (p, warnings) = ok(res);
    assert!(element(&p, "T").io.inputs.is_empty());
    let codes: Vec<_> = warnings.iter().map(|d| d.code).collect();
    assert_eq!(codes, [Code::UnknownExtension]);
}

/// DEP-3: Camunda 7 skips this content too, so it is only a warning.
#[test]
fn skipped_content_of_extensions_warns() {
    for (inner, code, text) in [
        (
            io(
                r#"<camunda:inputParameter name="p"><camunda:list>stray<camunda:value>a</camunda:value></camunda:list></camunda:inputParameter>"#,
            ),
            Code::InvalidIoMapping,
            "<list>",
        ),
        (
            io(
                r#"<camunda:inputParameter name="p"><camunda:map>stray<camunda:entry key="k">a</camunda:entry></camunda:map></camunda:inputParameter>"#,
            ),
            Code::InvalidIoMapping,
            "<map>",
        ),
        (
            io(r#"<inputParameter name="p">a</inputParameter>"#),
            Code::UnknownExtension,
            "vendor namespace",
        ),
        (
            ext(
                r#"<camunda:properties><property name="a" value="b"/><x:y xmlns:x="urn:x"/></camunda:properties>"#,
            ),
            Code::UnknownExtension,
            "<property>",
        ),
        (
            ext("<camunda:properties><camunda:propery/></camunda:properties>"),
            Code::UnknownExtension,
            "<propery>",
        ),
    ] {
        let (_, warnings) = ok(parse(task_xml("userTask", "", &inner)));
        let [d] = warnings.as_slice() else {
            panic!("{inner}: {warnings:#?}");
        };
        assert_eq!((d.code, d.element_id.as_deref()), (code, Some("T")), "{d}");
        assert!(d.message.contains(text), "{d}");
    }
}

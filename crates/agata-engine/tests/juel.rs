//! JUEL expressions of a process model (ENG-21, DEP-5, NFR-15; ADR-0039,
//! ADR-0053, ADR-0054).

use agata_engine::Clock;
use agata_engine::clock::ManualClock;
use agata_engine::expr::{
    CompiledExpression, CompiledExpressions, Evaluation, ExprError, ExprOptions,
    compile_expressions,
};
use agata_feel::{Context, LimitExceeded, List, StepBudget, Value, WarningKind};
use agata_model::expr::{Dialect, ExprId};
use agata_model::model::{CompiledProcess, MapKey, MappingValue};
use agata_model::{Code, Diagnostic, ParseOptions, Severity, parse_bpmn};
use jiff::Timestamp;

const FIRST: ExprId = ExprId(0);

/// A process with one user task per assignee, `T0` and so on, one per line
/// from line 4 on.
fn process(assignees: &[&str]) -> CompiledProcess {
    document(&user_tasks(assignees))
}

fn user_tasks(assignees: &[&str]) -> String {
    let tasks: Vec<_> = assignees
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let text = text.replace('&', "&amp;").replace('<', "&lt;");
            format!(r#"<bpmn:userTask id="T{i}" agata:assignee="{text}"/>"#)
        })
        .collect();
    tasks.join("\n")
}

/// A process whose elements `body` starts on line 4.
fn document(body: &str) -> CompiledProcess {
    let xml = format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:agata="http://agata.dev/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/>
{body}
</bpmn:process>
</bpmn:definitions>"#
    );
    let mut parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("valid BPMN");
    parsed.processes.remove(0)
}

/// The column of the first character of an assignee.
const SOURCE_COLUMN: u32 = 40;

fn compile(assignees: &[&str], options: &ExprOptions) -> (CompiledExpressions, Vec<Diagnostic>) {
    compile_expressions(&process(assignees), options)
}

fn table(source: &str) -> CompiledExpressions {
    compile(&[source], &ExprOptions::default()).0
}

fn found(source: &str, options: &ExprOptions) -> Vec<(Severity, Code)> {
    let (_, diagnostics) = compile(&[source], options);
    diagnostics.iter().map(|d| (d.severity, d.code)).collect()
}

fn strict() -> ExprOptions {
    ExprOptions {
        strict_expressions: true,
        ..ExprOptions::default()
    }
}

fn clock() -> ManualClock {
    ManualClock::new(at("2026-01-15T12:00:00Z"))
}

/// The evaluations of one command with the default budget.
fn on(clock: &dyn Clock) -> Evaluation<'_> {
    Evaluation::new(clock, &ExprOptions::default())
}

fn at(instant: &str) -> Timestamp {
    instant.parse().expect("a timestamp")
}

fn x(value: impl Into<Value>) -> Context {
    Context::new([("x".into(), value.into())])
}

fn number(digits: &str) -> Value {
    Value::Number(digits.parse().expect("a number"))
}

fn fixture(xml: &[u8]) -> (CompiledProcess, Vec<Diagnostic>) {
    let mut parsed = parse_bpmn(xml, &ParseOptions::default()).expect("valid BPMN");
    (parsed.processes.remove(0), parsed.warnings)
}

#[test]
fn the_conditions_of_the_camunda_7_fixture_work() {
    let (process, _) = fixture(include_bytes!(
        "../../agata-model/tests/fixtures/camunda7/order-m1a.bpmn"
    ));
    let (table, diagnostics) = compile_expressions(&process, &strict());
    assert_eq!(diagnostics, []);
    let index = process
        .expressions
        .iter()
        .position(|e| e.source == "${amount < 1000}")
        .expect("the condition");
    let id = ExprId(u32::try_from(index).unwrap());
    let holds = |amount: i64| {
        let variables = Context::new([("amount".into(), amount.into())]);
        table
            .condition(id, &variables, &mut on(&clock()))
            .unwrap()
            .holds
    };
    assert!(holds(999));
    assert!(!holds(1000));
}

/// As `camunda:expression` it is no expression in Agata but the topic of an
/// external task (ADR-0025), which the parser reports.
#[test]
fn the_bean_call_of_the_camunda_7_fixture_is_reported() {
    let (process, warnings) = fixture(include_bytes!(
        "../../agata-model/tests/fixtures/camunda7/java-delegates.bpmn"
    ));
    let warning = warnings
        .iter()
        .find(|d| d.message.contains("${payments.charge(order)}"))
        .expect("a warning");
    assert_eq!(warning.code, Code::JavaDelegateAsExternalTask);
    assert_eq!(warning.element_id.as_deref(), Some("Task_Expression"));
    assert_eq!((warning.line, warning.column), (Some(15), Some(62)));
    assert!(
        process
            .expressions
            .iter()
            .all(|e| e.dialect != Dialect::Juel)
    );
}

#[test]
fn a_construct_without_a_translation_is_reported_where_it_is() {
    let source = "${payments.charge(order)}";
    for (options, severity) in [
        (ExprOptions::default(), Severity::Warning),
        (strict(), Severity::Error),
    ] {
        let (table, diagnostics) = compile(&["alice", source], &options);
        let [d] = &diagnostics[..] else {
            panic!("{diagnostics:?}");
        };
        assert_eq!((d.severity, d.code), (severity, Code::JuelUntranslatable));
        assert_eq!(d.element_id.as_deref(), Some("T1"));
        assert_eq!((d.line, d.column), (Some(5), Some(SOURCE_COLUMN + 11)));
        assert!(d.message.contains("charge"), "{}", d.message);
        assert!(matches!(
            table.get(ExprId(1)),
            Some(CompiledExpression::NotTranslated)
        ));
    }
}

/// Camunda 7 parses every expression at deployment, so no working model has
/// such a mistake (ADR-0054).
#[test]
fn a_syntax_error_is_always_an_error() {
    let expected = [(Severity::Error, Code::JuelSyntax)];
    for source in ["${a +}", "${", "${a} #{b}"] {
        assert_eq!(found(source, &ExprOptions::default()), expected, "{source}");
        assert!(matches!(
            table(source).get(FIRST),
            Some(CompiledExpression::Failed)
        ));
    }
}

#[test]
fn an_expression_over_a_limit_is_a_feel_limit() {
    let deep = format!("${{{}a{}}}", "(".repeat(100), ")".repeat(100));
    let expected = [(Severity::Error, Code::FeelLimit)];
    assert_eq!(found(&deep, &ExprOptions::default()), expected);
}

#[test]
fn values_in_text_give_a_warning_even_with_strict_expressions() {
    let expected = [(Severity::Warning, Code::JuelTextFormat)];
    for options in [ExprOptions::default(), strict()] {
        assert_eq!(found("order-${id}", &options), expected);
        assert_eq!(found("${id}", &options), []);
        assert_eq!(found(r"a \${id}", &options), []);
    }
    let (_, diagnostics) = compile(&["order-${id}"], &strict());
    assert_eq!(diagnostics[0].column, Some(SOURCE_COLUMN));
    let result = table("order-${x}").identifier(FIRST, &x(7), &mut on(&clock()));
    assert_eq!(result.unwrap().value, "order-7");
}

#[test]
fn the_feel_text_of_a_translation_is_kept() {
    let table = table("${x == null || !y}");
    let Some(CompiledExpression::Juel { feel, .. }) = table.get(FIRST) else {
        panic!("{table:?}");
    };
    assert_eq!(feel, "x = null or not(y)");
}

/// In FEEL, `typo != "x"` would be true (ADR-0039).
#[test]
fn an_unknown_variable_is_an_error_in_every_target() {
    let table = table("${typo != 'x'}");
    let (variables, clock) = (x(1), clock());
    let errors = [
        table
            .condition(FIRST, &variables, &mut on(&clock))
            .unwrap_err(),
        table.value(FIRST, &variables, &mut on(&clock)).unwrap_err(),
        table
            .identifier(FIRST, &variables, &mut on(&clock))
            .unwrap_err(),
        table
            .identifier_list(&[FIRST], &variables, &mut on(&clock))
            .unwrap_err(),
        table
            .priority(FIRST, &variables, &mut on(&clock))
            .unwrap_err(),
        table
            .timestamp(FIRST, &variables, &mut on(&clock))
            .unwrap_err(),
    ];
    for error in errors {
        let ExprError::UnknownVariable(warning) = &error else {
            panic!("{error:?}");
        };
        assert_eq!(warning.kind, WarningKind::UnknownVariable);
        assert_eq!(error.warnings().len(), 1);
        assert!(!error.to_string().contains("typo"), "{error}");
    }
}

#[test]
fn null_and_failed_operations_follow_camunda_7() {
    let run = |source, value| table(source).condition(FIRST, &x(value), &mut on(&clock()));
    assert!(run("${x + 1 == 1}", Value::Null).unwrap().holds);
    assert!(run("${!(x > 5)}", Value::Null).unwrap().holds);
    assert!(matches!(
        run("${x > 1}", Value::from("5")),
        Err(ExprError::Failed(w)) if w.kind == WarningKind::TypeMismatch
    ));
    // A whole condition is as strict as in FEEL.
    for value in [Value::Null, Value::from("true")] {
        assert!(matches!(
            run("${x}", value),
            Err(ExprError::WrongType { .. })
        ));
    }
}

#[test]
fn an_exceeded_limit_of_the_evaluation_is_a_limit() {
    let mut options = ExprOptions::default();
    options.limits.max_steps = 1;
    let (table, _) = compile(&["${x == 1 && x == 2}"], &options);
    assert!(matches!(
        table.condition(FIRST, &x(1), &mut on(&clock())),
        Err(ExprError::Limit(LimitExceeded::Steps))
    ));
}

/// ADR-0059.
#[test]
fn juel_takes_from_the_budget() {
    let table = table("${1 == 1}");
    let clock = clock();
    let mut evaluation = on(&clock);
    let before = evaluation.budget.left();
    assert!(table.condition(FIRST, &x(1), &mut evaluation).is_ok());
    assert!(evaluation.budget.left() < before);
    evaluation.budget = StepBudget::new(0);
    assert!(matches!(
        table.condition(FIRST, &x(1), &mut evaluation),
        Err(ExprError::Limit(LimitExceeded::Budget))
    ));
}

#[test]
fn a_mapping_takes_any_value() {
    let value = |v| {
        table("${x}")
            .value(FIRST, &x(v), &mut on(&clock()))
            .unwrap()
            .value
    };
    for expected in [Value::Null, number("5.0"), Value::from("a")] {
        assert_eq!(value(expected.clone()), expected);
    }
}

/// Camunda 7 would write the double 5.0 as `5.0` and Agata as `5`. An error
/// cannot go unnoticed, so `${price}` needs no `juel-text-format`.
#[test]
fn a_number_never_becomes_an_identifier() {
    let table = table("${x}");
    for value in [number("5.0"), number("5"), Value::Null] {
        assert!(matches!(
            table.identifier(FIRST, &x(value.clone()), &mut on(&clock())),
            Err(ExprError::WrongType { .. })
        ));
        assert!(matches!(
            table.identifier_list(&[FIRST], &x(value), &mut on(&clock())),
            Err(ExprError::WrongType { .. })
        ));
    }
}

#[test]
fn candidates_and_priorities_convert_as_in_feel() {
    let candidates = |value| {
        table("${x}")
            .identifier_list(&[FIRST], &x(value), &mut on(&clock()))
            .unwrap()
            .value
    };
    let list = List::new([Value::from("a"), Value::from("b")]);
    assert_eq!(candidates(Value::List(list)), ["a", "b"]);
    assert_eq!(candidates(Value::from("a, b")), ["a", "b"]);
    let priority = |value| table("${x + 1}").priority(FIRST, &x(value), &mut on(&clock()));
    assert_eq!(priority(number("7")).unwrap().value, Some(8));
    assert!(matches!(
        priority(number("7.5")),
        Err(ExprError::InvalidPriority { .. })
    ));
}

/// What Camunda 7 reads as another instant or as a duration from now is an
/// error, except that a text without an offset is in the default zone here and
/// in the zone of the JVM there (ADR-0047).
#[test]
fn dates_name_the_same_instant_or_fail() {
    let options = ExprOptions {
        default_zone: "Europe/Berlin".parse().unwrap(),
        ..ExprOptions::default()
    };
    let (table, _) = compile(&["${x}"], &options);
    let date = |text: &str| table.timestamp(FIRST, &x(text), &mut on(&clock()));
    for (text, instant) in [
        ("2026-07-01T10:00:00+02:00", "2026-07-01T08:00:00Z"),
        ("2026-07-01T10:00:00.5Z", "2026-07-01T10:00:00.5Z"),
        ("2026-07-01T10:00:00", "2026-07-01T08:00:00Z"),
        ("2026-07-01", "2026-06-30T22:00:00Z"),
        ("2026-07-01T10:00", "2026-07-01T08:00:00Z"),
        ("2026-07-01T10:00:00+0300", "2026-07-01T07:00:00Z"),
        ("P2D", "2026-01-17T12:00:00Z"),
        ("PT1H", "2026-01-15T13:00:00Z"),
    ] {
        assert_eq!(date(text).unwrap().value, Some(at(instant)), "{text}");
    }
    for text in [
        "PT",
        "2026-07-01T10",
        "2026-07-01T10:00:00+2",
        "2026-07",
        "2026-W27",
        "2026-182",
        "T10:00:00",
        "Wed Jul 01 10:00:00 CEST 2026",
    ] {
        assert!(
            matches!(date(text), Err(ExprError::InvalidDate { .. })),
            "{text}"
        );
    }
    let now = compile(&["${now()}"], &options).0;
    let now = now
        .timestamp(FIRST, &x(0), &mut on(&clock()))
        .unwrap()
        .value;
    assert_eq!(now, Some(at("2026-01-15T12:00:00Z")));
}

/// NFR-15: sources and translations count, together with FEEL.
#[test]
fn juel_and_its_translation_count_towards_the_total_length() {
    // 8 bytes of JUEL, `a = 1` in FEEL.
    let sources = ["${a==1}", "=a", "${b}", "=b", "carol"];
    let run = |max_total_source| {
        let options = ExprOptions {
            max_total_source,
            ..ExprOptions::default()
        };
        compile(&sources, &options)
    };
    let all = "${a==1}".len() + "a = 1".len() + 1 + "${b}".len() + 1 + 1;
    assert_eq!(run(all).1, []);
    for (max, failing, compiled) in [
        (all - 1, "T3", 3),
        (all - 2, "T2", 2),
        (all - 3, "T2", 2),
        (all - 7, "T1", 1),
        (all - 8, "T0", 0),
        (0, "T0", 0),
    ] {
        let (table, diagnostics) = run(max);
        assert_eq!(diagnostics.len(), 1, "{max}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, Code::FeelLimit);
        assert_eq!(diagnostics[0].element_id.as_deref(), Some(failing));
        assert!(
            diagnostics[0].message.ends_with("the rest are not checked"),
            "{}",
            diagnostics[0].message
        );
        let entry = |i| table.get(ExprId(i)).unwrap();
        for i in 0..4 {
            let skipped = matches!(entry(i), CompiledExpression::Skipped);
            assert_eq!(skipped, i >= compiled, "{max}: {i}");
            let result = table.value(ExprId(i), &Context::new([]), &mut on(&clock()));
            let error = matches!(result, Err(ExprError::Skipped));
            assert_eq!(error, skipped, "{max}: {i}");
        }
        assert!(matches!(entry(4), CompiledExpression::Literal(_)));
    }
    // An expression that has no translation costs its length too.
    let options = ExprOptions {
        max_total_source: 6,
        ..ExprOptions::default()
    };
    let (_, diagnostics) = compile(&["${f()}", "=a"], &options);
    let codes: Vec<_> = diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, [Code::JuelUntranslatable, Code::FeelLimit]);
}

/// NFR-15: a translation that is too long was still made.
#[test]
fn a_rejected_translation_counts_towards_the_total_length() {
    // 10 bytes of JUEL and 20 of the FEEL text, which would be longer.
    let run = |max_total_source| {
        let mut options = ExprOptions {
            max_total_source,
            ..ExprOptions::default()
        };
        options.limits.max_source_len = 20;
        let (table, diagnostics) = compile(&["${empty a}", "=b"], &options);
        assert!(matches!(table.get(FIRST), Some(CompiledExpression::Failed)));
        diagnostics
            .into_iter()
            .map(|d| d.element_id.unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert_eq!(run(31), ["T0"]);
    assert_eq!(run(30), ["T0", "T1"]);
    assert_eq!(run(15), ["T0", "T1"]);
}

/// One element for each kind of element text that can be an expression, with
/// `text` on the lines 5 and 6 or later.
const TEXTS: [(&str, &str); 7] = [
    (
        r#"<camunda:inputOutput><camunda:inputParameter name="v">"#,
        "</camunda:inputParameter></camunda:inputOutput>",
    ),
    (
        r#"<camunda:inputOutput><camunda:outputParameter name="v">"#,
        "</camunda:outputParameter></camunda:inputOutput>",
    ),
    (
        r#"<camunda:inputOutput><camunda:inputParameter name="v"><camunda:list><camunda:value>"#,
        "</camunda:value></camunda:list></camunda:inputParameter></camunda:inputOutput>",
    ),
    (
        r#"<camunda:inputOutput><camunda:inputParameter name="v"><camunda:map><camunda:entry key="k">"#,
        "</camunda:entry></camunda:map></camunda:inputParameter></camunda:inputOutput>",
    ),
    (
        "<camunda:failedJobRetryTimeCycle>",
        "</camunda:failedJobRetryTimeCycle>",
    ),
    ("H", "bpmn:humanPerformer"),
    ("P", "bpmn:potentialOwner"),
];

fn with_text(kind: usize, text: &str) -> CompiledProcess {
    let (open, close) = TEXTS[kind];
    let body = if open.len() > 1 {
        format!("<bpmn:extensionElements>{open}{text}{close}</bpmn:extensionElements>")
    } else {
        format!(
            "<{close}><bpmn:resourceAssignmentExpression><bpmn:formalExpression>{text}</bpmn:formalExpression></bpmn:resourceAssignmentExpression></{close}>"
        )
    };
    let process = document(&format!(
        r#"<bpmn:userTask id="T" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">{body}</bpmn:userTask>"#
    ));
    assert_eq!(process.expressions.len(), 1, "{kind}");
    process
}

/// `parseParamValueProvider` of Camunda 7 trims the text too. Without that, a
/// value between line breaks would be a text.
#[test]
fn an_expression_on_a_line_of_its_own_keeps_its_type() {
    let list = Value::List(List::new([Value::from("a")]));
    let values = [number("5"), list, Value::Boolean(true), Value::Null];
    for kind in 0..TEXTS.len() {
        for text in ["\n  ${x}\n", "\r\n\t<![CDATA[ ${x} ]]>\r\n"] {
            let process = with_text(kind, text);
            let (table, diagnostics) = compile_expressions(&process, &strict());
            assert_eq!(diagnostics, [], "{kind}");
            for value in &values {
                let result = table
                    .value(FIRST, &x(value.clone()), &mut on(&clock()))
                    .unwrap();
                assert_eq!(result.value, *value, "{kind}");
            }
            assert!(matches!(
                table.identifier(FIRST, &x(5), &mut on(&clock())),
                Err(ExprError::WrongType { .. })
            ));
        }
    }
}

#[test]
fn positions_in_element_text_count_the_lines_before_it() {
    for kind in 0..TEXTS.len() {
        let process = with_text(kind, "\n  ${a &amp;&amp;\n   b.f()}\n");
        let (_, diagnostics) = compile_expressions(&process, &ExprOptions::default());
        let [d] = &diagnostics[..] else {
            panic!("{kind}: {diagnostics:?}");
        };
        assert_eq!((d.line, d.column), (Some(6), Some(6)), "{kind}");
        let process = with_text(kind, "\n  ${f()}\n");
        let (_, diagnostics) = compile_expressions(&process, &ExprOptions::default());
        let [d] = &diagnostics[..] else {
            panic!("{kind}: {diagnostics:?}");
        };
        assert_eq!((d.line, d.column), (Some(5), Some(5)), "{kind}");
    }
}

/// DEP-3, #77: a key is compiled and reported like the other expressions.
#[test]
fn an_expression_in_a_map_key_is_compiled_or_reported() {
    let check = |key: &str, options: &ExprOptions| {
        let process = document(&format!(
            "<bpmn:userTask id=\"T\" xmlns:camunda=\"http://camunda.org/schema/1.0/bpmn\"><bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name=\"v\"><camunda:map>\n<camunda:entry key=\"{key}\"/></camunda:map></camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>"
        ));
        assert_eq!(process.expressions.len(), 1, "{key}");
        compile_expressions(&process, options)
    };
    let (table, diagnostics) = check("${x}", &strict());
    assert_eq!(diagnostics, []);
    assert!(matches!(
        table.get(FIRST),
        Some(CompiledExpression::Juel { .. })
    ));

    let (warning, error) = (Severity::Warning, Severity::Error);
    // The first character of the key is in column 21.
    for (key, severity, code, column) in [
        (
            "${a &amp;&amp; b.f()}",
            warning,
            Code::JuelUntranslatable,
            None,
        ),
        ("${f()}", warning, Code::JuelUntranslatable, Some(23)),
        ("k-${x}", warning, Code::JuelTextFormat, Some(21)),
        ("${x", error, Code::JuelSyntax, None),
        ("=(", error, Code::FeelSyntax, Some(23)),
    ] {
        let (_, diagnostics) = check(key, &ExprOptions::default());
        let [d] = &diagnostics[..] else {
            panic!("{key}: {diagnostics:?}");
        };
        assert_eq!((d.severity, d.code), (severity, code), "{key}");
        assert_eq!(d.element_id.as_deref(), Some("T"));
        assert_eq!(d.line, Some(5), "{key}");
        assert!(d.column >= Some(21), "{key}: {d:?}");
        if column.is_some() {
            assert_eq!(d.column, column, "{key}");
        }
    }
    let (table, _) = check("${f()}", &ExprOptions::default());
    let entries = [(MapKey::Expr(FIRST), MappingValue::Null)];
    let fails = |table: &CompiledExpressions| {
        let result = table.map_keys(&entries, &x(0), &mut on(&clock()));
        result.unwrap_err().error
    };
    assert!(matches!(fails(&table), ExprError::NotTranslated));
    // The key counts towards the total length.
    let options = ExprOptions {
        max_total_source: 3,
        ..ExprOptions::default()
    };
    let (table, diagnostics) = check("${x}", &options);
    assert_eq!(diagnostics[0].code, Code::FeelLimit);
    assert!(matches!(fails(&table), ExprError::Skipped));
}

/// Camunda 7 trims the text of a parameter, but not an attribute.
#[test]
fn text_around_an_expression_is_trimmed_only_in_elements() {
    let value = |process: &CompiledProcess| {
        let (table, _) = compile_expressions(process, &ExprOptions::default());
        table
            .value(FIRST, &x("7"), &mut on(&clock()))
            .unwrap()
            .value
    };
    let element = with_text(0, "\n Order ${x} \n");
    assert_eq!(value(&element), Value::from("Order 7"));
    let attribute = process(&[" Order ${x} "]);
    assert_eq!(value(&attribute), Value::from(" Order 7 "));
    // Java trims only characters up to the space.
    let no_break = with_text(0, " \u{A0}${x} ");
    assert_eq!(value(&no_break), Value::from("\u{A0}7"));
}

/// Warnings never hide an error, and only a dropped error is one.
#[test]
fn errors_are_kept_before_warnings() {
    let run = |sources: &[&str]| {
        let options = ExprOptions {
            max_diagnostics: 2,
            ..ExprOptions::default()
        };
        let (_, diagnostics) = compile(sources, &options);
        diagnostics
            .into_iter()
            .map(|d| (d.severity, d.element_id.unwrap_or_default()))
            .collect::<Vec<_>>()
    };
    let (warning, error) = (Severity::Warning, Severity::Error);
    let entry = |severity, id: &str| (severity, id.to_owned());
    assert_eq!(
        run(&["${f()}", "${f()}", "${f()}", "=("]),
        [entry(warning, "T0"), entry(error, "T3"), entry(warning, "")]
    );
    assert_eq!(
        run(&["${f()}", "=(", "=(", "=("]),
        [entry(error, "T1"), entry(error, "T2"), entry(error, "")]
    );
    assert_eq!(
        run(&["${f()}", "=("]),
        [entry(warning, "T0"), entry(error, "T1")]
    );
}

/// NFR-15: input in a message is cut and cannot steer a terminal.
#[test]
fn hostile_juel_is_cut_and_escaped() {
    let source = format!("${{{}\u{202E}()}}", "a".repeat(500));
    for source in [source.as_str(), "${a.\u{202E}b()}", "${'\u{202E}' + a}"] {
        for d in compile(&[source], &ExprOptions::default()).1 {
            assert!(!d.message.contains('\u{202E}'), "{}", d.message);
            assert!(d.message.chars().count() < 250, "{}", d.message);
        }
    }
}

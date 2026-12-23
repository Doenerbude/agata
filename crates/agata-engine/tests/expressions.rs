//! Compiling the expression table of a parsed process (ENG-12, DEP-3,
//! NFR-15; ADR-0036).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use agata_engine::Clock;
use agata_engine::clock::ManualClock;
use agata_engine::expr::{
    CompiledExpression, CompiledExpressions, Condition, Evaluation, ExprError, ExprOptions,
    compile_expressions, compile_processes,
};
use agata_engine::variable::VariableValue;
use agata_feel::{
    Context, DefaultZone, EvalContext, LimitExceeded, Limits, List, Names, Now, StepBudget, Value,
    WarningKind,
};
use agata_model::diagnostics::quote;
use agata_model::expr::ExprId;
use agata_model::model::CompiledProcess;
use agata_model::{Code, Diagnostic, ParseOptions, Severity, parse_bpmn};
use jiff::{SignedDuration, Timestamp};

/// A process `P` with `tasks` between a start and an end event, one per line
/// from line 4 on.
fn process(tasks: &str) -> CompiledProcess {
    let xml = format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:agata="http://agata.dev/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/>
{tasks}
</bpmn:process>
</bpmn:definitions>"#
    );
    let mut parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("valid BPMN");
    parsed.processes.remove(0)
}

fn task(id: &str, assignee: &str) -> String {
    format!(r#"<bpmn:userTask id="{id}" agata:assignee="{assignee}"/>"#)
}

fn errors(tasks: &str) -> Vec<Diagnostic> {
    compile_expressions(&process(tasks), &ExprOptions::default()).1
}

fn only_error(assignee: &str) -> Diagnostic {
    let mut found = errors(&task("T", assignee));
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
}

/// The column of the first character of the value in `task("T", …)`, after
/// the `=`.
const SOURCE_COLUMN: u32 = 40;

#[test]
fn each_kind_of_mistake_has_its_code() {
    for (assignee, code) in [
        ("=1 +", Code::FeelSyntax),
        ("=nope(1)", Code::FeelUnknownFunction),
        ("=not(1, 2)", Code::FeelWrongArguments),
        ("=date(a: 1)", Code::FeelWrongArguments),
        ("=function(a) a", Code::FeelUnsupported),
    ] {
        assert_eq!(only_error(assignee).code, code, "{assignee}");
    }
    let deep = format!("={}1", "-".repeat(100));
    assert_eq!(only_error(&deep).code, Code::FeelLimit);
}

/// The position counts the leading `=`.
#[test]
fn error_has_element_id_line_and_column() {
    let d = only_error("=a + )");
    assert_eq!(d.severity, Severity::Error);
    assert_eq!(d.element_id.as_deref(), Some("T"));
    assert_eq!(d.line, Some(4));
    assert_eq!(d.column, Some(SOURCE_COLUMN + 4));
}

#[test]
fn condition_errors_name_the_flow_and_count_lines() {
    let found = errors(
        r#"<bpmn:task id="T"/>
<bpmn:endEvent id="E"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>
<bpmn:sequenceFlow id="C" sourceRef="T" targetRef="E">
<bpmn:conditionExpression>=a and
  b and )</bpmn:conditionExpression>
</bpmn:sequenceFlow>"#,
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].element_id.as_deref(), Some("C"));
    assert_eq!((found[0].line, found[0].column), (Some(9), Some(9)));
}

/// The parsed source is shorter than the document text, so the column is
/// too small by the length of the escapes (ADR-0023).
#[test]
fn column_after_an_xml_escape_is_approximate() {
    let d = only_error("=a &gt; )");
    assert_eq!(d.line, Some(4));
    assert_eq!(d.column, Some(SOURCE_COLUMN + 4));
}

#[test]
fn columns_count_utf16_units() {
    let d = only_error("=&quot;😀&quot; + )");
    let plain = only_error("=&quot;ab&quot; + )");
    assert_eq!(d.column, plain.column);
}

#[test]
fn all_errors_are_reported_together() {
    let found = errors(&[task("A", "=1 +"), task("B", "=ok"), task("C", "=nope()")].join("\n"));
    let ids: Vec<_> = found.iter().map(|d| d.element_id.as_deref()).collect();
    assert_eq!(ids, [Some("A"), Some("C")]);
}

#[test]
fn number_of_diagnostics_is_limited() {
    let tasks: Vec<_> = (0..5).map(|i| task(&format!("T{i}"), "=(")).collect();
    let options = ExprOptions {
        max_diagnostics: 3,
        ..ExprOptions::default()
    };
    let (table, found) = compile_expressions(&process(&tasks.join("\n")), &options);
    assert_eq!(table.len(), 5);
    let codes: Vec<_> = found.iter().map(|d| d.code).collect();
    assert_eq!(
        codes,
        [
            Code::FeelSyntax,
            Code::FeelSyntax,
            Code::FeelSyntax,
            Code::TooManyDiagnostics
        ]
    );
}

/// The parser lists the expressions of elements before those of flows, so
/// the report has to sort them.
#[test]
fn errors_are_reported_in_document_order() {
    let tasks = [
        r#"<bpmn:sequenceFlow id="C" sourceRef="T" targetRef="E">"#,
        r#"<bpmn:conditionExpression>=(</bpmn:conditionExpression>"#,
        "</bpmn:sequenceFlow>",
        &task("T", "=("),
        r#"<bpmn:endEvent id="E"/>"#,
        r#"<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#,
    ]
    .join("\n");
    let ids = |max_diagnostics| {
        let options = ExprOptions {
            max_diagnostics,
            ..ExprOptions::default()
        };
        compile_expressions(&process(&tasks), &options)
            .1
            .into_iter()
            .map(|d| d.element_id)
            .collect::<Vec<_>>()
    };
    let (flow, task) = (Some("C".to_owned()), Some("T".to_owned()));
    assert_eq!(ids(200), [flow.clone(), task]);
    assert_eq!(ids(1), [flow, None]);
}

/// NFR-15: the FEEL source of one process has a limit.
#[test]
fn total_source_of_a_process_is_limited() {
    let p = process(
        &[
            task("A", "=aaaa"),
            task("B", "=bbbb"),
            task("C", "=cccc"),
            task("D", "=("),
            task("L", "a literal"),
        ]
        .join("\n"),
    );
    let options = ExprOptions {
        max_total_source: 8,
        ..ExprOptions::default()
    };
    let (table, found) = compile_expressions(&p, &options);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code, Code::FeelLimit);
    assert_eq!(found[0].element_id.as_deref(), Some("C"));
    let entry = |i| table.get(agata_model::expr::ExprId(i));
    assert!(matches!(entry(1), Some(CompiledExpression::Feel(_))));
    assert!(matches!(entry(2), Some(CompiledExpression::Skipped)));
    assert!(matches!(entry(3), Some(CompiledExpression::Skipped)));
    assert!(matches!(entry(4), Some(CompiledExpression::Literal(_))));
}

/// ADR-0046: the processes of one document share the limits.
#[test]
fn processes_share_the_limits() {
    let xml = format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:agata="http://agata.dev/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>{}</bpmn:process>
<bpmn:process id="Q" isExecutable="true"><bpmn:startEvent id="R"/>{}</bpmn:process>
</bpmn:definitions>"#,
        task("A", "=(") + &task("B", "=("),
        task("C", "=(") + &task("D", "=ok"),
    );
    let processes = parse_bpmn(xml.as_bytes(), &ParseOptions::default())
        .expect("valid BPMN")
        .processes;
    let found = |options: &ExprOptions| {
        let (tables, found) = compile_processes(&processes, options);
        assert_eq!(tables.len(), 2);
        assert_eq!((tables[0].len(), tables[1].len()), (2, 2));
        found
            .into_iter()
            .map(|d| (d.code, d.element_id.unwrap_or_default()))
            .collect::<Vec<_>>()
    };
    let syntax = |id: &str| (Code::FeelSyntax, id.to_owned());
    let mut options = ExprOptions::default();
    assert_eq!(found(&options), [syntax("A"), syntax("B"), syntax("C")]);
    options.max_total_source = 2;
    assert_eq!(
        found(&options),
        [syntax("A"), syntax("B"), (Code::FeelLimit, "C".to_owned())]
    );
    options.max_total_source = 100;
    options.max_diagnostics = 1;
    assert_eq!(
        found(&options),
        [syntax("A"), (Code::TooManyDiagnostics, String::new())]
    );
}

/// NFR-15: input in a message is cut and cannot steer a terminal.
#[test]
fn hostile_input_is_cut_and_escaped() {
    let d = only_error(&format!("=x\u{200D}{}()", "a".repeat(500)));
    assert_eq!(d.code, Code::FeelUnknownFunction);
    assert!(!d.message.contains('\u{200D}'), "{}", d.message);
    assert!(d.message.contains("\\u{200D}"), "{}", d.message);
    assert!(d.message.chars().count() < 150, "{}", d.message);
}

#[test]
fn each_dialect_has_its_entry() {
    let p = process(&[task("A", "alice"), task("B", "${user}"), task("C", "=user")].join("\n"));
    let (table, found) = compile_expressions(&p, &ExprOptions::default());
    assert_eq!(found, []);
    let entries: Vec<_> = (0..3)
        .map(|i| table.get(agata_model::expr::ExprId(i)))
        .collect();
    assert!(matches!(entries[0], Some(CompiledExpression::Literal(s)) if s == "alice"));
    assert!(matches!(entries[1], Some(CompiledExpression::Juel { .. })));
    assert!(matches!(entries[2], Some(CompiledExpression::Feel(_))));
    assert!(table.get(agata_model::expr::ExprId(3)).is_none());
}

#[test]
fn fixture_feel_bpmn_compiles() {
    let xml = include_bytes!("../../agata-model/tests/fixtures/agata/feel.bpmn");
    let parsed = parse_bpmn(xml, &ParseOptions::default()).expect("valid BPMN");
    let p = &parsed.processes[0];
    let (table, found) = compile_expressions(p, &ExprOptions::default());
    assert_eq!(found, []);
    assert_eq!(table.len(), p.expressions.len());
    assert!(!table.is_empty());
}

/// Records the time, see `docs/plans/m2-feel.md`:
/// `cargo test -p agata-engine --release --test expressions -- --nocapture`.
#[test]
fn one_thousand_expressions_compile() {
    let tasks: Vec<_> = (0..1000)
        .map(|i| {
            task(
                &format!("T{i}"),
                "=if amount &gt; 100 and region = &quot;EU&quot; then manager else clerk",
            )
        })
        .collect();
    let p = process(&tasks.join("\n"));
    let start = Instant::now();
    let (table, found) = compile_expressions(&p, &ExprOptions::default());
    println!("compiled 1000 expressions in {:?}", start.elapsed());
    assert_eq!(found, []);
    assert_eq!(table.len(), 1000);
}

/// The compiled table of a process whose only expression is the condition
/// `text` of a flow.
fn condition_table(text: &str, options: &ExprOptions) -> CompiledExpressions {
    let p = process(&format!(
        r#"<bpmn:task id="T"/>
<bpmn:endEvent id="E"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>
<bpmn:sequenceFlow id="C" sourceRef="T" targetRef="E">
<bpmn:conditionExpression>{text}</bpmn:conditionExpression>
</bpmn:sequenceFlow>"#
    ));
    assert_eq!(p.expressions.len(), 1);
    compile_expressions(&p, options).0
}

fn clock_at(instant: &str) -> ManualClock {
    ManualClock::new(instant.parse().expect("a timestamp"))
}

/// The evaluations of one command with the default budget.
fn on(clock: &dyn Clock) -> Evaluation<'_> {
    Evaluation::new(clock, &ExprOptions::default())
}

fn evaluate(text: &str, variables: &Context) -> Result<Condition, ExprError> {
    condition_table(text, &ExprOptions::default()).condition(
        ExprId(0),
        variables,
        &mut on(&clock_at("2026-01-15T12:00:00Z")),
    )
}

fn variables(name: &str, value: Value) -> Context {
    Context::new([(name.into(), value)])
}

#[test]
fn a_condition_accepts_true_and_false() {
    for (amount, holds) in [(1500, true), (10, false)] {
        let result = evaluate("=amount &gt; 1000", &variables("amount", amount.into())).unwrap();
        assert_eq!(result.holds, holds);
        assert!(result.warnings.is_empty());
    }
}

#[test]
fn a_condition_that_is_not_boolean_fails() {
    for (text, found) in [
        ("=null", "null"),
        ("=1", "number"),
        ("=\"true\"", "string"),
        ("=[true]", "list"),
    ] {
        match evaluate(text, &Context::new([])) {
            Err(ExprError::WrongType {
                expected, found: f, ..
            }) => assert_eq!((expected, f), ("boolean", found), "{text}"),
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn a_failed_condition_carries_the_warnings_but_no_values_in_its_message() {
    let error = evaluate(
        "=amount &gt; 1000",
        &variables("amount", Value::from("secret")),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "expected a boolean, but got null");
    assert_eq!(error.warnings().len(), 1);
    assert_eq!(error.warnings()[0].kind, WarningKind::TypeMismatch);
}

/// A missing key is no error, and the warning is the only sign (ADR-0060).
#[test]
fn a_condition_keeps_its_warnings() {
    for (text, holds) in [("={a: 1}.b = 1", false), ("={a: 1}.b != 1", true)] {
        let result = evaluate(text, &Context::new([])).unwrap();
        assert_eq!(result.holds, holds, "{text}");
        assert_eq!(result.warnings[0].kind, WarningKind::UnknownKey);
    }
}

#[test]
fn a_literal_is_not_a_condition() {
    let p = process(&task("T", "true"));
    let (table, _) = compile_expressions(&p, &ExprOptions::default());
    let error = table
        .condition(
            ExprId(0),
            &Context::new([]),
            &mut on(&clock_at("2026-01-15T12:00:00Z")),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        ExprError::WrongType {
            found: "string",
            ..
        }
    ));
}

#[test]
fn an_exceeded_limit_and_untranslated_juel_are_separate_errors() {
    let mut options = ExprOptions::default();
    options.limits.max_steps = 1;
    let clock = clock_at("2026-01-15T12:00:00Z");
    let run = |text: &str, id: u32| {
        condition_table(text, &options).condition(ExprId(id), &Context::new([]), &mut on(&clock))
    };
    assert!(matches!(
        run("=1 = 1", 0),
        Err(ExprError::Limit(LimitExceeded::Steps))
    ));
    assert!(matches!(run("${x()}", 0), Err(ExprError::NotTranslated)));
    assert!(matches!(run("=1 +", 0), Err(ExprError::NotCompiled)));
    assert!(matches!(
        run("=true", 7),
        Err(ExprError::NoSuchExpression(ExprId(7)))
    ));
}

#[test]
fn now_follows_the_clock_and_the_configured_zone() {
    let text = "=today() = date(\"2026-01-16\")";
    let berlin = ExprOptions {
        default_zone: "Europe/Berlin".parse().unwrap(),
        ..ExprOptions::default()
    };
    let clock = clock_at("2026-01-15T22:30:00Z");
    let holds = |options: &ExprOptions| {
        condition_table(text, options)
            .condition(ExprId(0), &Context::new([]), &mut on(&clock))
            .unwrap()
            .holds
    };
    assert!(!holds(&berlin));
    clock.advance(SignedDuration::from_hours(1));
    assert!(holds(&berlin));
    // UTC by default, where it is still the 15th.
    assert!(!holds(&ExprOptions::default()));
}

/// Moves on by one second at every reading.
struct TickingClock(AtomicUsize);

impl Clock for TickingClock {
    fn now(&self) -> Timestamp {
        let reading = self.0.fetch_add(1, Ordering::SeqCst);
        Timestamp::UNIX_EPOCH + SignedDuration::from_secs(reading as i64)
    }
}

#[test]
fn one_evaluation_reads_the_clock_once() {
    let clock = TickingClock(AtomicUsize::new(0));
    let table = condition_table("=now() = now()", &ExprOptions::default());
    let result = table.condition(ExprId(0), &Context::new([]), &mut on(&clock));
    assert!(result.unwrap().holds);
    assert_eq!(clock.0.load(Ordering::SeqCst), 1);
}

#[test]
fn the_extremes_of_the_clock_work_in_every_zone() {
    for zone in ["-14:00", "+14:00", "Pacific/Kiritimati"] {
        let options = ExprOptions {
            default_zone: zone.parse().unwrap(),
            ..ExprOptions::default()
        };
        let table = condition_table("=now() = now()", &options);
        for instant in [Timestamp::MIN, Timestamp::MAX] {
            let result = table.condition(
                ExprId(0),
                &Context::new([]),
                &mut on(&ManualClock::new(instant)),
            );
            assert!(result.unwrap().holds, "{zone} {instant}");
        }
    }
}

/// `if` with `null` takes the `else` branch; the warning says so.
#[test]
fn if_with_a_null_condition_warns() {
    let result = evaluate("=if null then false else true", &Context::new([])).unwrap();
    assert!(result.holds);
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(result.warnings[0].kind, WarningKind::TypeMismatch);
}

/// ADR-0060: whatever the result, and also after more warnings than are kept.
#[test]
fn a_condition_that_reads_an_unknown_variable_fails() {
    let many = format!("=count([{}typo]) &gt; 0", "1 + \"a\", ".repeat(40));
    for text in [
        "=typo",
        "=typo = \"x\"",
        "=typo != \"x\"",
        "=not(typo = true)",
        "=if typo then false else true",
        "=[1, 2][item &gt; typo] = []",
        "=some i in [1] satisfies typo &gt; i",
        "${typo != 'x'}",
        "${!typo}",
        "${typo ? false : true}",
        &many,
    ] {
        let error = evaluate(text, &Context::new([])).unwrap_err();
        let ExprError::UnknownVariable(warning) = &error else {
            panic!("{text}: {error:?}");
        };
        assert!(warning.message.contains("typo"), "{text}");
        assert_eq!(error.warnings(), [(**warning).clone()], "{text}");
        assert!(!error.to_string().contains("typo"), "{text}");
    }
}

#[test]
fn a_condition_that_reads_only_known_names_works() {
    let item = Context::new([("price".into(), 5.into())]);
    let variables = Context::new([
        ("comment".into(), Value::Null),
        ("items".into(), List::new([item.into()]).into()),
    ]);
    for text in [
        "=comment = null",
        "=not(comment = 1) or typo",
        "=if comment = null then true else typo",
        "=items[discount &gt; 0] = []",
        "${comment == null || typo}",
    ] {
        let result = evaluate(text, &variables);
        assert!(result.unwrap().holds, "{text}");
    }
}

/// ADR-0059: every kind of evaluation takes from the same budget.
#[test]
fn the_expressions_of_a_command_share_one_budget() {
    let tasks: Vec<_> = ["=1 = 1", "=1", "=\"a\"", "=\"2026-01-15\"", "lit"]
        .iter()
        .enumerate()
        .map(|(i, text)| task(&format!("T{i}"), &text.replace('"', "&quot;")))
        .collect();
    let (table, found) = compile_expressions(&process(&tasks.join("\n")), &ExprOptions::default());
    assert_eq!(found, []);
    let none = Context::new([]);
    let clock = clock_at("2026-01-15T12:00:00Z");
    let mut evaluation = on(&clock);
    assert_eq!(evaluation.budget.left(), 5_000_000);
    let mut used = |run: &dyn Fn(&mut Evaluation<'_>) -> bool| {
        let before = evaluation.budget.left();
        assert!(run(&mut evaluation));
        before - evaluation.budget.left()
    };
    assert_eq!(used(&|e| table.condition(ExprId(0), &none, e).is_ok()), 4);
    assert_eq!(used(&|e| table.value(ExprId(1), &none, e).is_ok()), 1);
    assert_eq!(used(&|e| table.priority(ExprId(1), &none, e).is_ok()), 1);
    assert_eq!(used(&|e| table.identifier(ExprId(2), &none, e).is_ok()), 1);
    let ids = [ExprId(2), ExprId(4), ExprId(2)];
    assert_eq!(used(&|e| table.identifier_list(&ids, &none, e).is_ok()), 2);
    assert_eq!(used(&|e| table.timestamp(ExprId(3), &none, e).is_ok()), 1);
    // A result that is not accepted is paid too.
    assert_eq!(used(&|e| table.priority(ExprId(2), &none, e).is_err()), 1);

    evaluation.budget = StepBudget::new(6);
    assert!(table.condition(ExprId(0), &none, &mut evaluation).is_ok());
    let error = table.condition(ExprId(0), &none, &mut evaluation);
    assert!(matches!(
        error,
        Err(ExprError::Limit(LimitExceeded::Budget))
    ));
    // Literals take no steps.
    let literal = table.identifier(ExprId(4), &none, &mut evaluation);
    assert_eq!(literal.unwrap().value, "lit");
}

#[test]
fn now_keeps_the_fraction_of_a_second_before_1970() {
    let table = condition_table(
        "=now() = date and time(\"1969-12-31T23:59:59.5Z\")",
        &ExprOptions::default(),
    );
    let clock = clock_at("1969-12-31T23:59:59.5Z");
    let result = table.condition(ExprId(0), &Context::new([]), &mut on(&clock));
    assert!(result.unwrap().holds);
}

/// `agata-feel` cannot depend on `agata-model`, so it has its own copy of the
/// rule for the characters that messages escape. Every character is checked.
#[test]
fn names_in_feel_messages_are_escaped_like_quoted_input() {
    let limits = Limits::default();
    let zone = DefaultZone::default();
    let now = Now::new(0, 0, &zone).unwrap();
    let variables = Context::new([]);
    let cx = EvalContext {
        variables: &variables,
        limits: &limits,
        now: &now,
    };
    let all: Vec<char> = (0..=u32::from(char::MAX))
        .filter_map(char::from_u32)
        .filter(|c| *c != '`')
        .collect();
    for chunk in all.chunks(50) {
        let name: String = chunk.iter().collect();
        let expr = agata_feel::compile(&format!("`{name}`"), &Names::default(), &limits).unwrap();
        let warnings = expr.evaluate(&cx).unwrap().warnings;
        assert_eq!(
            warnings[0].message,
            format!("there is no variable `{}`", quote(&name))
        );
    }
}

/// Mappings (ENG-13) take any value, also `null`, and keep the warnings.
#[test]
fn a_mapping_value_may_be_null_and_keeps_its_warnings() {
    let value = |text: &str| {
        condition_table(text, &ExprOptions::default()).value(
            ExprId(0),
            &variables("n", Value::from(2)),
            &mut on(&clock_at("2026-01-15T12:00:00Z")),
        )
    };
    let result = value("n * 3").expect("a value");
    assert_eq!(result.value, Value::from(6));
    assert!(result.warnings.is_empty());
    let null = value("typo").expect("a value");
    assert_eq!(null.value, Value::Null);
    assert!(!null.warnings.is_empty());
}

#[test]
fn the_value_of_a_literal_is_its_text_and_untranslated_juel_has_none() {
    let p = process(&[task("A", "alice"), task("B", "${user()}")].join("\n"));
    let (table, _) = compile_expressions(&p, &ExprOptions::default());
    let value = |id| {
        table.value(
            ExprId(id),
            &Context::new([]),
            &mut on(&clock_at("2026-01-15T12:00:00Z")),
        )
    };
    assert_eq!(value(0).expect("a value").value, Value::from("alice"));
    assert!(matches!(value(1), Err(ExprError::NotTranslated)));
}

/// A mapping such as `=order` passes on an input that is larger than what an
/// expression may build (ADR-0037).
#[test]
fn a_large_input_can_be_mapped_to_a_variable() {
    let options = ExprOptions::default();
    let large = VariableValue::String("x".repeat(5 * 1024 * 1024).into());
    let order = VariableValue::Object(vec![("note".to_owned(), large)]);
    let input = order.to_value(&options.limits).expect("a value");
    let result = condition_table("order", &options)
        .value(
            ExprId(0),
            &variables("order", input),
            &mut on(&clock_at("2026-01-15T12:00:00Z")),
        )
        .expect("a value");
    assert_eq!(
        VariableValue::from_value(&result.value, &options),
        Ok(order)
    );
}

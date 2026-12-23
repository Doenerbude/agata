//! From JUEL to the result (ENG-21; ADR-0039, ADR-0053). The expected values
//! come from `docs/plans/juel-table.md`.

use agata_feel::juel::{EvalError, Reason, Translation, translate};
use agata_feel::{
    Context, DefaultZone, EvalContext, Limits, Names, Now, Value, WarningKind, compile,
};

fn translated(source: &str) -> Translation {
    translate(source, &Limits::default()).unwrap_or_else(|e| panic!("{source}: {e:?}"))
}

#[track_caller]
fn feel(source: &str, expected: &str) {
    assert_eq!(translated(source).feel, expected, "{source}");
}

fn now() -> Now {
    Now::new(1_700_000_000, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap()
}

/// The value of plain FEEL text.
fn value(source: &str) -> Value {
    let limits = Limits::default();
    let result = compile(source, &Names::default(), &limits)
        .unwrap_or_else(|e| panic!("{source}: {e}"))
        .evaluate(&EvalContext {
            variables: &Context::new([]),
            limits: &limits,
            now: &now(),
        })
        .unwrap();
    assert_eq!(result.warnings, [], "{source}");
    result.value
}

/// Evaluates JUEL with `variables`, written as a FEEL context.
fn run(source: &str, variables: &str) -> Result<Value, EvalError> {
    let Value::Context(variables) = value(variables) else {
        panic!("{variables} is no context");
    };
    let limits = Limits::default();
    let cx = EvalContext {
        variables: &variables,
        limits: &limits,
        now: &now(),
    };
    translated(source).expr.evaluate(&cx).map(|e| e.value)
}

/// One row of the result pairs: the variables, and the FEEL text of the result
/// or `error`.
#[track_caller]
fn pairs(source: &str, rows: &[(&str, &str)]) {
    for (variables, expected) in rows {
        let result = run(source, variables);
        if *expected == "error" {
            assert!(
                matches!(result, Err(EvalError::Failed(_))),
                "{source} with {variables}: {result:?}"
            );
        } else {
            assert_eq!(result, Ok(value(expected)), "{source} with {variables}");
        }
    }
}

// One test per row of the table in ADR-0039.

#[test]
fn row_paths() {
    feel("${a.b.c}", "a.b.c");
    feel("${a['b']}", "get value(a, \"b\")");
    feel(
        "${a['b c'].d['e']}",
        "get value(get value(a, \"b c\").d, \"e\")",
    );
    feel("${(a - b).c}", "(a - b).c");
    feel("${(5).b}", "(5).b");
}

#[test]
fn row_positions() {
    feel("${a[0]}", "a[1]");
    feel("${a.b[2].c}", "a.b[3].c");
}

#[test]
fn row_comparisons() {
    for (juel, word, expected) in [
        ("==", "eq", "="),
        ("!=", "ne", "!="),
        ("<", "lt", "<"),
        ("<=", "le", "<="),
        (">", "gt", ">"),
        (">=", "ge", ">="),
    ] {
        feel(&format!("${{a {juel} 1}}"), &format!("a {expected} 1"));
        feel(&format!("${{a {word} 1}}"), &format!("a {expected} 1"));
    }
    feel("${amount < 1000}", "amount < 1000");
    feel("${a == b == c}", "(a = b) = c");
    feel("${a < b == c > d}", "(a < b) = (c > d)");
}

#[test]
fn row_logic() {
    feel("${a && b || !c}", "a and b or not(c)");
    feel("${a and b or not c}", "a and b or not(c)");
    feel("${a && (b || c)}", "a and (b or c)");
    feel("${amount > 1000 || vip}", "amount > 1000 or vip");
    feel("${!a == b}", "not(a) = b");
}

#[test]
fn row_arithmetic() {
    feel("${a - b * c / d}", "a - b * c / d");
    feel("${a div 2}", "a / 2");
    feel("${(a - b) * -c}", "(a - b) * -c");
    feel("${a - (b - c)}", "a - (b - c)");
    feel("${-(-a)}", "--a");
}

#[test]
fn row_addition() {
    feel("${a + 1}", "a + 1");
    feel("${a + b * c}", "a + b * c");
    feel("${1 + a + b}", "1 + a + b");
}

#[test]
fn row_choice() {
    feel("${c ? x : y}", "if c then x else y");
    feel(
        "${a ? 1 : b ? 2 : 3}",
        "if a then 1 else if b then 2 else 3",
    );
    feel("${(a ? 1 : 2) * 3}", "(if a then 1 else 2) * 3");
}

#[test]
fn row_empty() {
    feel("${empty x}", "x in [null, \"\", [], {}]");
    feel("${!empty x.y}", "not(x.y in [null, \"\", [], {}])");
    feel("${empty x == true}", "(x in [null, \"\", [], {}]) = true");
}

#[test]
fn row_composite_text() {
    feel("Order ${id}", "string join([\"Order \", string(id)])");
    feel("#{a}#{b}", "string join([string(a), string(b)])");
    feel(
        "a \"q\" \\ \n\t${x}",
        r#"string join(["a \"q\" \\ \n\t", string(x)])"#,
    );
    for (source, formats) in [
        ("Order ${id}", true),
        ("${a}${b}", true),
        (" ${a}", true),
        ("${a}", false),
        ("text", false),
        (r"\${a}", false),
    ] {
        assert_eq!(translated(source).formats_text, formats, "{source}");
    }
}

#[test]
fn row_escaped_marker() {
    feel(r"\${a}", r#""${a}""#);
    feel(r"\#{a} ${b}", r##"string join(["#{a} ", string(b)])"##);
    feel("", "\"\"");
}

#[test]
fn row_now() {
    feel("${now()}", "now()");
}

/// Strings and names keep their value, whatever they contain.
#[test]
fn text_is_escaped_for_feel() {
    feel(r#"${'a"b\\n'}"#, r#""a\"b\\n""#);
    feel("${'\u{202E}\u{E0001}'}", r#""\u202E\U0E0001""#);
    for text in [
        "a\\nb",
        "\"",
        "\\",
        "\\u0041",
        "\u{202E}x\u{E0001}",
        "\r\n\t\0",
        "é😀`",
    ] {
        let source = format!("{} ${{'x'}}", text.replace("${", ""));
        assert_eq!(run(&source, "{}"), Ok(format!("{text} x").as_str().into()));
    }
    // A letter in Java, but no part of a FEEL name.
    feel("${ª.µ}", "`ª`.`µ`");
}

#[test]
fn what_is_not_translated() {
    for (source, reason, span) in [
        ("${payments.charge(order)}", Reason::MethodCall, 11..17),
        ("${execution.id}", Reason::EngineObject, 2..11),
        ("${dateTime()}", Reason::Function, 2..10),
        ("${a % 2}", Reason::Remainder, 4..5),
        ("é ${list[i]}", Reason::ComputedIndex, 10..11),
        ("${a.in}", Reason::Name, 4..6),
        ("${a$b}", Reason::Name, 2..5),
        // Letters that nobody sees.
        ("${ok\u{3164}}", Reason::Name, 2..7),
        ("${a.ok\u{115F}}", Reason::Name, 4..9),
        ("${a + b}", Reason::Addition, 4..5),
        ("${1e999}", Reason::Number, 2..7),
        ("${a = 1}", Reason::Syntax, 4..5),
    ] {
        let e = translate(source, &Limits::default()).unwrap_err();
        assert_eq!((e.reason, e.span), (reason, span), "{source}");
    }
}

// The result pairs.

#[test]
fn pairs_of_comparisons() {
    pairs(
        "${a == 5}",
        &[
            ("{a: 5}", "true"),
            ("{a: 5.0}", "true"),
            ("{a: \"5\"}", "error"),
            ("{a: \"x\"}", "error"),
            ("{a: true}", "error"),
            ("{a: @\"2026-07-01\"}", "error"),
            ("{a: [5]}", "error"),
            ("{a: null}", "false"),
        ],
    );
    pairs("${a == 0}", &[("{a: \"\"}", "error")]);
    pairs(
        "${a != 5}",
        &[("{a: null}", "true"), ("{a: \"5\"}", "error")],
    );
    pairs(
        "${a == true}",
        &[
            ("{a: \"true\"}", "error"),
            ("{a: \"yes\"}", "error"),
            ("{a: null}", "false"),
        ],
    );
    let nulls = "{a: null, b: null}";
    pairs("${a == b}", &[(nulls, "true")]);
    for op in ["<", ">", "<=", ">="] {
        let source = format!("${{a {op} 1}}");
        pairs(&source, &[("{a: null}", "false"), ("{a: \"5\"}", "error")]);
        let equal = if op.len() == 2 { "true" } else { "false" };
        pairs(&format!("${{a {op} b}}"), &[(nulls, equal)]);
    }
    pairs(
        "${a < b}",
        &[
            ("{a: null, b: \"x\"}", "false"),
            ("{a: null, b: true}", "false"),
            ("{a: [1], b: null}", "false"),
            ("{a: null, b: now()}", "false"),
            ("{a: \"5\", b: \"10\"}", "false"),
        ],
    );
    pairs("${(a > 1) == false}", &[("{a: null}", "true")]);
    for source in ["${typo}", "${typo != 'x'}", "${a || typo}"] {
        let result = run(source, "{a: false}");
        let Err(EvalError::Failed(why)) = result else {
            panic!("{source}: {result:?}");
        };
        assert_eq!(why.kind, WarningKind::UnknownVariable, "{source}");
    }
}

#[test]
fn pairs_of_logic() {
    pairs(
        "${!a}",
        &[
            ("{a: null}", "true"),
            ("{a: \"\"}", "error"),
            ("{a: \"true\"}", "error"),
            ("{a: 5}", "error"),
            ("{a: now()}", "error"),
            ("{a: []}", "error"),
        ],
    );
    pairs("${!(a > 5)}", &[("{a: null}", "true")]);
    pairs(
        "${a && b}",
        &[
            ("{a: null, b: true}", "false"),
            ("{a: null}", "false"),
            ("{a: \"true\", b: false}", "false"),
            ("{a: \"true\", b: true}", "error"),
        ],
    );
    pairs(
        "${a || b}",
        &[
            ("{a: null, b: true}", "true"),
            ("{a: null, b: false}", "false"),
            ("{a: \"true\", b: false}", "error"),
            ("{a: true}", "true"),
        ],
    );
    let vip = "{amount: null, vip: true}";
    pairs("${amount > 1000 || vip}", &[(vip, "true")]);
    pairs("${!a == b}", &[("{a: null, b: true}", "true")]);
    pairs(
        "${a ? 'x' : 'y'}",
        &[
            ("{a: null}", "\"y\""),
            ("{a: \"\"}", "error"),
            ("{a: \"true\"}", "error"),
        ],
    );
}

#[test]
fn pairs_of_arithmetic() {
    let null = "{a: null, b: null}";
    for (expression, expected) in [
        ("a + 1", "1"),
        ("a - 1", "-1"),
        ("a * 1", "0"),
        ("a / 1", "0"),
        ("a + 1.5", "1.5"),
        ("a - 1.5", "-1.5"),
        ("a * 1.5", "0"),
        ("a / 1.5", "0"),
        ("a - b", "0"),
        ("a * b", "0"),
        ("a / b", "0"),
        ("-a", "0"),
        ("1 / a", "error"),
        ("0 / a", "error"),
        ("a / 0", "error"),
        ("a + 1 == 1", "true"),
        ("a - b != 0", "false"),
        ("0.1 + 0.2 == 0.3", "true"),
        ("a * -1.5 == 0", "true"),
    ] {
        pairs(&format!("${{{expression}}}"), &[(null, expected)]);
    }
    // `a + b` alone is not translated; as a calculation it is.
    pairs("${(a * 1) + (b * 1)}", &[(null, "0")]);
    pairs(
        "${a + 1}",
        &[
            ("{a: \"5\"}", "error"),
            ("{a: \"\"}", "error"),
            ("{a: now()}", "error"),
            ("{a: [1]}", "error"),
            ("{a: true}", "error"),
        ],
    );
    pairs("${a - b}", &[("{a: null, b: now()}", "error")]);
    pairs("${a / 2}", &[("{a: 5}", "2.5")]);
    pairs("${a / 0 > 1}", &[("{a: 5}", "error")]);
    pairs("${a / 0 != 1}", &[("{a: 5}", "error")]);
    pairs("Order ${a + 1}", &[(null, "\"Order 1\"")]);
    pairs("${a * 1.1 > 110}", &[("{a: 100}", "false")]);
    pairs("${a / 3 * 3 == a}", &[("{a: 1}", "false")]);
}

#[test]
fn pairs_of_empty() {
    for (a, expected) in [
        ("null", "true"),
        ("\"\"", "true"),
        ("[]", "true"),
        ("{}", "true"),
        ("0", "false"),
        ("5.0", "false"),
        ("true", "false"),
        ("false", "false"),
        ("\"5\"", "false"),
        ("now()", "false"),
        ("[null]", "false"),
        ("{b: null}", "false"),
    ] {
        pairs("${empty a}", &[(&format!("{{a: {a}}}"), expected)]);
    }
    pairs("${empty (a + 1)}", &[("{a: null}", "false")]);
}

#[test]
fn pairs_of_dates() {
    // `now()` is 2023-11-14T22:13:20Z.
    let at = |due: &str| format!("{{due: @\"{due}\", other: @\"2023-11-14T23:13:20+01:00\"}}");
    pairs(
        "${due < now()}",
        &[
            (&at("2023-11-14T23:13:19+01:00"), "true"),
            (&at("2023-11-14T22:13:21Z"), "false"),
            (&at("2023-11-14T22:13:19"), "error"),
        ],
    );
    pairs("${due == other}", &[(&at("2023-11-14T22:13:20Z"), "true")]);
    for expression in [
        "due < '2026-07-01'",
        "due == '2026-07-01'",
        "due > 5",
        "due + 1",
        "due.year",
        "due.month",
        "due.day",
    ] {
        let source = format!("${{{expression}}}");
        pairs(&source, &[(&at("2026-07-01T10:00:00Z"), "error")]);
    }
}

#[test]
fn pairs_of_paths_and_positions() {
    for source in ["${a.b}", "${a['b']}"] {
        pairs(
            source,
            &[
                ("{a: null}", "null"),
                ("{a: {}}", "null"),
                ("{a: {b: 1}}", "1"),
                ("{a: 5}", "error"),
                ("{a: \"x\"}", "error"),
                ("{a: [{b: 1}]}", "error"),
            ],
        );
    }
    pairs(
        "${a[0]}",
        &[
            ("{a: null}", "null"),
            ("{a: [7, 8]}", "7"),
            ("{a: []}", "null"),
            ("{a: {b: 1}}", "error"),
        ],
    );
}

#[test]
fn pairs_of_text() {
    for (a, expected) in [
        ("\"x\"", "x"),
        ("true", "true"),
        ("null", ""),
        ("5", "5"),
        ("5.0", "5"),
        ("4 / 2", "2"),
        ("50000000000", "50000000000"),
        ("@\"2026-07-01T10:00:00Z\"", "2026-07-01T10:00:00Z"),
    ] {
        let expected = format!("\"Order {expected}\"");
        pairs("Order ${a}", &[(&format!("{{a: {a}}}"), &expected)]);
    }
    let lists = r#"{a: ["a", "b"]}"#;
    pairs("Order ${a}", &[(lists, r#""Order [\"a\", \"b\"]""#)]);
}

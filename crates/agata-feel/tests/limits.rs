//! Hostile expressions (NFR-15, ADR-0037). Everything runs on a 2 MiB
//! stack, the size of a Tokio worker thread.

use agata_feel::{
    CompileErrorKind, Context, DefaultZone, EvalContext, Expr, LimitExceeded, Limits, List, Names,
    Now, Time, Value, WarningKind, compile, compile_within,
};

/// A fixed time: the start of 1970 UTC.
fn epoch() -> Now {
    Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap()
}

fn on_small_stack(test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(test)
        .unwrap()
        .join()
        .unwrap();
}

fn build(source: &str) -> Expr {
    compile(source, &Names::default(), &Limits::default()).unwrap()
}

fn evaluate(expr: &Expr, variables: &Context) -> Result<Value, LimitExceeded> {
    let limits = Limits::default();
    expr.evaluate(&EvalContext {
        variables,
        limits: &limits,
        now: &epoch(),
    })
    .map(|e| e.value)
}

#[test]
fn deep_nesting_is_a_compile_error() {
    on_small_stack(|| {
        for unit in [
            "(",
            "[",
            "-",
            "{a:",
            "not(",
            "not(negand:",
            "date(from:",
            "if ",
            "]",
            "1 in (",
            "(1..",
            "(<",
            "1+(",
            "if a then b else ",
            "a[",
            "a[1][",
        ] {
            let source = unit.repeat(60_000 / unit.len());
            let e = compile(&source, &Names::default(), &Limits::default()).unwrap_err();
            assert_eq!(e.kind, CompileErrorKind::Limit, "{unit}: {e}");
        }
        for part in ["list<", "range<", "context<a:", "function<"] {
            let source = format!("1 instance of {}", part.repeat(5_000));
            let e = compile(&source, &Names::default(), &Limits::default()).unwrap_err();
            assert_eq!(e.kind, CompileErrorKind::Limit, "{part}: {e}");
        }
    });
}

#[test]
fn the_deepest_allowed_nesting_works() {
    on_small_stack(|| {
        for (open, close) in [
            ("(", ")"),
            ("[", "]"),
            ("{a:", "}"),
            ("not(", ")"),
            ("not(negand:", ")"),
            ("date(from:", ")"),
            ("0 + (", ")"),
            ("for x in [1] return ", ""),
            ("for x in ", " return 1"),
            ("some x in [1] satisfies ", ""),
            ("every x in [true] satisfies ", ""),
            ("[1][", "]"),
            ("[1][1 = ", "]"),
            ("[{a: 1}][a = 1][", "].a"),
        ] {
            let deepest = (1..100)
                .take_while(|n| {
                    let source = format!("{}1{}", open.repeat(*n), close.repeat(*n));
                    compile(&source, &Names::default(), &Limits::default())
                        .map(|e| evaluate(&e, &Context::new([])).unwrap())
                        .is_ok()
                })
                .count();
            assert!(deepest >= 30, "{open}: {deepest}");
        }
    });
}

/// `1+1+…` is not nested and must not overflow the stack either.
#[test]
fn long_chains_are_flat() {
    on_small_stack(|| {
        let n = 32_000;
        let sum = build(&vec!["1"; n].join("+"));
        assert_eq!(evaluate(&sum, &Context::new([])), Ok(Value::from(n as i64)));
        for source in [
            format!("a{}", ".b".repeat(n)),
            format!("1{}", "[1]".repeat(20_000)),
            format!("1{}", "[true]".repeat(10_000)),
            format!("{{a: 1}}{}", "[1].a".repeat(12_000)),
            vec!["true"; 6_000].join(" and "),
            vec!["2"; n].join("*"),
        ] {
            evaluate(&build(&source), &Context::new([])).unwrap();
        }
    });
}

#[test]
fn source_length() {
    let source = " ".repeat(64 * 1024) + "1";
    let e = compile(&source, &Names::default(), &Limits::default()).unwrap_err();
    assert_eq!(e.kind, CompileErrorKind::Limit);
}

#[test]
fn doubling_a_string_or_list_stops() {
    let doubling = |item: &str| {
        let mut source = format!("{{v0: {item}");
        for i in 0..60 {
            source += &if item == "[1]" {
                format!(", v{}: [v{i}, v{i}]", i + 1)
            } else {
                format!(", v{}: v{i} + v{i}", i + 1)
            };
        }
        source + "}"
    };
    for item in ["\"xxxxxxxx\"", "[1]"] {
        let result = evaluate(&build(&doubling(item)), &Context::new([]));
        assert!(
            matches!(
                result,
                Err(LimitExceeded::ValueWeight | LimitExceeded::Steps)
            ),
            "{item}: {result:?}"
        );
    }
}

#[test]
fn input_that_is_too_deep_is_rejected_when_used() {
    let mut deep = Value::from(1);
    for _ in 0..129 {
        deep = List::new([deep]).into();
    }
    let variables = Context::new([("deep".into(), deep), ("x".into(), Value::from(1))]);
    assert_eq!(
        evaluate(&build("deep"), &variables),
        Err(LimitExceeded::ValueDepth)
    );
    assert_eq!(evaluate(&build("x"), &variables), Ok(Value::from(1)));
}

/// A large variable alone does not count against the weight limit.
#[test]
fn reading_one_key_of_a_large_input_works() {
    let text = Value::from("x".repeat(10 * 1024 * 1024).as_str());
    let order = Context::new([("id".into(), Value::from(7)), ("blob".into(), text)]);
    let variables = Context::new([("order".into(), order.into())]);
    assert_eq!(evaluate(&build("order.id"), &variables), Ok(Value::from(7)));
    let copy = evaluate(&build("[order]"), &variables);
    assert_eq!(copy, Err(LimitExceeded::ValueWeight));
}

/// Shared values must not make a comparison exponential.
#[test]
fn comparing_shared_values_pays_for_every_part() {
    let mut shared = Value::from(1);
    for _ in 0..60 {
        shared = List::new([shared.clone(), shared]).into();
    }
    let variables = Context::new([("a".into(), shared.clone()), ("b".into(), shared)]);
    assert_eq!(
        evaluate(&build("a = b"), &variables),
        Err(LimitExceeded::Steps)
    );
}

/// The weight limit applies while a list is collected, not only afterwards.
#[test]
fn collecting_a_list_stops_at_the_weight_limit() {
    let mut shared = Value::from("10:00:00Z".parse::<Time>().unwrap());
    let mut contexts = Value::from(Context::new([("k".into(), Value::from(1))]));
    for _ in 0..21 {
        shared = List::new([shared.clone(), shared]).into();
        contexts = List::new([contexts.clone(), contexts]).into();
    }
    let row = Value::from(List::new(vec![Value::from(1); 200_000]));
    let variables = Context::new([
        ("times".into(), shared),
        ("contexts".into(), contexts),
        ("row".into(), row),
    ]);
    // Without the early stop, all of these run out of steps first.
    let many = format!("[{}]", vec!["row.k"; 20].join(","));
    let entries: Vec<_> = (0..20).map(|i| format!("k{i}: row.k")).collect();
    let context = format!("{{{}}}", entries.join(","));
    for source in ["times.timezone", "contexts.k", &many, &context] {
        assert_eq!(
            evaluate(&build(source), &variables),
            Err(LimitExceeded::ValueWeight),
            "{source}"
        );
    }
}

#[test]
fn warnings_are_bounded() {
    let source = format!("[{}]", vec!["x"; 1_000].join(","));
    let limits = Limits::default();
    let variables = Context::new([]);
    let cx = EvalContext {
        variables: &variables,
        limits: &limits,
        now: &epoch(),
    };
    // The first 32, then a marker that says there were more.
    let warnings = build(&source).evaluate(&cx).unwrap().warnings;
    assert_eq!(warnings.len(), 33);
    assert_eq!(warnings[31].kind, WarningKind::UnknownVariable);
    assert_eq!(warnings[32].kind, WarningKind::Truncated);

    let source = format!("[{}]", vec!["x"; 32].join(","));
    let warnings = build(&source).evaluate(&cx).unwrap().warnings;
    assert_eq!(warnings.len(), 32);
    assert_eq!(warnings[31].kind, WarningKind::UnknownVariable);
}

/// Names in messages are escaped and shortened.
#[test]
fn names_in_warnings_are_escaped_and_shortened() {
    let limits = Limits::default();
    let variables = Context::new([]);
    let cx = EvalContext {
        variables: &variables,
        limits: &limits,
        now: &epoch(),
    };
    let warnings = |source: &str| build(source).evaluate(&cx).unwrap().warnings;
    let name = "`a\u{1B}b\nc\u{202E}d`";
    let escaped = "`a\\u{001B}b\\u{000A}c\\u{202E}d`";
    for source in [
        name.to_owned(),
        format!("{{a: 1}}.{name}"),
        format!("1.{name}"),
        format!("date(\"2024-01-01\").{name}"),
    ] {
        let message = warnings(&source).pop().unwrap().message;
        assert!(message.contains(escaped), "{message}");
    }

    let long = "n".repeat(10_000);
    let message = warnings(&long).remove(0).message;
    let shortened = format!("there is no variable `{}…`", "n".repeat(60));
    assert_eq!(message, shortened);

    let source = format!("[{}]", vec![long; 6].join(","));
    let total: usize = warnings(&source).iter().map(|w| w.message.len()).sum();
    assert!(total < 6 * 100, "{total}");
    let source = format!("[{}]", vec!["`\u{1B}`"; 1_000].join(","));
    let total: usize = warnings(&source).iter().map(|w| w.message.len()).sum();
    assert!(total < 33 * 100, "{total}");
}

#[test]
fn names_in_compile_errors_are_escaped_and_shortened() {
    let long = "n".repeat(1_000);
    // An unquoted name may contain a zero width joiner.
    for source in [
        format!("a\u{200D}{long}()"),
        format!("{{\"a\u{200D}{long}\": 1, \"a\u{200D}{long}\": 2}}"),
    ] {
        let e = compile(&source, &Names::default(), &Limits::default()).unwrap_err();
        let start = format!("`a\\u{{200D}}{}…`", "n".repeat(58));
        assert!(e.message.contains(&start), "{}", e.message);
    }
}

#[test]
fn comparing_contexts_counts_towards_the_step_limit() {
    let entries = (0..4).map(|i| (format!("{i}{}", "k".repeat(999)).into(), Value::from(i)));
    let large = Value::from(Context::new(entries));
    let variables = Context::new([("a".into(), large.clone()), ("b".into(), large)]);
    let expr = build("a = b");
    let run = |max_steps| {
        let limits = Limits {
            max_steps,
            ..Limits::default()
        };
        let cx = EvalContext {
            variables: &variables,
            limits: &limits,
            now: &epoch(),
        };
        expr.evaluate(&cx).map(|result| result.value)
    };
    assert_eq!(run(150), Err(LimitExceeded::Steps));
    assert_eq!(run(300), Ok(Value::from(true)));
    assert_eq!(
        evaluate(&build("{x: 1, y: \"a\"} = {y: \"a\", x: 1}"), &variables),
        Ok(Value::from(true))
    );
    assert_eq!(
        evaluate(&build("{x: 1} = {x: 2}"), &variables),
        Ok(Value::from(false))
    );
}

#[test]
fn calls_respect_the_limits() {
    // A string is paid for, byte by byte, before it is read.
    let text = Value::from("1".repeat(2 * 1024 * 1024).as_str());
    let variables = Context::new([("text".into(), text)]);
    for source in ["date(text)", "time(text)", "duration(text)"] {
        assert_eq!(
            evaluate(&build(source), &variables),
            Err(LimitExceeded::Steps),
            "{source}"
        );
    }
    on_small_stack(|| {
        for unit in ["date(", "time(", "duration(", "time(1,2,"] {
            let source = unit.repeat(60_000 / unit.len());
            let e = compile(&source, &Names::default(), &Limits::default()).unwrap_err();
            assert_eq!(e.kind, CompileErrorKind::Limit, "{unit}: {e}");
        }
        let deepest = format!("{}1{}", "date(".repeat(30), ")".repeat(30));
        assert_eq!(
            evaluate(&build(&deepest), &Context::new([])),
            Ok(Value::Null)
        );
    });
}

/// Sources close to the length limit, around the names of arguments.
#[test]
fn long_named_calls_and_runs_of_words_are_errors() {
    use CompileErrorKind::{Syntax, UnknownFunction, WrongArguments};
    on_small_stack(|| {
        let words = "a ".repeat(32_000);
        for (source, kind) in [
            (
                format!("date({}a:1)", "a:1,".repeat(16_000)),
                WrongArguments,
            ),
            (format!("date({words}: 1)"), WrongArguments),
            (format!("date({words})"), Syntax),
            (words.clone(), Syntax),
            (format!("{words}(x)"), UnknownFunction),
        ] {
            assert!(source.len() > 60_000 && source.len() <= 64 * 1024);
            let e = compile(&source, &Names::default(), &Limits::default()).unwrap_err();
            let start: String = source.chars().take(20).collect();
            assert_eq!(e.kind, kind, "{start}: {e}");
            assert!(e.message.len() < 200, "{start}");
        }
    });
}

/// A context with `count` keys that start with the same word.
fn keys_with_one_first_word(count: usize) -> String {
    let entries: Vec<_> = (0..count).map(|i| format!("a b{i}: 1")).collect();
    format!("{{{}}}", entries.join(", "))
}

#[test]
fn names_sharing_a_first_word_have_a_work_limit() {
    let limits = Limits::default();
    let compiled = compile(&keys_with_one_first_word(100), &Names::default(), &limits);
    assert!(compiled.is_ok(), "{compiled:?}");
    let error = compile(&keys_with_one_first_word(4000), &Names::default(), &limits).unwrap_err();
    assert_eq!(error.kind, CompileErrorKind::Limit);
}

#[test]
fn work_limit_counts_the_names_of_the_caller() {
    let names = Names::new((0..100).map(|i| format!("a b{i}")));
    let limits = Limits {
        max_name_work: 10_000,
        ..Limits::default()
    };
    assert!(compile("a b7", &names, &limits).is_ok());
    let source = vec!["a b7"; 100].join(" + ");
    let error = compile(&source, &names, &limits).unwrap_err();
    assert_eq!(error.kind, CompileErrorKind::Limit);
}

/// Several expressions can share a budget, also those with mistakes.
#[test]
fn the_work_for_names_can_be_shared() {
    let names = Names::new(["a b"]);
    let mut left = 10;
    let mut run = |source| {
        let result = compile_within(source, &names, &Limits::default(), &mut left);
        (result.is_ok(), left)
    };
    assert_eq!(run("a b"), (true, 7));
    assert_eq!(run("c"), (true, 7));
    assert_eq!(run("a b +"), (false, 4));
    assert_eq!(run("a b + a b"), (false, 1));
    assert_eq!(run("c"), (true, 1));
}

/// A lookup among 5 keys takes up to 3 halvings and so 4 comparisons.
#[test]
fn comparing_contexts_counts_comparisons_exactly() {
    let entries = (0..5).map(|i| (format!("{i}{}", "k".repeat(999)).into(), Value::from(i)));
    let large = Value::from(Context::new(entries));
    let variables = Context::new([("a".into(), large.clone()), ("b".into(), large)]);
    let run = |max_steps| {
        let limits = Limits {
            max_steps,
            ..Limits::default()
        };
        let cx = EvalContext {
            variables: &variables,
            limits: &limits,
            now: &epoch(),
        };
        build("a = b").evaluate(&cx).map(|result| result.value)
    };
    // Three steps for the expression and one for the contexts. For each key
    // one for the value and one for the search, and 15 for each comparison of
    // 1,000 bytes.
    let needed = 4 + 5 * (1 + 1 + 4 * 15);
    assert_eq!(run(needed - 1), Err(LimitExceeded::Steps));
    assert_eq!(run(needed), Ok(Value::from(true)));
}

/// Every way to find a key costs more in a wide context than in a small one.
#[test]
fn lookups_pay_for_the_size_of_the_context() {
    let context = |entries: i64| {
        Value::from(Context::new(
            (0..entries).map(|i| (format!("k{i}").into(), Value::from(i))),
        ))
    };
    let run = |source: &str, variables: &Context| {
        let limits = Limits {
            max_steps: 5_000,
            ..Limits::default()
        };
        build(source)
            .evaluate(&EvalContext {
                variables,
                limits: &limits,
                now: &epoch(),
            })
            .map(|_| ())
    };
    let many = |lookup: &str| format!("[{}]", vec![lookup; 1_000].join(", "));
    for source in [
        many("c.k1"),
        format!("c[{} = null]", many("k1")),
        format!(
            "c instance of context<{}>",
            (0..1_000)
                .map(|i| format!("k{i}: Any"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ] {
        let of = |entries| run(&source, &Context::new([("c".into(), context(entries))]));
        assert_eq!(of(4), Ok(()), "{}", &source[..30]);
        assert_eq!(of(100_000), Err(LimitExceeded::Steps), "{}", &source[..30]);
    }
    let Value::Context(variables) = context(100_000) else {
        unreachable!()
    };
    let limit = Limits {
        max_steps: 4_000,
        ..Limits::default()
    };
    let result = build(&many("k1")).evaluate(&EvalContext {
        variables: &variables,
        limits: &limit,
        now: &epoch(),
    });
    assert_eq!(result.err(), Some(LimitExceeded::Steps));
}

/// Extreme arguments end in a value or in `null`, in bounded time.
#[test]
fn number_functions_with_extreme_arguments() {
    on_small_stack(|| {
        let huge = "(10 ** 6000)";
        let tiny = "(10 ** -6000)";
        let mut sources = Vec::new();
        for x in [huge, tiny, "-(10 ** 6000)", "-(10 ** -6000)"] {
            for function in ["sqrt", "log", "exp", "floor", "ceiling", "odd", "abs"] {
                sources.push(format!("{function}({x})"));
            }
            for scale in [huge, "-6111", "6176", "-(10 ** 6000)"] {
                sources.push(format!("decimal({x}, {scale})"));
                sources.push(format!("round up({x}, {scale})"));
            }
            sources.push(format!("modulo({x}, 3)"));
            sources.push(format!("modulo(3, {x})"));
            sources.push(format!("2 ** {x}"));
            sources.push(format!("{x} ** 0.5"));
            sources.push(format!("{x} ** {x}"));
        }
        for source in sources {
            let value = evaluate(&build(&source), &Context::new([])).expect(&source);
            assert!(
                matches!(value, Value::Null | Value::Number(_) | Value::Boolean(_)),
                "{source}: {value:?}"
            );
        }
    });
}

fn with_steps(source: &str, max_steps: u64) -> Result<Value, LimitExceeded> {
    let limits = Limits {
        max_steps,
        ..Limits::default()
    };
    build(source)
        .evaluate(&EvalContext {
            variables: &Context::new([]),
            limits: &limits,
            now: &epoch(),
        })
        .map(|e| e.value)
}

#[test]
fn expensive_operations_cost_more_steps() {
    for source in ["exp(1.5)", "log(1.5)", "2 ** 0.5"] {
        assert_eq!(
            with_steps(source, 50),
            Err(LimitExceeded::Steps),
            "{source}"
        );
    }
    for source in ["sqrt(2)", "modulo(7, 3)", "odd(7)", "even(7)"] {
        assert_eq!(with_steps(source, 8), Err(LimitExceeded::Steps), "{source}");
    }
}

/// The steps an expression needs.
fn steps(source: &str) -> u64 {
    (1..1_000)
        .find(|n| with_steps(source, *n) != Err(LimitExceeded::Steps))
        .unwrap()
}

/// Numbers have 34 digits to align and to round, so they cost more than the
/// operators of the logic, and a quotient costs most.
#[test]
fn arithmetic_costs_what_its_digits_need() {
    let of_numbers = ["1 + 7", "1 - 7", "1 * 7"].map(steps);
    assert_eq!(of_numbers, [5; 3]);
    assert_eq!(steps("1 + null"), 4);
    assert!(steps("1 / 7") > steps("1 * 7"));
}

/// What a match settles costs as much as what stays open.
#[test]
fn undecided_elements_before_a_match_cost_steps() {
    let test = |undecided: usize| {
        let range = r#"[@"2026-01-01T10:00:00Z"..@"2026-01-02T10:00:00Z"], "#;
        steps(&format!(
            r#"@"2026-01-01T10:00:00" in [{}@"2026-01-01T10:00:00"]"#,
            range.repeat(undecided)
        ))
    };
    // Three for the range and its ends, two comparisons and two warnings.
    assert_eq!(test(5) - test(4), 7);
}

/// ADR-0037: the limits must leave room for ordinary expressions.
#[test]
fn an_ordinary_condition_works_on_a_long_list() {
    let order = |i: i64| -> Value {
        Context::new(
            [
                ("amount".into(), Value::from(i)),
                ("status".into(), Value::from("open")),
            ]
            .into_iter()
            .chain((0..18).map(|i| (format!("further entry {i}").into(), Value::from(i)))),
        )
        .into()
    };
    let source = r#"count(orders[amount * 1.19 / 2 > 5900 and status = "open"])"#;
    let variables = Context::new([("orders".into(), List::new((0..10_000).map(order)).into())]);
    assert_eq!(evaluate(&build(source), &variables), Ok(Value::from(84)));
}

#[test]
fn pattern_flags_are_paid_by_their_length() {
    for last in ["i", "q"] {
        let flags = "i".repeat(5000) + last;
        for call in [
            format!(r#"matches("", "a", "{flags}")"#),
            format!(r#"replace("", "a", "b", "{flags}")"#),
        ] {
            assert_eq!(with_steps(&call, 4000), Err(LimitExceeded::Steps));
            assert!(with_steps(&call, 10_000).is_ok());
        }
    }
}

/// A whole exponent costs by its size.
#[test]
fn powers_are_charged_by_the_size_of_the_exponent() {
    let large = "1.000000000000000001 ** 9000000000000000000";
    assert_eq!(with_steps(large, 100), Err(LimitExceeded::Steps));
    assert!(with_steps(large, 1000).is_ok());
    assert_eq!(with_steps("2 ** 10", 30), Ok(Value::from(1024)));
    // A negative one also divides.
    assert_eq!(steps("7 ** -1") - steps("7 ** 1"), 11);
    // A fractional power is a logarithm and an exponential.
    assert_eq!(with_steps("2 ** 0.5", 200), Err(LimitExceeded::Steps));
    assert!(with_steps("2 ** 0.5", 210).is_ok());
    // Each bit costs the same.
    assert_eq!(steps("1 ** 3") - steps("1 ** 1"), 6);
}

#[test]
fn reading_a_long_number_pays_for_its_length() {
    let digits = "1".repeat(2_000_000);
    let variables = Context::new([("text".into(), Value::String(digits.into()))]);
    let expr = build(r#"number(text, null, ".")"#);
    assert_eq!(evaluate(&expr, &variables), Err(LimitExceeded::Steps));
}

/// ADR-0037: the loop attack.
#[test]
fn nested_loops_stop_at_the_step_limit() {
    let huge = "1..1000000000";
    for source in [
        "for i in 1..1000000, j in 1..1000000 return 1".to_owned(),
        format!("for i in {huge} return 1"),
        format!("for i in {huge}, j in [] return 1"),
        "for i in 1..1000000, j in 1..0, k in [] return 1".to_owned(),
        format!("some i in {huge} satisfies false"),
        format!("every i in {huge}, j in {huge} satisfies true"),
        format!("for i in {huge} return for j in [] return 1"),
    ] {
        let result = evaluate(&build(&source), &Context::new([]));
        assert!(
            matches!(
                result,
                Err(LimitExceeded::Steps | LimitExceeded::ValueWeight)
            ),
            "{source}: {result:?}"
        );
    }
}

/// ADR-0037: the doubling attack.
#[test]
fn doubling_through_partial_stops() {
    for source in [
        "for i in 1..60 return if i = 1 then [1] else [partial[-1], partial[-1]]",
        "for i in 1..60 return [partial, partial]",
        "for i in 1..60 return [partial[true], partial[true]]",
        "for i in 1..60 return if i = 1 then [1] else {a: partial, b: partial}",
        "for i in 1..1000000 return partial",
    ] {
        let result = evaluate(&build(source), &Context::new([]));
        assert!(
            matches!(
                result,
                Err(LimitExceeded::ValueWeight | LimitExceeded::ValueDepth)
            ),
            "{source}: {result:?}"
        );
    }
}

/// `partial` is not copied for every round: 100,000 rounds that look at it
/// stay far within the limits.
#[test]
fn reading_partial_does_not_copy_it() {
    for source in [
        "for i in 1..100000 return partial = null",
        "for i in 1..10000 return if i = 1 then 1 else partial[-1]",
    ] {
        assert!(evaluate(&build(source), &Context::new([])).is_ok());
    }
}

#[test]
fn a_result_that_grows_too_large_stops_while_it_grows() {
    let source = "for i in 1..1000000000 return \"xxxxxxxxxxxxxxxx\"";
    let result = evaluate(&build(source), &Context::new([]));
    assert_eq!(result, Err(LimitExceeded::ValueWeight));
}

/// Long names are hashed and compared in every round, so they cost steps.
#[test]
fn long_names_in_a_loop_cost_steps() {
    let name = "n".repeat(20_000);
    for source in [
        format!("for {name} in 1..100000 return 1"),
        format!("{{{name}: 1, a: for i in 1..100000 return {name} = 0}}"),
        format!("for i in 1..100000 return {{{name}: 1}} = 0"),
        format!("{{c: {{{name}: 1}}, a: for i in 1..100000 return c.{name} = 0}}"),
    ] {
        let result = evaluate(&build(&source), &Context::new([]));
        assert_eq!(result, Err(LimitExceeded::Steps));
    }
}

/// A variable is also removed by name, here after an empty inner list.
#[test]
fn removing_a_long_name_costs_steps() {
    let name = "n".repeat(20_000);
    let source = format!("for i in 1..100000, {name} in [] return 1");
    let result = evaluate(&build(&source), &Context::new([]));
    assert_eq!(result, Err(LimitExceeded::Steps));
}

/// A lookup searches the loops from the innermost one out.
#[test]
fn every_searched_scope_costs_steps() {
    let nested = |name: &str, references: usize| {
        let mut source = format!("for {name} in [1] return ");
        for i in 1..60 {
            source += &format!("for v{i} in [1] return ");
        }
        source + "[" + &vec![name; references].join(",") + "]"
    };
    assert!(with_steps(&nested("x", 1), 1000).is_ok());
    assert_eq!(
        with_steps(&nested("x", 100), 2000),
        Err(LimitExceeded::Steps)
    );
    // The name is hashed in every scope.
    let long = "n".repeat(640);
    assert_eq!(
        with_steps(&nested(&long, 1), 500),
        Err(LimitExceeded::Steps)
    );
}

#[test]
fn many_variables_do_not_overflow_the_stack() {
    on_small_stack(|| {
        let mut source = "for v0 in [1]".to_owned();
        for i in 1..3000 {
            source += &format!(", v{i} in [v{}]", i - 1);
        }
        source += " return v2999";
        let result = evaluate(&build(&source), &Context::new([]));
        assert_eq!(result, Ok(List::new([Value::from(1)]).into()));
    });
}

#[test]
fn the_deepest_value_from_a_loop_can_be_dropped() {
    on_small_stack(|| {
        // Result `n` is nested `n` levels deep.
        let deepest = |n: u32| {
            evaluate(
                &build(&format!("for i in 1..{n} return partial")),
                &Context::new([]),
            )
        };
        let max = Limits::default().max_value_depth;
        let value = deepest(10).unwrap();
        drop(value);
        assert!(matches!(
            deepest(max + 1),
            Err(LimitExceeded::ValueDepth | LimitExceeded::ValueWeight)
        ));
        let mut source = "{v0: for i in [1] return 1".to_owned();
        for i in 1..max - 1 {
            source += &format!(", v{i}: for i in [1] return v{}", i - 1);
        }
        let value = evaluate(&build(&(source.clone() + "}")), &Context::new([])).unwrap();
        drop(value);
    });
}

fn with_list(source: &str, items: impl IntoIterator<Item = Value>) -> Result<Value, LimitExceeded> {
    let list = Value::from(List::new(items));
    evaluate(&build(source), &Context::new([("l".into(), list)]))
}

#[test]
fn list_functions_pay_for_every_element() {
    // Twenty rounds over a list of 100,000 elements.
    let numbers = || (0..100_000).map(Value::from);
    for call in [
        "list contains(l, null)",
        "min(l)",
        "sum(l)",
        "product(l)",
        "mean(l)",
        "median(l)",
        "mode(l)",
        "stddev(l)",
        "all(l)",
        "sublist(l, 1)",
        "append(l, 1)",
        "concatenate(l)",
        "insert before(l, 1, 1)",
        "remove(l, 1)",
        "list replace(l, 1, 1)",
        "reverse(l)",
        "index of(l, null)",
        "flatten(l)",
    ] {
        let source = format!("for i in 1..20 return count([{call}])");
        assert_eq!(
            with_list(&source, numbers()),
            Err(LimitExceeded::Steps),
            "{call}"
        );
    }
}

/// Lists of IDs are ordinary data. These differ only at their end, as IDs that
/// were created one after the other often do.
#[test]
fn a_thousand_ids_can_be_told_apart() {
    let ids =
        || (0..1_000).map(|i| Value::from(format!("0198c5a2-7b1e-7000-8000-{i:012x}").as_str()));
    let all = Value::from(List::new(ids()));
    for call in ["distinct values(l)", "union(l, [])"] {
        assert!(with_list(call, ids()) == Ok(all.clone()), "{call}");
    }
}

/// Besides the step of the comparison, one per 64 bytes that may be read.
#[test]
fn comparing_texts_pays_for_blocks_of_bytes() {
    let of = |operator: &str, left: usize, right: usize| {
        let text = |length| "x".repeat(length);
        let short = steps(&format!(r#""x" {operator} "x""#));
        let long = format!(r#""{}" {operator} "{}""#, text(left), text(right));
        steps(&long) - short
    };
    for (left, right, equality, order) in [
        (63, 63, 0, 0),
        (64, 64, 1, 1),
        (6_400, 6_400, 100, 100),
        // Texts of different lengths are different; an order needs the bytes.
        (6_400, 6_401, 0, 100),
        (6_400, 640, 0, 10),
    ] {
        assert_eq!(of("=", left, right), equality, "{left} = {right}");
        assert_eq!(of("!=", left, right), equality, "{left} != {right}");
        assert_eq!(of("<", left, right), order, "{left} < {right}");
    }
    // Bytes count, not characters: `é` has two.
    let text = "é".repeat(32);
    for operator in ["=", "<"] {
        let long = steps(&format!(r#""{text}" {operator} "{text}""#));
        let short = steps(&format!(r#""x" {operator} "x""#));
        assert_eq!(long - short, 1, "{operator}");
    }
}

#[test]
fn long_texts_in_a_loop_cost_steps() {
    let text = |end: &str| Value::from(format!("{}{end}", "x".repeat(1_000_000)).as_str());
    let variables = Context::new([("a".into(), text("a")), ("b".into(), text("b"))]);
    for comparison in ["a = b", "a < b", "[a] = [b]", "min(a, b) = 1", "a in [b]"] {
        let source = format!("for i in 1..100 return {comparison}");
        assert_eq!(
            evaluate(&build(&source), &variables),
            Err(LimitExceeded::Steps),
            "{comparison}"
        );
    }
}

#[test]
fn comparisons_of_all_pairs_are_paid() {
    for call in ["distinct values(l)", "union(l, [])"] {
        let numbers = (0..5_000).map(Value::from);
        assert_eq!(with_list(call, numbers), Err(LimitExceeded::Steps));
        // Long strings that differ at the end: 16 steps for each of almost
        // 80,000 pairs.
        let long = (0..400).map(|i| Value::from(format!("{}{i:03}", "x".repeat(1_000)).as_str()));
        assert_eq!(with_list(call, long), Err(LimitExceeded::Steps));
    }
}

#[test]
fn lists_from_functions_stop_at_the_weight_limit() {
    let text = || Value::from("x".repeat(1024 * 1024).as_str());
    let items = || (0..5).map(|_| text());
    for source in [
        "reverse(l)",
        "concatenate(l, l)",
        "flatten([l, l])",
        "append(l, 1)",
        "sublist(l, 1)",
        "remove(l, 1)",
    ] {
        // `remove` leaves 4 MiB and the weight of the entries.
        assert_eq!(
            with_list(source, items()),
            Err(LimitExceeded::ValueWeight),
            "{source}"
        );
    }
}

#[test]
fn flatten_works_on_the_deepest_value() {
    on_small_stack(|| {
        let deepest = Limits::default().max_value_depth;
        let mut value = Value::from(1);
        for _ in 0..deepest {
            value = List::new([value]).into();
        }
        let variables = Context::new([("l".into(), value.clone())]);
        assert_eq!(
            evaluate(&build("flatten(l)"), &variables),
            Ok(List::new([Value::from(1)]).into())
        );
        assert_eq!(
            evaluate(&build("append([], l)"), &variables),
            Err(LimitExceeded::ValueDepth)
        );
    });
}

/// Exact sums of numbers that are far apart have thousands of digits.
#[test]
fn wide_sums_cost_more_steps() {
    for function in ["sum", "mean", "stddev"] {
        let source = |b| format!("{function}([10 ** 6000, {b}])");
        let near = (1..).find(|n| with_steps(&source("10 ** 5999"), *n).is_ok());
        let far = (1..).find(|n| with_steps(&source("10 ** -6000"), *n).is_ok());
        assert!(far.unwrap() > near.unwrap() + 100, "{function}");
    }
}

/// A filter is evaluated for every element, and so are the names in it.
#[test]
fn filters_pay_for_every_element() {
    let numbers = || (0..600_000).map(Value::from);
    for source in [
        "l[false]",
        "l[item > 1]",
        "[1, 2, 3][count(l[false]) = 0]",
        "l instance of list<number> and l instance of list<number>",
    ] {
        assert_eq!(
            with_list(source, numbers()),
            Err(LimitExceeded::Steps),
            "{source}"
        );
    }
    // A position looks at one element only.
    let source = "for i in 1..1000 return l[i] + l[-i]";
    assert!(with_list(source, numbers()).is_ok());
    // The names are searched in every scope, and long ones cost more.
    let name = "n".repeat(20_000);
    let source = format!("{{{name}: 1, r: l[{name} = 2]}}");
    assert_eq!(
        with_list(&source, (0..10_000).map(Value::from)),
        Err(LimitExceeded::Steps)
    );
    let key = format!("{{a: 1}} instance of context<{name}: number>");
    assert!(with_steps(&key, 300).is_err());
    assert!(with_steps(&key, 400).is_ok());
}

#[test]
fn nested_filters_stop_at_the_step_limit() {
    let source = format!("{}true{}", "l[count(".repeat(4), ") = 0]".repeat(4));
    let result = with_list(&source, (0..1_000).map(Value::from));
    assert_eq!(result, Err(LimitExceeded::Steps));
}

#[test]
fn filtered_lists_stop_at_the_weight_limit() {
    let text = "x".repeat(1024 * 1024);
    let items = || (0..5).map(|_| Value::from(text.as_str()));
    assert_eq!(
        with_list("l[true]", items()),
        Err(LimitExceeded::ValueWeight)
    );
    // One element of a large list is not built by the expression.
    assert!(with_list("l[5]", items()).is_ok());
}

/// The element of the deepest list becomes part of a new one, not deeper.
#[test]
fn filters_work_on_the_deepest_value() {
    on_small_stack(|| {
        let mut value = Value::from(1);
        for _ in 0..Limits::default().max_value_depth {
            value = List::new([value]).into();
        }
        let variables = Context::new([("l".into(), value.clone())]);
        assert_eq!(evaluate(&build("l[true]"), &variables), Ok(value));
        assert!(evaluate(&build("l[1][1][1]"), &variables).is_ok());
        assert_eq!(
            evaluate(&build("(l[1][1])[true] = [l[true]]"), &variables),
            Err(LimitExceeded::ValueDepth)
        );
    });
}

/// Every selector costs a step, whatever it is applied to.
#[test]
fn every_filter_of_a_chain_costs_steps() {
    for base in ["null", "[]", "1", "[1]", "{a: 1}"] {
        for selector in ["[1]", "[true]", "[null]", ".a"] {
            let source = format!("{base}{}", selector.repeat(1_000));
            assert_eq!(
                with_steps(&source, 1_000),
                Err(LimitExceeded::Steps),
                "{base}{selector}"
            );
        }
    }
    let source = format!("for i in 1..1000 return null{}", "[1]".repeat(2_000));
    let result = evaluate(&build(&source), &Context::new([]));
    assert_eq!(result, Err(LimitExceeded::Steps));
}

/// A context `c` with `count` keys of `length` bytes that differ at the end.
fn with_context(source: &str, count: usize, length: usize) -> Result<Value, LimitExceeded> {
    let context = Context::new((0..count).map(|i| {
        let key = format!("{i:0>length$}");
        (key.into(), Value::from(1))
    }));
    evaluate(
        &build(source),
        &Context::new([("c".into(), context.into())]),
    )
}

/// Keys pay as in the comparison of contexts, for a lookup and for a copy.
#[test]
fn context_functions_pay_for_their_keys() {
    let loops = |call: &str| format!("for i in 1..100 return count([{call}])");
    for call in [
        "get entries(c)",
        "context(get entries(c))",
        "context merge([c])",
        r#"context put(c, "a", 1)"#,
        r#"context put({c: c}, ["c", "a"], 1)"#,
        "is(c, c)",
    ] {
        // Many short keys, and a few long ones.
        for (count, length) in [(20_000, 5), (20, 20_000)] {
            // `get entries` shares the keys and does not read them.
            if length > 5 && call == "get entries(c)" {
                continue;
            }
            assert_eq!(
                with_context(&loops(call), count, length),
                Err(LimitExceeded::Steps),
                "{call}: {count} keys"
            );
        }
        assert!(with_context(&loops(call), 20, 5).is_ok(), "{call}");
    }
    let key = "x".repeat(20_000);
    for call in [
        format!(r#"get value({{a: 1}}, "{key}")"#),
        format!(r#"context put({{}}, "{key}", 1)"#),
        format!(r#"context put({{a: 1}}, ["{key}", "a"], 1)"#),
    ] {
        assert_eq!(with_steps(&call, 300), Err(LimitExceeded::Steps));
    }
}

#[test]
fn merging_pays_for_every_context() {
    let empty = || (0..100_000).map(|_| Value::from(Context::new([])));
    let source = "for i in 1..20 return context merge(l)";
    assert_eq!(with_list(source, empty()), Err(LimitExceeded::Steps));
}

#[test]
fn contexts_from_functions_stop_at_the_weight_limit() {
    let text = Value::from("x".repeat(1024 * 1024).as_str());
    let context = Context::new(["a", "b", "c", "d", "e"].map(|k| (k.into(), text.clone())));
    let entries =
        List::new(["a", "b", "c", "d", "e"].map(|k| {
            Context::new([("key".into(), k.into()), ("value".into(), text.clone())]).into()
        }));
    let same = List::new((0..9).map(|_| Context::new([("a".into(), text.clone())]).into()));
    let variables = Context::new([
        ("c".into(), context.into()),
        ("l".into(), entries.into()),
        ("same".into(), same.into()),
    ]);
    for source in [
        "get entries(c)",
        "context(l)",
        "context merge([{f: c.a, a: c.a}, {b: c.b}, {d: c.d}, {e: c.e}])",
        "context merge(c)",
        r#"context put(c, "f", 1)"#,
    ] {
        assert_eq!(
            evaluate(&build(source), &variables),
            Err(LimitExceeded::ValueWeight),
            "{source}"
        );
    }
    // A replaced value does not count.
    for source in [
        "context merge(same)",
        r#"context put(context put(context put({}, "a", c.a), "a", c.b), "a", c.c)"#,
    ] {
        assert!(evaluate(&build(source), &variables).is_ok(), "{source}");
    }
}

/// As with `order.id`, a part of a large input is not built.
#[test]
fn get_value_reads_a_large_input() {
    let text = Value::from("x".repeat(10 * 1024 * 1024).as_str());
    let order = Context::new([("blob".into(), text)]);
    let variables = Context::new([("order".into(), order.into())]);
    let source = r#"string length(get value(order, "blob")) > 0"#;
    // Counting the characters costs too many steps, but reading does not.
    assert_eq!(
        evaluate(&build(source), &variables),
        Err(LimitExceeded::Steps)
    );
    let source = r#"get value(order, "blob") = null"#;
    assert_eq!(evaluate(&build(source), &variables), Ok(false.into()));
}

#[test]
fn context_functions_work_on_the_deepest_value() {
    on_small_stack(|| {
        let depth = Limits::default().max_value_depth as usize;
        let mut value = Value::from(1);
        for _ in 0..depth {
            value = Context::new([("a".into(), value)]).into();
        }
        let variables = Context::new([("c".into(), value.clone())]);
        let put = |keys: usize, new: &str| {
            let keys = vec!["\"a\""; keys].join(", ");
            evaluate(
                &build(&format!("context put(c, [{keys}], {new})")),
                &variables,
            )
        };
        assert_eq!(put(depth, "1"), Ok(value));
        assert_eq!(put(depth, "[1]"), Err(LimitExceeded::ValueDepth));
        assert_eq!(put(1, "c"), Err(LimitExceeded::ValueDepth));
        assert_eq!(put(depth - 1, "c"), Err(LimitExceeded::ValueDepth));
        assert_eq!(put(depth + 5, "1"), Ok(Value::Null));
        assert_eq!(evaluate(&build("is(c, c)"), &variables), Ok(true.into()));
        assert_eq!(
            evaluate(&build("get entries(c)"), &variables),
            Err(LimitExceeded::ValueDepth)
        );
    });
}

#[test]
fn range_functions_pay_for_long_strings() {
    for call in ["before(s, s)", "coincides(s, s)", "includes([s..s], s)"] {
        let run = |length| {
            let text = "x".repeat(length);
            // One comparison of 20,000 bytes costs 312 steps and its own.
            with_steps(&format!(r#"{{s: "{text}", r: {call}}}"#), 312)
        };
        assert_eq!(run(20_000), Err(LimitExceeded::Steps), "{call}");
        assert!(run(1).is_ok(), "{call}");
    }
}

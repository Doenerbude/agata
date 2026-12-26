//! What several evaluations of one command need: a shared budget (ADR-0059)
//! and a reliable report of unknown variables (ADR-0060).

use agata_feel::{
    Context, DefaultZone, EvalContext, Evaluated, Expr, LimitExceeded, Limits, List, MAX_WARNINGS,
    Names, Now, StepBudget, Value, Warning, WarningKind, compile, juel,
};

fn build(source: &str) -> Expr {
    compile(source, &Names::default(), &Limits::default())
        .unwrap_or_else(|e| panic!("{source}: {e}"))
}

/// Calls `run` with the variables `order`, `none`, `flag`, `empty` and `items`.
fn with_context<T>(max_steps: u64, run: impl FnOnce(&EvalContext<'_>) -> T) -> T {
    let item = |price: i64| Value::from(Context::new([("price".into(), price.into())]));
    let variables = Context::new([
        ("order".into(), item(5)),
        ("none".into(), Value::Null),
        ("flag".into(), true.into()),
        ("empty".into(), List::new([]).into()),
        ("items".into(), List::new([item(1), item(2)]).into()),
    ]);
    let limits = Limits {
        max_steps,
        ..Limits::default()
    };
    run(&EvalContext {
        variables: &variables,
        limits: &limits,
        now: &Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap(),
    })
}

fn run(source: &str) -> Evaluated {
    with_context(1_000_000, |cx| build(source).evaluate(cx)).unwrap()
}

/// The name in the report of an unknown variable.
#[track_caller]
fn unknown(source: &str) -> Option<String> {
    run(source).unknown_variable.map(|warning| {
        assert_eq!(warning.kind, WarningKind::UnknownVariable, "{source}");
        let name = source[warning.span].to_owned();
        assert!(warning.message.contains(&name), "{source}");
        name
    })
}

#[track_caller]
fn finds(source: &str) {
    assert_eq!(unknown(source).as_deref(), Some("typo"), "{source}");
}

#[track_caller]
fn finds_nothing(source: &str) {
    assert_eq!(unknown(source), None, "{source}");
}

#[test]
fn an_unknown_variable_is_reported_whatever_the_result() {
    for source in [
        "typo",
        "not(typo = true)",
        "typo != \"x\"",
        "if typo then 1 else true",
        "typo = null",
        "typo.total",
        "typo[1]",
        "{a: typo}.a = 1",
        "count([typo]) = 1",
        "1 in (typo, 1)",
        "typo in [1, 2]",
    ] {
        finds(source);
    }
    // The first one that is read.
    assert_eq!(unknown("[a, b]").as_deref(), Some("a"));
}

#[test]
fn a_part_that_is_skipped_reads_nothing() {
    for source in [
        "if flag then true else typo",
        "if flag = false then typo else true",
        "flag or typo",
        "flag or typo = 1 and typo2",
        "flag = false and typo",
        "some x in [1, 2] satisfies x = 1 or typo",
        "some x in [] satisfies typo",
        "none[typo]",
    ] {
        finds_nothing(source);
    }
}

#[test]
fn a_variable_that_is_null_is_known() {
    for source in ["none", "none = null", "not(none = true)", "none != 1"] {
        finds_nothing(source);
    }
}

#[test]
fn the_report_does_not_depend_on_the_list_of_warnings() {
    let many = format!("[{} typo]", "1 + \"a\", ".repeat(MAX_WARNINGS + 5));
    finds(&many);
    let result = run(&many);
    assert_eq!(result.warnings.len(), MAX_WARNINGS + 1);
    let kept = |w: &Warning| w.kind == WarningKind::UnknownVariable;
    assert!(!result.warnings.iter().any(kept));
}

#[test]
fn a_name_in_a_loop_is_known() {
    for source in [
        "some i in [1] satisfies i = 1",
        "every i in [1], j in [i] satisfies j = i",
        "for i in 1..2 return count(partial) + i",
        "{a: 1, b: a}",
    ] {
        finds_nothing(source);
    }
    for source in [
        "some i in items satisfies typo > 0",
        "every i in items satisfies typo > 0",
        "some i in typo satisfies i > 0",
        "for i in 1..2 return typo",
    ] {
        finds(source);
    }
    // Only a filter defines `item`.
    assert_eq!(unknown("item").as_deref(), Some("item"));
}

/// ADR-0060 point 3.
#[test]
fn in_a_filter_over_a_context_or_null_a_name_can_be_a_missing_key() {
    for source in [
        "items[typo > 0]",
        "order[typo > 0]",
        "[null][typo > 0]",
        // Any enclosing filter counts.
        "items[[1, 2][item > typo] = []]",
        "[1][items[typo > 0] = []]",
        "items[some i in [1] satisfies typo = i]",
    ] {
        finds_nothing(source);
    }
    for source in [
        "[1, 2][item > typo]",
        // The second element is a number.
        "[null, 1][typo > 0]",
        "[\"a\"][typo]",
        "[[1]][item[item > typo] = []]",
        "[1, 2][[3][item > typo] = []]",
        // Outside the filter.
        "items[price > 1][typo > 0] = typo",
        "[items[price > 1], typo]",
        "typo[price > 1]",
    ] {
        finds(source);
    }
}

/// Nothing tells whether the elements would have the key.
#[test]
fn in_a_filter_over_an_empty_list_nothing_is_reported() {
    finds_nothing("empty[typo > 0]");
    finds_nothing("empty[[1][item = typo] = []]");
    finds("[empty[a > 0], typo]");
}

#[test]
fn keys_are_no_variables() {
    finds_nothing("order.totl");
    finds_nothing("get value(order, \"totl\")");
}

#[test]
fn juel_fails_for_an_unknown_variable() {
    let run = |source: &str| {
        let expr = juel::translate(source, &Limits::default()).unwrap().expr;
        with_context(1_000_000, |cx| expr.evaluate(cx))
    };
    for source in [
        "${!(typo == true)}",
        "${typo != 'x'}",
        "${typo ? 1 : true}",
        "${typo == null}",
        "${empty typo}",
    ] {
        let Err(juel::EvalError::Failed(warning)) = run(source) else {
            panic!("{source}");
        };
        assert_eq!(warning.kind, WarningKind::UnknownVariable, "{source}");
    }
    for source in ["${flag || typo}", "${none == null}", "${!none}"] {
        let result = run(source).unwrap();
        assert_eq!(result.value, true.into(), "{source}");
        assert_eq!(result.unknown_variable, None, "{source}");
    }
}

/// The steps that `source` needs.
fn steps_of(source: &str) -> u64 {
    let mut budget = StepBudget::new(1_000_000);
    with_context(1_000_000, |cx| {
        build(source).evaluate_within(cx, &mut budget)
    })
    .unwrap();
    1_000_000 - budget.left()
}

#[test]
fn a_budget_is_charged_exactly_what_the_evaluations_use() {
    let source = "for i in 1..10 return i * 2";
    let steps = steps_of(source);
    assert!(steps > 30, "{steps}");
    let expr = build(source);
    // The step limit counts the same.
    for (max, enough) in [(steps, true), (steps - 1, false)] {
        assert_eq!(with_context(max, |cx| expr.evaluate(cx)).is_ok(), enough);
    }
    let mut budget = StepBudget::new(3 * steps + 1);
    with_context(1_000_000, |cx| {
        for round in 1..=3 {
            let shared = expr.evaluate_within(cx, &mut budget).unwrap();
            assert_eq!(Ok(shared), expr.evaluate(cx));
            assert_eq!(budget.left(), (3 - round) * steps + 1);
        }
        let result = expr.evaluate_within(cx, &mut budget);
        assert_eq!(result, Err(LimitExceeded::Budget));
        assert_eq!(budget.left(), 0);
        let result = build("1").evaluate_within(cx, &mut budget);
        assert_eq!(result, Err(LimitExceeded::Budget));
    });
}

#[test]
fn each_evaluation_keeps_its_own_limit() {
    let endless = build("for i in 1..1000000 return i");
    let mut budget = StepBudget::new(250);
    let mut run = |expr: &Expr| with_context(100, |cx| expr.evaluate_within(cx, &mut budget));
    // One that reaches a limit is charged for all of it.
    assert_eq!(run(&endless), Err(LimitExceeded::Steps));
    assert!(run(&build("1")).is_ok());
    assert_eq!(run(&endless), Err(LimitExceeded::Steps));
    assert_eq!(run(&endless), Err(LimitExceeded::Budget));
    assert_eq!(budget.left(), 0);
    // If both end together, it is the limit of the evaluation.
    let mut budget = StepBudget::new(100);
    let result = with_context(100, |cx| endless.evaluate_within(cx, &mut budget));
    assert_eq!(result, Err(LimitExceeded::Steps));
}

#[test]
fn an_evaluation_that_fails_is_charged_too() {
    let wide = format!("[{}]", vec!["\"a\""; 100].join(","));
    let mut budget = StepBudget::new(1_000);
    let limits = Limits {
        max_value_weight: 500,
        ..Limits::default()
    };
    with_context(1_000, |cx| {
        let cx = EvalContext {
            limits: &limits,
            ..*cx
        };
        let result = build(&wide).evaluate_within(&cx, &mut budget);
        assert_eq!(result, Err(LimitExceeded::ValueWeight));
        let left = budget.left();
        assert!(left < 980, "{left}");
        let failing = juel::translate("${1 / 0}", &Limits::default()).unwrap();
        let result = failing.expr.evaluate_within(&cx, &mut budget);
        assert!(matches!(result, Err(juel::EvalError::Failed(_))));
        assert!(budget.left() < left - 10);
        let mut empty = StepBudget::new(0);
        let result = failing.expr.evaluate_within(&cx, &mut empty);
        assert_eq!(result, Err(juel::EvalError::Limit(LimitExceeded::Budget)));
    });
}

//! Filters and `instance of` (DMN-2; ADR-0036, ADR-0037).

use agata_feel::{
    CompileErrorKind, Context, DefaultZone, EvalContext, Evaluated, Limits, List, Names, Now,
    Value, WarningKind, compile,
};

fn run_with(source: &str, variables: &Context) -> Evaluated {
    let limits = Limits::default();
    let expr = compile(source, &Names::default(), &limits)
        .unwrap_or_else(|e| panic!("{source}: {e} at {:?}", e.span));
    let now = Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap();
    expr.evaluate(&EvalContext {
        variables,
        limits: &limits,
        now: &now,
    })
    .unwrap_or_else(|e| panic!("{source}: {e}"))
}

fn run(source: &str) -> Value {
    run_with(source, &Context::new([])).value
}

/// Both expressions have the same value, without warnings.
#[track_caller]
fn same(source: &str, expected: &str) {
    let result = run_with(source, &Context::new([]));
    assert_eq!(result.warnings, [], "{source}");
    assert_eq!(result.value, run(expected), "{source} should be {expected}");
}

/// The value of `expected`, and warnings of these kinds.
#[track_caller]
fn warns(source: &str, expected: &str, kinds: &[WarningKind]) {
    let result = run_with(source, &Context::new([]));
    assert_eq!(result.value, run(expected), "{source} should be {expected}");
    let found: Vec<_> = result.warnings.iter().map(|w| w.kind).collect();
    assert_eq!(found, kinds, "{source}: {:?}", result.warnings);
}

#[track_caller]
fn fails(source: &str, kind: CompileErrorKind) {
    let e = compile(source, &Names::default(), &Limits::default()).unwrap_err();
    assert_eq!(e.kind, kind, "{source}: {e}");
}

#[test]
fn positions() {
    same("[10, 20, 30][1]", "10");
    same("[10, 20, 30][3]", "30");
    same("[10, 20, 30][-1]", "30");
    same("[10, 20, 30][-3]", "10");
    same("[10, 20, 30][1 + 1]", "20");
    same("[10, 20, 30][2.0]", "20");
    same("[10, null][2]", "null");
    same("[[1, 2], [3]][1]", "[1, 2]");
    same("for i in 1..3 return [10, 20, 30][i]", "[10, 20, 30]");
    same("[10, 20, 30][count([1, 2])]", "20");
}

#[test]
fn positions_that_do_not_exist() {
    for source in [
        "[1, 2, 3][0]",
        "[1, 2, 3][4]",
        "[1, 2, 3][-4]",
        "[1, 2, 3][1.5]",
        "[1, 2, 3][10 ** 30]",
        "[1, 2, 3][-9223372036854775808]",
        "[][1]",
        "[][-1]",
        "5[2]",
    ] {
        warns(source, "null", &[WarningKind::NoResult]);
    }
}

#[test]
fn conditions() {
    same("[1, 2, 3, 4][item > 2]", "[3, 4]");
    same("[1, 2, 3][item > 5]", "[]");
    same("[1, 2, 3][true]", "[1, 2, 3]");
    same("[1, 2, 3][false]", "[]");
    same("[1, null, 3][item != null]", "[1, 3]");
    same("[[1], [2, 3]][count(item) = 2]", "[[2, 3]]");
    same("[1, 2, 3, 4][odd(item)]", "[1, 3]");
    same("[1, 2, 3, 4][item in [2..3]]", "[2, 3]");
    same("[1, 2, 3][if item = 2 then true else false]", "[2]");
}

/// Without elements, the condition has nothing to warn about.
#[test]
fn empty_lists() {
    same("[][true]", "[]");
    same("[][item > 2]", "[]");
    same("[][total > 2 and open]", "[]");
    same("[][open]", "[]");
}

/// Only the filter of an empty list is silent, also if it holds another one.
#[test]
fn warnings_around_the_filter_of_an_empty_list() {
    same("[][[][x] = y]", "[]");
    same("[][[][[][x] = y] = z]", "[]");
    let unknown = WarningKind::UnknownVariable;
    warns("[x, [][y], z]", "[null, [], null]", &[unknown, unknown]);
    warns("[[][[][x] = y], z]", "[[], null]", &[unknown]);
    warns("[[1][[][x] = y], z]", "[[], null]", &[unknown, unknown]);
    let many = format!("[[][[{}] = 1], z]", ["x"; 40].join(","));
    warns(&many, "[[], null]", &[unknown]);
}

#[test]
fn a_null_condition_drops_the_element() {
    same("[1, 2][null]", "[]");
    same("[{a: true}, {a: null}][a]", "[{a: true}]");
    warns(
        "[{a: 1}, {b: 2}][a = 1]",
        "[{a: 1}]",
        &[WarningKind::UnknownVariable],
    );
}

#[test]
fn a_filter_must_be_a_number_or_a_condition() {
    for source in [
        "[1, 2][\"a\"]",
        "[1, 2][[1]]",
        "[1, 2][{}]",
        "[{a: true}, {a: \"x\"}][a]",
        // Only the first element can make it a position.
        "[{a: true}, {a: 1}][a]",
    ] {
        warns(source, "null", &[WarningKind::TypeMismatch]);
    }
}

#[test]
fn a_single_value_is_a_list_of_one() {
    same("5[1]", "5");
    same("5[-1]", "5");
    same("5[item > 2]", "[5]");
    same("5[item > 7]", "[]");
    same("\"foo\"[true]", "[\"foo\"]");
    same("{a: 1}[a = 1]", "[{a: 1}]");
    same("[1..5][1]", "[1..5]");
    same("([1..5])[true][1]", "[1..5]");
}

#[test]
fn a_filtered_null() {
    // As in the list functions, `null` is no list.
    for source in ["null[true]", "null[item > 1]", "null[1]"] {
        warns(source, "null", &[WarningKind::TypeMismatch]);
    }
}

#[test]
fn entries_and_item_hide_outer_variables() {
    same("[{a: 1}, {a: 2}][a > 1]", "[{a: 2}]");
    same("[{a: 1}, {a: 2}][item.a > 1]", "[{a: 2}]");
    same("{a: 5, r: [{a: 1}, {a: 7}][a > 3]}.r", "[{a: 7}]");
    same("{min: 1, r: [{a: 1}, {a: 7}][a > min]}.r", "[{a: 7}]");
    same("for item in [2] return [1, 3][item > 2]", "[[3]]");
    same("for item in [2] return [1, 3][item > 2][1] + item", "[5]");
    // An entry of this name hides the element.
    same("[{item: 1}, {item: 2}][item >= 2]", "[{item: 2}]");
    // The entries are gone after the filter.
    same("{a: 5, r: [[{a: 1}][a = 1], a]}.r", "[[{a: 1}], 5]");
    // An element without the entry sees the outer variable.
    same("{a: 1, r: [{a: 2}, {b: 1}][a = 1]}.r", "[{b: 1}]");
    same("for a in [1] return [{a: 2}][a = 2]", "[[{a: 2}]]");
    // Without an element, a name is the outer variable and may be a position.
    warns("{a: 1, r: [][a]}.r", "null", &[WarningKind::NoResult]);
    // The inner element hides the outer one.
    same("[[1, 2], [3]][count(item[item > 1]) = 1]", "[[1, 2], [3]]");
    same(
        "{l: [{a: 1}, {a: 2}], r: [2, 3][l[a = 2][1].a = item]}.r",
        "[2]",
    );
}

/// The names of the elements are not known while compiling.
#[test]
fn entry_names_with_spaces() {
    let item = Context::new([("unit price".into(), Value::from(5))]);
    let orders = Value::from(List::new([item.into()]));
    let variables = Context::new([("orders".into(), orders.clone())]);
    let result = run_with("orders[`unit price` > 3]", &variables);
    assert_eq!(result.warnings, []);
    assert_eq!(result.value, orders);
    fails("orders[unit price > 3]", CompileErrorKind::Syntax);
    // A key before it in the same expression is known.
    same(
        "[{unit price: 5}, {unit price: 1}][unit price > 3][1].unit price",
        "5",
    );
}

#[test]
fn chains_with_paths_and_filters() {
    let orders = "{o: [{id: 1, total: 50}, {id: 2, total: 150}, {id: 3, total: 200}], r: ";
    let r = |source: &str| format!("{orders}{source}}}.r");
    same(&r("o[total > 100].id"), "[2, 3]");
    same(&r("o.total[item > 100]"), "[150, 200]");
    same(&r("o[total > 100][1].id"), "2");
    same(&r("o[total > 100][id = 3].total[1]"), "200");
    same(&r("o[-1].id"), "3");
    same("[[1, 2], [3, 4]][2][1]", "3");
    same("sum([1, 2, 3][item > 1])", "5");
    same("-[1, 2][2]", "-2");
    same("[1, 2][2] ** 2", "4");
    same("[1, 2] [1]", "1");
}

/// `[` also starts lists and ranges, and ends a range.
#[test]
fn brackets_keep_their_meaning() {
    same("3 in [1..5[", "true");
    same("5 in [1..5[", "false");
    same("{a: 5, r: 5 in [1..a[}.r", "false");
    same("{a: {b: 5}, r: 5 in ]1..a.b[}.r", "false");
    same("2 in [1, 2]", "true");
    same("for x in [1, 2] return [x]", "[[1], [2]]");
    same("for x in [[1, 2]][1] return x", "[1, 2]");
    same("for x in 1..[2, 3][1] return x", "[1, 2]");
    same("[[1, 2][1]..5]", "[1..5]");
    same("[1..([4, 5][1])]", "[1..4]");
    same("[1..count([4, 5][item > 4])[", "[1..1[");
    same("2 in [1, 2][2]", "true");
    fails("[1..[4, 5][1]]", CompileErrorKind::Syntax);
    fails("a[]", CompileErrorKind::Syntax);
    fails("a[1", CompileErrorKind::Syntax);
    fails("a[1, 2]", CompileErrorKind::Syntax);
    fails("a[1..2]", CompileErrorKind::Syntax);
}

/// `[` ends the range, so what follows gets a hint.
#[test]
fn a_filter_at_the_end_of_a_range_gets_a_hint() {
    let message = |source: &str| {
        let e = compile(source, &Names::default(), &Limits::default()).unwrap_err();
        assert_eq!(e.kind, CompileErrorKind::Syntax, "{source}");
        e.to_string()
    };
    for source in [
        "[1..a[1]]",
        "[1..a[item > 1]]",
        "x in (1..a[1])",
        "if x in [1..a[1]] then 1 else 2",
    ] {
        assert!(message(source).contains("parentheses"), "{source}");
    }
    for source in ["[1..a", "[1..5[ ]", "[1..5] 1"] {
        assert!(!message(source).contains("parentheses"), "{source}");
    }
    same("if 1 in [1..5[ then 1 else 2", "1");
    same("for x in [1..3[ return x", "[1, 2]");
    same("[1..3[ instance of range<number>", "true");
}

#[test]
fn the_warning_points_to_the_filter() {
    let result = run_with("[1, 2].a[7]", &Context::new([]));
    assert_eq!(result.warnings.last().unwrap().span, 9..10);
}

#[test]
fn instance_of_simple_types() {
    let values = [
        ("1", "number"),
        ("\"a\"", "string"),
        ("true", "boolean"),
        ("@\"2026-01-01\"", "date"),
        ("@\"10:00:00\"", "time"),
        ("@\"2026-01-01T10:00:00\"", "date and time"),
        ("@\"P1D\"", "days and time duration"),
        ("@\"P1Y\"", "years and months duration"),
        ("[1]", "list<number>"),
        ("{a: 1}", "context<a: number>"),
        ("[1..2]", "range<number>"),
        ("null", "Null"),
    ];
    for (value, own) in values {
        for (_, other) in values {
            same(
                &format!("{value} instance of {other}"),
                if own == other { "true" } else { "false" },
            );
        }
        let any = if value == "null" { "false" } else { "true" };
        same(&format!("{value} instance of Any"), any);
        same(&format!("{value} instance of function<>->Any"), "false");
    }
}

#[test]
fn instance_of_types_with_parts() {
    for (source, expected) in [
        ("[] instance of list<number>", "true"),
        ("[1, \"a\"] instance of list<Any>", "true"),
        ("[1, \"a\"] instance of list<number>", "false"),
        ("[[1], [2]] instance of list<list<number>>", "true"),
        ("[[1], [\"a\"]] instance of list<list<number>>", "false"),
        ("[1] instance of number", "false"),
        ("1 instance of list<number>", "false"),
        ("{a: 1, b: 2} instance of context<a: number>", "true"),
        ("{a: 1} instance of context<a: number, b: number>", "false"),
        ("{a b: 1} instance of context<a b: number>", "true"),
        (
            "{a: {b: 1}} instance of context<a: context<b: string>>",
            "false",
        ),
        ("{\"a:b\": 1} instance of context<\"a:b\": number>", "true"),
        ("{\"a,b\": 1} instance of context<`a,b`: string>", "false"),
        (
            "{`a>b`: 1, c: 2} instance of context< `a>b` : number, \"c\": number>",
            "true",
        ),
        ("[1..2] instance of range<string>", "false"),
        // `null` as a part is of every type (TCK 0070).
        ("{a: null} instance of context<a: string>", "true"),
        ("{} instance of context<a: string>", "false"),
        ("[1, null] instance of list<number>", "true"),
        ("[null] instance of list<Null>", "true"),
        ("[1] instance of list<Null>", "false"),
        ("[1..null] instance of range<number>", "true"),
        ("(< 5) instance of range<number>", "true"),
        (
            "1 instance of function<number, list<string>> -> number",
            "false",
        ),
        ("[1] instance of list", "true"),
        ("{} instance of context", "true"),
        ("[1..2] instance of range", "true"),
        ("1 instance of function", "false"),
    ] {
        same(source, expected);
    }
}

#[test]
fn instance_of_within_expressions() {
    same("1 instance of number and true", "true");
    same("(1 instance of date) and true", "false");
    same("not(1 instance of string)", "true");
    same("[1] instance of list<number>= true", "true");
    same("1 instance  /* x */ of\n number", "true");
    same("[1, \"a\", 2][item instance of number]", "[1, 2]");
    same("{a: 1}.a instance of number", "true");
    same("[1, 2][1] instance of number", "true");
    same("if 1 instance of number then 2 else 3", "2");
    same("{instance: 1, r: instance}.r", "1");
    same(
        "@\"2026-01-01T10:00:00\" instance of date  and\ttime",
        "true",
    );
}

#[test]
fn unknown_types_are_rejected() {
    for source in [
        "1 instance of tPerson",
        "1 instance of Number",
        "1 instance of a.b",
        "[] instance of list<tPerson>",
    ] {
        fails(source, CompileErrorKind::Unsupported);
    }
    for source in [
        "1 instance number",
        "1 instance of",
        "1 instance of 5",
        "[] instance of list<",
        "[] instance of list<>",
        "[] instance of list<number",
        "[] instance of number<number>",
        "{} instance of context<>",
        "{} instance of context<\"a: number>",
        "{} instance of context<\"a\": number, a: string>",
        "{} instance of context<1: number>",
        "{} instance of context<a>",
        "{} instance of context<a: number, a: string>",
        "{} instance of context<a: number,>",
        "1 instance of function<number>",
        "1 instance of number instance of boolean",
        "1 instance of number 2",
    ] {
        fails(source, CompileErrorKind::Syntax);
    }
    let e = compile(
        "1 instance of tPerson",
        &Names::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(e.span, 14..21);
}

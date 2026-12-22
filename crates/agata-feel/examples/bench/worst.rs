//! The most expensive use of every operator and function (ADR-0037): each
//! case repeats one operation until the default step limit stops it, so its
//! time divided by `max_steps` is the price of one step.

use std::hint::black_box;
use std::time::{Duration, Instant};

use agata_feel::{
    Context, DefaultZone, EvalContext, LimitExceeded, Limits, List, Names, Now, Value, compile,
};

/// How often each case runs; the fastest run counts.
const RUNS: usize = 3;
/// How often a loop repeats an operation in each round, so that the steps of
/// the loop itself do not matter.
const PER_ROUND: usize = 20;

pub struct Case {
    name: String,
    source: String,
}

/// `operation`, repeated in a loop that never ends by itself.
fn repeated(name: &str, operation: &str) -> Case {
    several(name, &[operation], PER_ROUND)
}

fn several(name: &str, operations: &[&str], times: usize) -> Case {
    let list = vec![operations.join(", "); times].join(", ");
    Case {
        name: name.to_owned(),
        source: format!("some i in 1..100000000 satisfies [{list}] = 0"),
    }
}

/// `first`, then `rest` many times: a flat chain has no step besides those of
/// the operator and its operand.
fn chain(name: &str, first: &str, rest: &str) -> Case {
    repeated(name, &format!("{first}{}", rest.repeat(40)))
}

fn once(name: &str, source: &str) -> Case {
    Case {
        name: name.to_owned(),
        source: source.to_owned(),
    }
}

/// The names of the groups. Each runs for about a minute.
pub const GROUPS: &[&str] = &[
    "operators",
    "numbers",
    "sums",
    "language",
    "dates",
    "zones",
    "strings",
    "patterns",
    "lists",
    "contexts",
    "ranges",
    "pairs",
];

/// Calls of one group: a label for the arguments, then the call.
fn cases(group: &str) -> Vec<Case> {
    let calls = |list: &[&str]| -> Vec<Case> { list.iter().map(|c| repeated(c, c)).collect() };
    match group {
        "operators" => vec![
            chain("a + near", "a", " + near"),
            chain("a - near", "a", " - near"),
            chain("a + far", "a", " + far"),
            chain("a + b", "a", " + b"),
            chain("a + 1", "a", " + one"),
            chain("big + big", "big", " + big"),
            chain("p * q", "p", " * q"),
            chain("p * -q", "p", " * -q"),
            chain("p / q", "p", " / q"),
            chain("p / b / a", "p", " / b / a"),
            chain("p / 3", "p", " / three"),
            chain("p / tiny / big", "p", " / tiny / big"),
            chain("1 / a", "one / a", " / a"),
            chain("p ** 1", "p", " ** one"),
            chain("p ** 2", "p", " ** two"),
            chain("p ** 3", "p", " ** three"),
            chain("p ** 7", "p", " ** 7"),
            chain("p ** -1", "p", " ** -1"),
            chain("p ** i64 max", "p", " ** 9223372036854775807"),
            chain("p ** i64 min", "p", " ** -9223372036854775807"),
            chain(
                "p ** fraction",
                "p",
                " ** 0.7071067811865475244008443621048490",
            ),
            repeated("a ** fraction", "a ** 0.7071067811865475244008443621048490"),
            repeated(
                "big ** near 0",
                "big ** 0.9999999999999999999999999999999999",
            ),
            repeated("-a", "-a"),
            repeated("a = same", "a = a2"),
            repeated("a = 1.2 (same magnitude)", "a = 1.2"),
            repeated("a < 1.2", "a < 1.2"),
            repeated("big < bigger", "big < big1"),
            repeated("tiny < tinier", "tiny < tiny1"),
            repeated("a between", "a between 1.2 and 1.3"),
            repeated("a in range", "a in [1.2..1.3]"),
        ],
        "numbers" => calls(&[
            "decimal(a, 3)",
            "decimal(a, 33)",
            "decimal(b, -1)",
            "decimal(big, -6120)",
            "decimal(tiny, 6150)",
            "decimal(tiny, 0)",
            "floor(a)",
            "floor(whole)",
            "ceiling(b)",
            "round up(a, 5)",
            "round down(a, 5)",
            "round half up(a, 5)",
            "round half down(b, 20)",
            "abs(a)",
            "abs(-b)",
            "modulo(b, a)",
            "modulo(big, a)",
            "modulo(big, tiny)",
            "modulo(-big, whole)",
            "modulo(a, tiny)",
            "odd(big)",
            "even(whole)",
            "odd(3)",
            "sqrt(a)",
            "sqrt(2)",
            "sqrt(big)",
            "sqrt(tiny)",
            "sqrt(whole)",
            "log(a)",
            "log(big)",
            "log(tiny)",
            "exp(a)",
            "exp(14000)",
            "exp(-14000.123456789012345678901234567)",
            "exp(tiny)",
            "number(\"1e6144\", null, null)",
            "number(\"1e-6143\", null, null)",
            "number(\"9.876543210987654321098765432109876e99\", null, null)",
            "string(a)",
            "string(1)",
            "string(big)",
            "string(tiny)",
            "string(true)",
        ]),
        "sums" => calls(&[
            "sum(a)",
            "sum(a, near)",
            "sum(a, b, near)",
            "sum(big, tiny)",
            "sum([])",
            "mean(a)",
            "mean(a, b)",
            "mean(a, b, near)",
            "mean(big, tiny)",
            "median(a)",
            "median(a, b)",
            "median(a, b, near)",
            "stddev(1, 2)",
            "stddev(a, b)",
            "stddev(a, b, near)",
            "stddev(big, tiny)",
            "product(a)",
            "product(a, b)",
            "product(a, b, near, a, b, near)",
            "mode(a, b, near)",
            "mode(a, a2)",
            "min(a, b, near)",
            "min(1)",
            "max(a, 1.2, 1.3)",
            "sum(numbers)",
            "mean(numbers)",
            "median(numbers)",
            "stddev(numbers)",
            "product(numbers)",
            "mode(numbers)",
            "min(numbers)",
            "max(numbers)",
            "sum(scales)",
            "stddev(scales)",
            "median(scales)",
            "mode(scales)",
            "max(scales)",
            "count(numbers)",
            "all(true)",
            "any(false, null)",
        ]),
        "language" => {
            let mut cases = calls(&[
                "one",
                "null",
                "true",
                "\"text\"",
                "[]",
                "[1]",
                "[one, one]",
                "{}",
                "{a: 1}",
                "{a: 1, b: 2, c: 3}",
                "[1..2]",
                "(< 1)",
                "{a: 1}.a",
                "\"x\" + \"y\"",
                "missing",
                "not(true)",
                "true and true",
                "null or null",
                "if true then 1 else 2",
                "for x in [] return 1",
                "for x in [1] return x",
                "for x in 1..5 return partial",
                "for x in 1..5 return x",
                "some x in [] satisfies true",
                "every x in [1] satisfies true",
                "some x in 1..9 satisfies false",
                "for x in 1..3, y in 1..3 return y",
                "[1][1]",
                "[1][true]",
                "[1, 2, 3][item = 9]",
                "1[true]",
                "[][1]",
                "1 in (1, 2)",
                "9 in (< 5, > 10)",
                "1 instance of number",
                "[1] instance of list<number>",
                "wide instance of context<k50000: number>",
                "wide.k50000",
                "one.missing",
                "1 = \"x\"",
                "1 + \"x\"",
                "[1, 2] = [1, 2]",
                "{a: 1} = {a: 1}",
                "[1..2] = [1..2]",
                "is(1, 1)",
            ]);
            cases.extend([
                once(
                    "sort many",
                    "some i in 1..100000 satisfies median(many) = 0",
                ),
                once(
                    "largest of many",
                    "some i in 1..100000 satisfies max(many) = 0",
                ),
                once(
                    "compare many",
                    "some i in 1..100000 satisfies (many = many2) = 0",
                ),
                once("sum of many", "some i in 1..100000 satisfies sum(many) = 0"),
                once(
                    "copy many",
                    "some i in 1..100000 satisfies reverse(many) = 0",
                ),
                once(
                    "path of many",
                    "some i in 1..100000 satisfies many people.name = 0",
                ),
                once("add to many", "some x in many satisfies x + near = 0"),
                once(
                    "filter many",
                    "some i in 1..100000 satisfies numbers[item = 0] = 0",
                ),
                once(
                    "path of a list",
                    "some i in 1..100000 satisfies people.name = 0",
                ),
                once(
                    "paths of a list, wide",
                    "some i in 1..100000 satisfies records.k7 = 0",
                ),
                once(
                    "filter by entry",
                    "some i in 1..100000 satisfies people[name = \"x\"] = 0",
                ),
                once(
                    "filter keeps all",
                    "some i in 1..100000 satisfies people[true] = 0",
                ),
                once(
                    "in undecided ranges",
                    "some i in 1..100000 satisfies (dt in undecided) = 0",
                ),
                once(
                    "in ranges, then a match",
                    "some i in 1..100000 satisfies (dt in mostly undecided) = 0",
                ),
                once(
                    "a growing list",
                    "some i in 1..100000 satisfies (for x in 1..99999 return x) = 0",
                ),
                once(
                    "nested contexts",
                    "some i in 1..100000 satisfies (for x in 1..9999 return {a: {b: {c: x}}}) = 0",
                ),
            ]);
            cases
        }
        "dates" => calls(&[
            "date(\"2026-12-22\")",
            "date(\"-9999-01-01\")",
            "date(2026, 12, 22)",
            "date(dt)",
            "time(\"10:00:00\")",
            "time(\"10:00:00.123456789+13:45\")",
            "time(10, 0, 59.123456789)",
            "time(10, 0, a, duration(\"PT1H\"))",
            "time(dt)",
            "date and time(\"2026-12-22T10:00:00\")",
            "date and time(day, clock)",
            "duration(\"P1D\")",
            "duration(\"P99DT23H59M59.999999999S\")",
            "duration(\"P1Y\")",
            "years and months duration(day, day2)",
            "now()",
            "today()",
            "day of year(day)",
            "day of week(day)",
            "month of year(day)",
            "week of year(day)",
            "day.year",
            "day.weekday",
            "dt.time",
            "clock.hour",
            "span.seconds",
            "months.years",
            "day + span",
            "day + months",
            "day - day2",
            "dt + span",
            "dt - dt2",
            "dt + months",
            "clock + span",
            "clock - clock",
            "span + span",
            "span * a",
            "span / a",
            "span / span",
            "months * a",
            "months / a",
            "months / months",
            "-span",
            "abs(-span)",
            "day < day2",
            "dt = dt2",
            "clock = clock",
            "span < span",
            "string(day)",
            "string(dt)",
            "string(span)",
            "string(months)",
            "string(clock)",
            "for d in day..day2 return 1",
            "some d in [day..day2] satisfies d = 1",
        ]),
        "zones" => calls(&[
            "time(\"10:00:00@Europe/Berlin\")",
            "time(\"10:00:00@America/Argentina/ComodRivadavia\")",
            "time(\"1:00:00@Zulu\")",
            "date and time(\"2026-07-22T10:00:00@Europe/Berlin\")",
            "date and time(\"9998-07-22T10:00:00@Pacific/Chatham\")",
            "far zoned + span",
            "far zoned + months",
            "far zoned - months",
            "near zoned + span",
            "near zoned + months",
            "far zoned - near zoned",
            "far zoned < near zoned",
            "far zoned = near zoned",
            "far zoned.time",
            "far zoned.timezone",
            "far zoned.time offset",
            "string(far zoned)",
            "string(near zoned)",
            "date(far zoned)",
            "time(far zoned)",
            "date and time(day, zoned time)",
            "date and time(far zoned, zoned time)",
            "zoned time + span",
            "zoned time = zoned time2",
            "zoned time < zoned time2",
            "zoned time - zoned time",
            "string(zoned time)",
            "zoned time.time offset",
            "is(zoned time, zoned time2)",
            "day = day2",
            "far zoned in [near zoned..far zoned]",
        ]),
        "strings" => calls(&[
            "string length(\"\")",
            "string length(text)",
            "substring(\"abc\", 2)",
            "substring(\"abc\", -2, 1)",
            "substring(text, 9000)",
            "substring before(\"abc\", \"c\")",
            "substring after(\"abc\", \"a\")",
            "substring before(text, needle)",
            "upper case(\"a\")",
            "upper case(\"\u{390}\")",
            "upper case(text)",
            "upper case(greek)",
            "lower case(\"\u{130}\")",
            "lower case(sigmas)",
            "contains(\"abc\", \"b\")",
            "contains(text, needle)",
            "starts with(\"abc\", \"a\")",
            "ends with(text, needle)",
            "string join([\"a\", \"b\"])",
            "string join(words, \",\")",
            "string join(\"a\", \"b\", \"c\", \"d\")",
            "string([])",
            "string([1, 2])",
            "string({a: 1})",
            "string([1..2])",
            "string(numbers)",
            "string(quotes)",
            "string([quotes])",
            "text = text",
            "text < text",
            "text + text",
            "\"\" + \"\"",
            "number(\"1\", \",\", \".\")",
            "number(digits, null, null)",
        ]),
        "patterns" => calls(&[
            "matches(\"a\", \"a\")",
            "matches(\"abc\", \"[a-z]+\")",
            "matches(\"\", \"\")",
            "matches(\"abc\", \"\\w\")",
            "matches(\"abc\", \"\\w{9}\")",
            "matches(\"abc\", \"\\p{L}\", \"i\")",
            "matches(\"a\", \"(a|b|c)*\")",
            "matches(\"a\", \"a{50}\")",
            "matches(\"a\", \"((a{9}){9}){9}\")",
            "matches(\"a\", \"\\i\\c*\")",
            "matches(\"a\", \"[\\w-[a-z]]\")",
            "matches(\"a\", \"^.$\", \"smix\")",
            "matches(\"a\", \"\\d+\")",
            "matches(text, \"b\")",
            "matches(text, \"a*b\")",
            "matches(text, \"(a|aa)*b\")",
            "matches(text, \"a{20}b\")",
            "matches(text, \"\\w\\W\")",
            "replace(\"abc\", \"b\", \"x\")",
            "replace(\"abc\", \"(b)\", \"$1$1\")",
            "replace(text, \"a\", \"b\")",
            "replace(text, \"(a)(a)\", \"$2$1\")",
            "replace(text, \"a|a*b\", \"b\")",
            "split(\"a,b\", \",\")",
            "split(text, \"a\")",
            "split(text, \"\\s\")",
            "matches(\"a\", \"(\")",
            "matches(\"a\", \"[a-\u{10ffff}]\", \"i\")",
        ]),
        "lists" => {
            let mut cases = calls(&[
                "list contains([1], 1)",
                "list contains(numbers, 0)",
                "index of([1], 1)",
                "index of(numbers, a)",
                "sublist([1], 1)",
                "sublist(numbers, 1)",
                "append([1], 2)",
                "append(numbers, 1)",
                "concatenate([1], [2])",
                "concatenate(numbers, numbers)",
                "insert before([1], 1, 2)",
                "insert before(numbers, 1, 1)",
                "remove([1], 1)",
                "remove(numbers, 1)",
                "list replace([1], 1, 2)",
                "reverse([1])",
                "reverse(numbers)",
                "union([1], [2])",
                "distinct values([1])",
                "distinct values([a, a2, b])",
                "distinct values(numbers)",
                "union(numbers, numbers)",
                "distinct values(words)",
                "distinct values(people)",
                "flatten([[1]])",
                "flatten(nested)",
                "flatten(numbers)",
                "count([1])",
                "words = words",
                "people = people",
                "reverse(people)",
                "numbers = numbers",
            ]);
            cases.push(once("copy partial", "for i in 1..100000 return partial"));
            cases.push(once(
                "copy a list",
                "for i in 1..100000 return count(append(numbers, i))",
            ));
            cases
        }
        "contexts" => calls(&[
            "get value({a: 1}, \"a\")",
            "get value(wide, \"k50000\")",
            "get entries({a: 1})",
            "get entries(record)",
            "get entries(empty)",
            "context([])",
            "context([{key: \"a\", value: 1}])",
            "context(entries)",
            "context put({}, \"a\", 1)",
            "context put(empty, \"\", 1)",
            "context put(record, \"k7\", 1)",
            "context put({a: {b: 1}}, [\"a\", \"b\"], 2)",
            "context merge([])",
            "context merge([empty, empty])",
            "context merge([{a: 1}, {b: 1}])",
            "context merge(records)",
            "context merge([record, record])",
            "record = record2",
            "records = records",
            "string(record)",
            "is(record, record2)",
        ]),
        "ranges" => calls(&[
            "before(1, 2)",
            "before(r, s)",
            "after(r, s)",
            "meets(r, s)",
            "met by(r, s)",
            "overlaps(r, s)",
            "overlaps before(r, s)",
            "overlaps after(r, s)",
            "finishes(a, r)",
            "finished by(r, a)",
            "includes(r, a)",
            "includes(r, r)",
            "during(r, r)",
            "starts(r, r)",
            "started by(r, r)",
            "coincides(r, r)",
            "coincides(a, a2)",
            "a in r",
            "r in r",
            "a in (r, s, r, s)",
            "overlaps(z, z)",
            "coincides(z, z)",
            "overlaps(t, t)",
            "is(r, r)",
            "string(r)",
            "[a..b]",
            "(< a)",
        ]),
        // The slowest of their kind, two at a time.
        "pairs" => {
            let slowest = [
                "a + far",
                "a - near",
                "p * q",
                "p ** 9223372036854775807",
                "sqrt(tiny)",
                "modulo(a, tiny)",
                "log(tiny)",
                "sum(a)",
                "matches(\"abc\", \"\\w\")",
                "{a: 1}",
            ];
            let mut pairs = Vec::new();
            for (i, a) in slowest.iter().enumerate() {
                for b in &slowest[i + 1..] {
                    pairs.push(several(&format!("{a} and {b}"), &[a, b], PER_ROUND));
                }
            }
            pairs
        }
        _ => Vec::new(),
    }
}

fn number(text: &str) -> Value {
    Value::from(text.parse::<agata_feel::Number>().expect("valid"))
}

fn list(items: impl IntoIterator<Item = Value>) -> Value {
    List::new(items).into()
}

fn record(tag: usize, keys: usize) -> Value {
    Context::new((0..keys).map(|k| (format!("k{k}").into(), Value::from((k + tag) as i64)))).into()
}

/// Variables that make operations expensive: 34 digits, the ends of the range
/// of numbers, zones with rules, and wide lists and contexts.
fn variables(names: &mut Names, limits: &Limits, now: &Now) -> Context {
    let digits = |i: usize| number(&format!("1.{:033}", i * 7_919_919 + 1));
    let mut all: Vec<(std::sync::Arc<str>, Value)> = vec![
        ("one".into(), Value::from(1)),
        ("two".into(), Value::from(2)),
        ("three".into(), Value::from(3)),
        ("a".into(), number("1.234567890123456789012345678901234")),
        ("a2".into(), number("1.234567890123456789012345678901234")),
        ("b".into(), number("9.876543210987654321098765432109877")),
        (
            "near".into(),
            number("9.876543210987654321098765432109877e-34"),
        ),
        (
            "far".into(),
            number("9.876543210987654321098765432109877e-69"),
        ),
        ("p".into(), number("1.000000000000000000000000000000001")),
        ("q".into(), number("0.9999999999999999999999999999999999")),
        ("whole".into(), number("9876543210987654321098765432109877")),
        (
            "big".into(),
            number("9.876543210987654321098765432109877e6143"),
        ),
        ("big1".into(), number("9.8e6143")),
        (
            "tiny".into(),
            number("9.876543210987654321098765432109877e-6110"),
        ),
        ("tiny1".into(), number("9.8e-6110")),
        (
            "numbers".into(),
            list((0..1_000).map(|i| digits(i * 7_919 % 1_000))),
        ),
        (
            "scales".into(),
            list((0..1_000).map(|i| {
                number(&format!(
                    "1.234567890123456789012345678901234e{}",
                    i * 12 - 6_000
                ))
            })),
        ),
        ("text".into(), "a".repeat(10_000).as_str().into()),
        (
            "needle".into(),
            format!("{}b", "a".repeat(5_000)).as_str().into(),
        ),
        ("greek".into(), "\u{390}".repeat(5_000).as_str().into()),
        ("sigmas".into(), "a\u{3a3}".repeat(3_000).as_str().into()),
        ("quotes".into(), "\"\\".repeat(5_000).as_str().into()),
        ("digits".into(), "7".repeat(10_000).as_str().into()),
        (
            "words".into(),
            list((0..1_000).map(|i| format!("word {i}").as_str().into())),
        ),
        (
            "people".into(),
            list((0..1_000).map(|i| {
                let name = format!("name {i}").as_str().into();
                Context::new([("name".into(), name), ("age".into(), Value::from(i))]).into()
            })),
        ),
        (
            "many".into(),
            list((0..200_000).map(|i| digits(i * 7_919 % 200_000))),
        ),
        (
            "many2".into(),
            list((0..200_000).map(|i| digits(i * 7_919 % 200_000))),
        ),
        (
            "many people".into(),
            list((0..200_000).map(|i| {
                let entry = |k: usize| (format!("name {k}").into(), Value::from((i * k) as i64));
                let entries = (0..8).map(entry).chain([("name".into(), Value::Null)]);
                Context::new(entries).into()
            })),
        ),
        ("nested".into(), list((0..1_000).map(|_| list([list([])])))),
        ("empty".into(), Context::new([]).into()),
        ("wide".into(), record(0, 100_000)),
        ("record".into(), record(0, 1_000)),
        ("record2".into(), record(0, 1_000)),
        ("records".into(), list((0..1_000).map(|i| record(i, 100)))),
        (
            "entries".into(),
            list((0..1_000).map(|i| {
                let key = Value::from(format!("k{i}").as_str());
                Context::new([("key".into(), key), ("value".into(), Value::from(i))]).into()
            })),
        ),
    ];
    names.insert("many people");
    for (name, source) in [
        ("day", "date(\"2026-01-31\")"),
        ("day2", "date(\"9998-12-30\")"),
        ("clock", "time(\"10:00:00.123456789+13:45\")"),
        ("dt", "date and time(\"2026-01-31T10:00:00\")"),
        ("dt2", "date and time(\"9998-01-31T10:00:00\")"),
        ("span", "duration(\"P9DT23H59M59.999999999S\")"),
        ("months", "duration(\"P9Y7M\")"),
        (
            "far zoned",
            "date and time(\"9980-07-22T10:00:00@Pacific/Chatham\")",
        ),
        (
            "near zoned",
            "date and time(\"1980-07-22T10:00:00@Europe/Berlin\")",
        ),
        ("zoned time", "time(\"10:00:00@Asia/Calcutta\")"),
        ("zoned time2", "time(\"10:00:00@Asia/Kolkata\")"),
        (
            "r",
            "[1.234567890123456789012345678901234..9.876543210987654321098765432109877]",
        ),
        ("s", "[1.2..9.8]"),
        ("t", "[\"a\"..\"b\"]"),
        (
            "z",
            "[@\"1980-07-22T10:00:00@Europe/Berlin\"..@\"9980-07-22T10:00:00@Pacific/Chatham\"]",
        ),
        (
            "undecided",
            "append(for i in 1..999 return [@\"2026-07-22T10:00:00Z\"..@\"2026-07-23T10:00:00Z\"], \
             @\"2026-01-31T10:00:00\")",
        ),
        (
            "mostly undecided",
            "append(for i in 1..32 return [@\"2026-07-22T10:00:00Z\"..@\"2026-07-23T10:00:00Z\"], \
             @\"2026-01-31T10:00:00\")",
        ),
    ] {
        names.insert(name);
        let cx = EvalContext {
            variables: &Context::new([]),
            limits,
            now,
        };
        let value = compile(source, &Names::default(), limits)
            .expect("compiles")
            .evaluate(&cx)
            .expect("within the limits");
        assert!(value.warnings.is_empty(), "{name}: {:?}", value.warnings);
        all.push((name.into(), value.value));
    }
    Context::new(all)
}

/// Runs one group, or `all`, and prints the slowest cases and pairs of them.
pub fn run(wanted: &str) {
    let limits = Limits::default();
    let zone: DefaultZone = "Z".parse().expect("valid");
    let now = Now::new(0, 0, &zone).expect("valid");
    let mut names = Names::default();
    let variables = variables(&mut names, &limits, &now);
    let cx = EvalContext {
        variables: &variables,
        limits: &limits,
        now: &now,
    };
    let measure = |case: &Case| -> (Duration, String) {
        let expr = match compile(&case.source, &names, &limits) {
            Ok(expr) => expr,
            Err(e) => panic!("{}: {e}", case.name),
        };
        let mut best = Duration::MAX;
        let mut end = String::new();
        for _ in 0..RUNS {
            let start = Instant::now();
            let result = black_box(expr.evaluate(&cx));
            best = best.min(start.elapsed());
            end = match result {
                Err(LimitExceeded::Steps) => String::new(),
                Err(other) => format!(" ({other})"),
                Ok(_) => " (ends before the limit)".to_owned(),
            };
        }
        (best, end)
    };
    for group in GROUPS.iter().filter(|g| wanted == "all" || wanted == **g) {
        let mut results: Vec<_> = cases(group)
            .into_iter()
            .map(|case| (measure(&case), case))
            .collect();
        results.sort_by_key(|((time, _), _)| std::cmp::Reverse(*time));
        println!("## {group}");
        for ((time, end), case) in &results {
            println!("{:>6} ms  {}{end}", time.as_millis(), case.name);
        }
    }
}

/// Expressions of the greatest allowed length: what they repeat, then what
/// comes before and after.
fn longest() -> Vec<Case> {
    let mut cases: Vec<_> = [
        ("numbers", "1,", "[", "1]"),
        ("operators", "1+", "", "1"),
        ("comparisons", "1=1 and ", "", "true"),
        ("signs and parentheses", "(-1),", "[", "1]"),
        ("empty lists", "[],", "[", "1]"),
        ("empty contexts", "{},", "[", "1]"),
        ("small contexts", "{a:1},", "[", "1]"),
        ("paths", ".b", "a", ""),
        ("filters", "[1]", "a", ""),
        ("ranges", "[1..2],", "[", "1]"),
        ("strings", "\"\",", "[", "1]"),
        ("escapes", "\\n", "\"", "\""),
        ("comments", "/**/", "", "1"),
        ("variables", "a,", "[", "1]"),
        ("quoted names", "`a`,", "[", "1]"),
        ("calls", "abs(1),", "[", "1]"),
        ("named calls", "abs(n:1),", "[", "1]"),
        (
            "named calls of many parameters",
            "string join(list:1,delimiter:1,prefix:1,suffix:1),",
            "[",
            "1]",
        ),
        ("many arguments", "1,", "min(", "1)"),
        ("tests", "<1,", "1 in (", "1)"),
        ("types", "1 instance of list<number>,", "[", "1]"),
        ("conditions", "if a then b else c,", "[", "1]"),
        ("loops", "for x in y return x,", "[", "1]"),
        ("dates", "@\"2026-12-22\",", "[", "1]"),
        (
            "times in a zone",
            "@\"9998-07-22T10:00:00@Pacific/Chatham\",",
            "[",
            "1]",
        ),
        ("durations", "@\"P1D\",", "[", "1]"),
    ]
    .into_iter()
    .map(|(name, unit, before, after)| {
        let times = (65_536 - before.len() - after.len()) / unit.len();
        once(name, &format!("{before}{}{after}", unit.repeat(times)))
    })
    .collect();
    let numbered = |unit: &dyn Fn(usize) -> String, before: &str, after: &str| {
        let mut source = before.to_owned();
        for i in 0.. {
            let next = unit(i);
            if source.len() + next.len() + after.len() > 65_536 {
                break;
            }
            source.push_str(&next);
        }
        source + after
    };
    cases.extend([
        once(
            "different keys",
            &numbered(&|i| format!("a{i}:1,"), "{", "b:1}"),
        ),
        once(
            "keys of two words",
            &numbered(&|i| format!("a {i}:1,"), "{", "b:1}"),
        ),
        once(
            "keys with one beginning, then one name",
            &numbered(&|i| format!("a b {i}:a b {i},"), "{c 1:1,", "b:1}"),
        ),
        once(
            "loop variables",
            &numbered(&|i| format!("a{i} in b,"), "for ", "c in b return 1"),
        ),
        once(
            "words in a row",
            &numbered(&|_| "a ".to_owned(), "{", ":1}"),
        ),
        once("a long key", &format!("{{{}:1}}", "a".repeat(65_000))),
        once("one string", &format!("\"{}\"", "a".repeat(65_000))),
        once("one number", &"7".repeat(65_000)),
        once("one fraction", &format!("0.{}1", "0".repeat(65_000))),
    ]);
    cases
}

/// Compiles the longest expressions, also those that are rejected.
pub fn compiling() {
    let (names, limits) = (Names::default(), Limits::default());
    let mut results: Vec<_> = longest()
        .into_iter()
        .map(|case| {
            let mut best = Duration::MAX;
            let mut end = String::new();
            for _ in 0..RUNS {
                let start = Instant::now();
                let result = black_box(compile(&case.source, &names, &limits));
                best = best.min(start.elapsed());
                end = result
                    .err()
                    .map(|e| format!(" ({})", e.message))
                    .unwrap_or_default();
            }
            (best, format!("{}{end}", case.name))
        })
        .collect();
    results.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    println!("## compiling");
    for (time, name) in results {
        println!("{:>8.2} ms  {name}", time.as_secs_f64() * 1000.0);
    }
}

/// The resident memory in KiB that `/proc/self/status` shows, on Linux.
fn memory(field: &str) -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with(field))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Lists of the greatest weight: what is in them, the element and how many.
const LARGEST: &[(&str, &str, u32)] = &[
    ("numbers", "x", 250_000),
    ("numbers of 34 digits", "x / 7", 200_000),
    ("empty lists", "[]", 250_000),
    ("lists of one", "[x]", 120_000),
    ("empty contexts", "{}", 250_000),
    ("contexts of one", "{a: x}", 80_000),
    ("nested contexts", "{a: {a: {a: x}}}", 25_000),
    ("ranges", "[x..x]", 80_000),
    ("short strings", "string(x)", 100_000),
    (
        "dates in a zone",
        "@\"2026-12-22T10:00:00@Europe/Berlin\"",
        250_000,
    ),
    ("entries", "get entries({a: x})", 20_000),
];

/// How much memory an evaluation takes at its peak for one value of the
/// greatest weight, and for as many of them at the same time as the steps
/// allow. Each runs in a process of its own, which has its own peak.
pub fn peaks() {
    println!("## memory");
    for case in 0..LARGEST.len() {
        for copies in ["1", "20"] {
            let run = std::env::current_exe().and_then(|bench| {
                std::process::Command::new(bench)
                    .args(["memory", &case.to_string(), copies])
                    .status()
            });
            if let Err(e) = run {
                println!("cannot start a process: {e}");
            }
        }
    }
}

pub fn peak(case: &str, copies: &str) {
    let case = case.parse().ok().and_then(|i: usize| LARGEST.get(i));
    let (Some((name, element, count)), Ok(copies)) = (case, copies.parse::<usize>()) else {
        return println!("no such case");
    };
    let limits = Limits::default();
    let zone: DefaultZone = "Z".parse().expect("valid");
    let now = Now::new(0, 0, &zone).expect("valid");
    let list = format!("for x in 1..{count} return {element}");
    let source = format!("min({})", vec![list; copies].join(", "));
    let expr = compile(&source, &Names::default(), &limits).expect("compiles");
    let before = memory("VmRSS:").unwrap_or(0);
    let result = black_box(expr.evaluate(&EvalContext {
        variables: &Context::new([]),
        limits: &limits,
        now: &now,
    }));
    let end = result.err().map(|e| format!(" ({e})")).unwrap_or_default();
    let peak = memory("VmHWM:").unwrap_or(0).saturating_sub(before) / 1024;
    println!("{peak:>5} MiB  {copies:>2} x {count} {name}{end}");
}

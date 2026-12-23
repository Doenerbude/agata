//! Samples of the stored form of variables (ADR-0065). Databases have such rows,
//! so a sample is never changed or removed. Add new ones at the end.

use agata_engine::variable::VariableValue as V;

fn text(text: &str) -> V {
    V::String(text.into())
}

fn object(entries: Vec<(&str, V)>) -> V {
    let entries = entries.into_iter();
    V::Object(entries.map(|(key, value)| (key.into(), value)).collect())
}

/// Each variable with its columns `type` and `value`.
pub fn samples() -> Vec<(V, &'static str, &'static str)> {
    vec![
        (V::Null, "null", "null"),
        (V::Bool(true), "bool", "true"),
        (V::Bool(false), "bool", "false"),
        (text(""), "string", r#""""#),
        (
            text("a \"b\" \\ / \n\t\u{1}\u{1f}\u{7f} é 😀 \u{2028}"),
            "string",
            "\"a \\\"b\\\" \\\\ / \\u000a\\u0009\\u0001\\u001f\u{7f} é 😀 \u{2028}\"",
        ),
        (V::Integer(0), "number", "0"),
        (V::Integer(i64::MAX), "number", "9223372036854775807"),
        (V::Integer(i64::MIN), "number", "-9223372036854775808"),
        (V::Double(1.5), "number", "1.5"),
        (V::Double(-0.1), "number", "-0.1"),
        // Whole numbers that fit `i64` have a point, so they stay an `f64`.
        (V::Double(0.0), "number", "0.0"),
        (V::Double(5.0), "number", "5.0"),
        (V::Double(1e16), "number", "10000000000000000.0"),
        (
            V::Double(9_223_372_036_854_775_808.0),
            "number",
            "9223372036854776000.0",
        ),
        (V::Double(1e19), "number", "1e19"),
        (V::Double(1e300), "number", "1e300"),
        (V::Double(f64::MAX), "number", "1.7976931348623157e308"),
        (
            V::Double(f64::MIN_POSITIVE),
            "number",
            "2.2250738585072014e-308",
        ),
        (V::Double(5e-324), "number", "5e-324"),
        (
            V::Decimal("0.1234567890123456789012345678901234".into()),
            "decimal",
            r#""0.1234567890123456789012345678901234""#,
        ),
        (V::Decimal("1.10".into()), "decimal", r#""1.10""#),
        (V::Date("2026-12-23".into()), "date", r#""2026-12-23""#),
        (
            V::DateTime("2026-07-01T10:00:00+02:00".into()),
            "datetime",
            r#""2026-07-01T10:00:00+02:00""#,
        ),
        (V::List(vec![]), "json", "[]"),
        (V::Object(vec![]), "json", r#"{"object":[]}"#),
        (
            V::List(vec![
                V::Null,
                V::Bool(true),
                text("x"),
                V::Integer(1),
                V::Double(1e300),
                V::Decimal("12345678901234567890.5".into()),
                V::Date("2026-12-23".into()),
                V::DateTime("2026-12-23T08:00:00".into()),
                V::List(vec![V::List(vec![])]),
                V::Object(vec![]),
            ]),
            "json",
            r#"[null,true,"x",1,1e300,{"decimal":"12345678901234567890.5"},{"date":"2026-12-23"},{"datetime":"2026-12-23T08:00:00"},[[]],{"object":[]}]"#,
        ),
        // The order of keys, and keys that `jsonb` would sort or that look like tags.
        (
            object(vec![
                ("zz", V::Integer(1)),
                ("a", V::Integer(2)),
                ("", V::Null),
                ("\"", V::Null),
                ("object", V::List(vec![])),
                ("decimal", text("1")),
                ("date", object(vec![("date", text("2026-12-23"))])),
                ("datetime", V::Date("2026-12-23".into())),
            ]),
            "json",
            r#"{"object":[["zz",1],["a",2],["",null],["\"",null],["object",[]],["decimal","1"],["date",{"object":[["date","2026-12-23"]]}],["datetime",{"date":"2026-12-23"}]]}"#,
        ),
        (
            object(vec![("object", object(vec![("object", V::Null)]))]),
            "json",
            r#"{"object":[["object",{"object":[["object",null]]}]]}"#,
        ),
    ]
}

//! The variables of clients as JSON (ADR-0065 points 3 to 6, VAR-1, NFR-15).

use std::collections::BTreeMap;

use agata_engine::core::CommandLimits;
use agata_engine::expr::ExprOptions;
use agata_engine::feel::{LimitExceeded, Limits};
use agata_engine::variable::{
    ClientError, JsonError, Numbers, ReadBudget, Variable, VariableError, VariableValue as V,
    read_variables,
};
use serde_json::json;

fn read(json: &str) -> Result<BTreeMap<String, Variable>, ClientError> {
    read_variables(
        json,
        &ExprOptions::default(),
        &mut ReadBudget::new(CommandLimits::default().max_written),
    )
}

/// The variable `x` with these fields.
fn read_x(fields: &str) -> Result<V, ClientError> {
    let variables = read(&format!("{{\"x\": {fields}}}"))?;
    assert_eq!(variables.len(), 1);
    Ok(V::clone(variables["x"].stored()))
}

fn written(value: V, numbers: Numbers) -> String {
    let variable = Variable::new(value, &Limits::default()).expect("a valid value");
    serde_json::to_string(&variable.to_client(numbers)).expect("JSON")
}

fn text(text: &str) -> V {
    V::String(text.into())
}

/// Both directions, with and without the type.
#[test]
fn plain_json_and_back() {
    let object = V::Object(vec![
        ("z".into(), V::Integer(1)),
        ("a".into(), V::List(vec![V::Null, V::Double(0.5)])),
        ("object".into(), V::Object(vec![])),
    ]);
    for (value, kind, json) in [
        (V::Null, "null", "null"),
        (V::Bool(true), "bool", "true"),
        (text("a\"\u{1}é"), "string", r#""a\"\u0001é""#),
        (text("2026-12-23"), "string", r#""2026-12-23""#),
        (V::Integer(i64::MIN), "number", "-9223372036854775808"),
        (V::Integer(i64::MAX), "number", "9223372036854775807"),
        (V::Double(1.25), "number", "1.25"),
        (V::Double(1e300), "number", "1e300"),
        (V::List(vec![]), "json", "[]"),
        (object, "json", r#"{"z":1,"a":[null,0.5],"object":{}}"#),
    ] {
        let fields = format!(r#"{{"type":"{kind}","value":{json}}}"#);
        assert_eq!(read_x(&fields).expect(json), value, "{json}");
        let untyped = format!(r#" {{ "value" : {json} }} "#);
        assert_eq!(read_x(&untyped).expect(json), value, "{json}");
        let turned = format!(r#"{{"value":{json},"type":"{kind}","converted":true}}"#);
        assert_eq!(read_x(&turned).expect(json), value, "{json}");
        let back: serde_json::Value =
            serde_json::from_str(&written(value, Numbers::Json)).expect("JSON");
        let sent: serde_json::Value = serde_json::from_str(&fields).expect("JSON");
        assert_eq!(back, sent);
    }
}

#[test]
fn decimals_and_dates_are_text() {
    for (value, kind, content) in [
        (V::Decimal("0.10".into()), "decimal", "0.10"),
        (V::Date("2026-12-23".into()), "date", "2026-12-23"),
        (
            V::DateTime("2026-12-23T08:00:00+01:00".into()),
            "datetime",
            "2026-12-23T08:00:00+01:00",
        ),
    ] {
        let fields = format!(r#"{{"type":"{kind}","value":"{content}"}}"#);
        assert_eq!(read_x(&fields).expect(kind), value);
        assert_eq!(written(value, Numbers::Json), fields);
    }
}

/// ADR-0034: whether a number is a `decimal` depends on its value.
#[test]
fn numbers_are_not_rounded() {
    let digits = "1234567890.123456789012345678901234";
    for (json, value) in [
        (digits, V::Decimal(digits.into())),
        (
            "9223372036854775809",
            V::Decimal("9223372036854775809".into()),
        ),
        ("1.0", V::Integer(1)),
        ("1E+2", V::Integer(100)),
        ("-0.0", V::Integer(0)),
        ("0.1", V::Double(0.1)),
    ] {
        let fields = format!(r#"{{"value":{json}}}"#);
        assert_eq!(read_x(&fields).expect(json), value, "{json}");
        let nested = format!(r#"{{"value":[{{"k":{json}}}]}}"#);
        let expected = V::List(vec![V::Object(vec![("k".into(), value)])]);
        assert_eq!(read_x(&nested).expect(json), expected, "{json}");
    }
    for json in [&format!("{digits}5"), "1e99999", "1e-99999"] {
        let error = read_x(&format!(r#"{{"value":{json}}}"#)).expect_err(json);
        assert!(error.to_string().contains("34 digits"), "{error}");
    }
}

#[test]
fn nested_types_are_converted() {
    let value = V::List(vec![
        V::Decimal("12345678901234567890.5".into()),
        V::Object(vec![("d".into(), V::Date("2026-12-23".into()))]),
        V::Integer(1),
    ]);
    assert_eq!(
        written(value.clone(), Numbers::Json),
        r#"{"type":"json","value":["12345678901234567890.5",{"d":"2026-12-23"},1],"converted":true}"#
    );
    assert_eq!(
        written(value, Numbers::Text),
        r#"{"type":"json","value":["12345678901234567890.5",{"d":"2026-12-23"},"1"],"converted":true}"#
    );
    let date_time = V::DateTime("2026-12-23T08:00:00".into());
    let deep = V::Object(vec![("a".into(), V::List(vec![date_time]))]);
    assert!(written(deep, Numbers::Json).ends_with(r#","converted":true}"#));
    // Alone, the type says what it is.
    let alone = V::Decimal("1".into());
    assert!(!written(alone, Numbers::Json).contains("converted"));
}

#[test]
fn numbers_can_be_text() {
    let whole = 9_007_199_254_740_993;
    for (value, json) in [
        (
            V::Integer(whole),
            r#"{"type":"number","value":"9007199254740993"}"#,
        ),
        (V::Double(1.5), r#"{"type":"number","value":"1.5"}"#),
        (V::Double(-0.0), r#"{"type":"number","value":"0"}"#),
        (
            V::Decimal("1.5".into()),
            r#"{"type":"decimal","value":"1.5"}"#,
        ),
        // Asked for, so it is not marked.
        (
            V::List(vec![V::Object(vec![("k".into(), V::Integer(whole))])]),
            r#"{"type":"json","value":[{"k":"9007199254740993"}]}"#,
        ),
        (V::Bool(true), r#"{"type":"bool","value":true}"#),
    ] {
        assert_eq!(written(value, Numbers::Text), json);
    }
    let zero: serde_json::Value =
        serde_json::from_str(&written(V::Double(-0.0), Numbers::Json)).expect("JSON");
    assert_eq!(zero["value"].as_f64().map(f64::to_bits), Some(0));
}

#[test]
fn a_type_must_fit_its_value() {
    for (kind, json) in [
        ("null", "0"),
        ("bool", "1"),
        ("bool", "null"),
        ("string", "1"),
        ("number", "\"1\""),
        ("number", "12345678901234567890.5"),
        ("decimal", "1.5"),
        ("decimal", "\"x\""),
        ("date", "\"2026-02-30\""),
        ("date", "20260101"),
        ("datetime", "\"2026-01-01\""),
        ("json", "\"x\""),
        ("json", "null"),
        ("String", "\"x\""),
        ("bytes-ref", "\"x\""),
    ] {
        let error = read_x(&format!(r#"{{"value":{json},"type":"{kind}"}}"#)).expect_err(json);
        assert_eq!(error.variable.as_deref(), Some("x"));
        let message = error.to_string();
        assert!(
            message.starts_with("the variable 'x' cannot be used: "),
            "{message}"
        );
        assert!(!message.contains(json), "{message}");
    }
}

#[test]
fn other_shapes_are_errors() {
    for (json, problem) in [
        ("", "not valid JSON"),
        ("{", "not valid JSON"),
        ("{} {}", "not valid JSON"),
        ("[]", "not a JSON object"),
        ("null", "not a JSON object"),
        (r#"{"x":1}"#, "not a JSON object"),
        (r#"{"x":{}}"#, "'value' is missing"),
        (r#"{"x":{"type":"null"}}"#, "'value' is missing"),
        (r#"{"x":{"type":null,"value":1}}"#, "type is unknown"),
        (r#"{"x":{"typ":"date","value":""}}"#, "'typ' is unknown"),
        (r#"{"x":{"value":1,"converted":1}}"#, "'converted'"),
        (r#"{"x":{"value":1,"value":1}}"#, "same key twice"),
        (
            r#"{"x":{"value":1,"\u0074ype":"number","type":"number"}}"#,
            "same key twice",
        ),
        (
            r#"{"x":{"value":1},"\u0078":{"value":1}}"#,
            "same key twice",
        ),
        (r#"{"x":{"value":{"a":1,"a":2}}}"#, "same key twice"),
        (r#"{"x":{"value":"\ud800"}}"#, "not valid JSON"),
        (r#"{"x":{"value":"\u0000"}}"#, "U+0000"),
        (r#"{"x":{"value":[{"\u0000":1}]}}"#, "U+0000"),
        (r#"{"x\u0000":{"value":1}}"#, "control or invisible"),
        (r#"{"":{"value":1}}"#, "empty"),
    ] {
        let error = read(json).expect_err(json).to_string();
        assert!(error.contains(problem), "{json}: {error}");
    }
    assert!(read(" { } ").expect("no variables").is_empty());
}

/// Names come from outside, so they are quoted and shortened.
#[test]
fn messages_have_short_names_and_no_values() {
    let long = "n".repeat(5_000);
    let error = read(&json!({ &long: { "value": "secret" } }).to_string()).expect_err("too long");
    assert!(matches!(error.cause, JsonError::Name(_)));
    assert!(error.to_string().len() < 400, "{error}");
    let error = read(&json!({ "x": { &long: "secret" } }).to_string()).expect_err("unknown");
    assert!(error.to_string().len() < 400, "{error}");
    let error = read("{\"a\\u001b[31m\": {\"value\": \"\\u0000secret\"}}").expect_err("NUL");
    let shown = format!("{error} {error:?}");
    assert!(
        !shown.contains("secret") && !shown.contains('\u{1b}'),
        "{shown}"
    );
}

/// Exactly as in the engine: what is refused here would be refused there, too.
#[test]
fn sizes_are_limited() {
    let read_with = |json: &str, max_variable_size, max_written| {
        let options = ExprOptions {
            max_variable_size,
            ..ExprOptions::default()
        };
        read_variables(json, &options, &mut ReadBudget::new(max_written))
    };
    for content in [
        json!("a\u{1}\"é"),
        json!([1, 2.5, null, true]),
        json!({ "key": ["x".repeat(100)], "other": {} }),
    ] {
        let json = json!({ "name": { "value": content } }).to_string();
        let variables = read_with(&json, usize::MAX, usize::MAX).expect("no limit");
        let variable = &variables["name"];
        // Once for its row and once for its history.
        let (size, written) = (variable.size(), 2 * variable.written("name"));
        assert!(read_with(&json, size, written).is_ok(), "{json}");
        let error = read_with(&json, size - 1, written).expect_err("too large");
        assert!(matches!(
            error.cause,
            JsonError::Variable(VariableError::TooLarge { .. })
        ));
        let error = read_with(&json, size, written - 1).expect_err("too much");
        assert!(matches!(error.cause, JsonError::TooMuchWritten { max } if max == written - 1));
    }
    // All variables share the bytes of the command.
    let two = r#"{"a":{"value":1},"b":{"value":1}}"#;
    assert!(read_with(two, 100, 2 * 65 * 2).is_ok());
    let error = read_with(two, 100, 2 * 65 * 2 - 1).expect_err("too much");
    assert_eq!(error.variable.as_deref(), Some("b"));
}

/// The result and the local variables of a task belong to one command.
#[test]
fn several_objects_share_a_budget() {
    let options = ExprOptions::default();
    let both = |max_written| {
        let mut budget = ReadBudget::new(max_written);
        let json = r#"{"a":{"value":1}}"#;
        read_variables(json, &options, &mut budget)?;
        read_variables(json, &options, &mut budget)
    };
    assert!(both(2 * 65 * 2).is_ok());
    let error = both(2 * 65 * 2 - 1).expect_err("too much");
    assert!(matches!(
        error.cause,
        JsonError::TooMuchWritten { max: 259 }
    ));
}

/// A public contract: easier to relax than to tighten.
#[test]
fn a_decimal_is_written_as_a_json_number() {
    let read = |text: &str| {
        let fields = json!({ "type": "decimal", "value": text }).to_string();
        read_x(&fields)
    };
    for text in ["0", "-0.10", "1e3", "1.5E-3", "12345678901234567890.5"] {
        assert_eq!(read(text).expect(text), V::Decimal(text.into()));
    }
    for text in [
        "", "-", "+1", "+.5", ".5", "5.", "007", "-01", "1e", " 1", "1 ", "1 2", "0x1", "1_0",
        "null", "[1]", "NaN", "1,5", "1\n",
    ] {
        let error = read(text).expect_err(text);
        assert!(
            matches!(
                error.cause,
                JsonError::Variable(VariableError::InvalidDecimal)
            ),
            "{text}: {error}"
        );
    }
}

/// What a client gets with `numbers=text` is not what it may send.
#[test]
fn numbers_as_text_do_not_return() {
    let alone = written(V::Integer(5), Numbers::Text);
    let error = read_x(&alone).expect_err("a text is no number");
    assert!(matches!(error.cause, JsonError::WrongType("number")));
    let nested = written(V::List(vec![V::Integer(5)]), Numbers::Text);
    assert_eq!(read_x(&nested).expect("JSON"), V::List(vec![text("5")]));
}

#[test]
fn the_depth_is_limited() {
    let max = Limits::default().max_value_depth as usize;
    for (open, close) in [("[", "]"), ("{\"k\":", "}")] {
        let nested = |n| format!(r#"{{"value":{}1{}}}"#, open.repeat(n), close.repeat(n));
        read_x(&nested(max)).expect("not too deep");
        for n in [max + 1, 100_000] {
            let error = read_x(&nested(n)).expect_err("too deep");
            assert!(matches!(
                error.cause,
                JsonError::Variable(VariableError::Limit(LimitExceeded::ValueDepth))
            ));
        }
    }
}

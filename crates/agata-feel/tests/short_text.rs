//! The text of a value for people, with a limit (ADR-0073).

use agata_feel::{Context, DefaultZone, EvalContext, Limits, Names, Now, Value, compile};

fn evaluate(source: &str) -> Value {
    let limits = Limits::default();
    let expr = compile(source, &Names::default(), &limits).expect(source);
    let zone: DefaultZone = "Z".parse().unwrap();
    let now = Now::new(1_700_000_000, 0, &zone).unwrap();
    let variables = Context::new([]);
    let cx = EvalContext {
        variables: &variables,
        limits: &limits,
        now: &now,
    };
    expr.evaluate(&cx).expect(source).value
}

fn short(source: &str, max: usize) -> Option<(String, bool)> {
    evaluate(source).short_text(max)
}

#[test]
fn it_is_the_text_of_the_function_string() {
    for source in [
        r#""a \"b\"""#,
        "1.50",
        "true",
        r#"date("2026-02-01")"#,
        r#"date and time("2026-02-01T10:00:00+01:00")"#,
        r#"time("10:00:00")"#,
        r#"duration("P1DT2H")"#,
        r#"duration("P1Y2M")"#,
        r#"[1, "a\nb", null, [true]]"#,
        r#"{a: 1, "b c": date("2026-02-01")}"#,
        "[1..5)",
    ] {
        let Value::String(expected) = evaluate(&format!("string({source})")) else {
            panic!("{source}");
        };
        let expected = Some((expected.to_string(), false));
        assert_eq!(short(source, 1000), expected, "{source}");
    }
    assert_eq!(short("null", 10), None);
}

#[test]
fn it_ends_at_the_limit_between_two_characters() {
    let cut = |text: &str| Some((text.to_owned(), true));
    assert_eq!(short(r#""abc""#, 3), Some(("abc".into(), false)));
    assert_eq!(short(r#""abcd""#, 3), cut("abc"));
    assert_eq!(short(r#""aéé""#, 4), cut("aé"));
    assert_eq!(short("123456", 3), cut("123"));
    assert_eq!(short(r#"["abc", 2]"#, 4), cut("[\"ab"));
    assert_eq!(short(r#"["ab", 2]"#, 6), cut("[\"ab\","));
    assert_eq!(short(r#""a""#, 0), cut(""));
}

#[test]
fn a_large_string_inside_is_cut_as_well() {
    let long = r#"string join(for i in 1..50000 return "é\n")"#;
    for (source, start) in [
        (format!("[{long}]"), "[\""),
        (format!("{{a: {long}}}"), "{\"a\": \""),
    ] {
        let value = evaluate(&source);
        for max in 0..60 {
            let (text, is_cut) = value.short_text(max).unwrap();
            let whole = format!("{start}{}", "é\\n".repeat(20));
            assert!(
                is_cut && text.len() <= max && max - text.len() < 2,
                "{max}: {text}"
            );
            assert!(whole.starts_with(&text), "{max}: {text}");
        }
    }
}

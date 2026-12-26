//! `matches`, `replace` and `split` (DMN 1.3 §10.3.4, DMN-2) and their limits
//! (NFR-15, ADR-0037). Patterns have the syntax of XPath and XQuery.

use agata_feel::{
    Context, DefaultZone, EvalContext, Evaluated, LimitExceeded, Limits, Names, Now, Value,
    WarningKind, compile,
};

fn evaluate(
    source: &str,
    variables: &Context,
    limits: &Limits,
) -> Result<Evaluated, LimitExceeded> {
    let now = Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap();
    compile(source, &Names::default(), limits)
        .unwrap_or_else(|e| panic!("{source}: {e} at {:?}", e.span))
        .evaluate(&EvalContext {
            variables,
            limits,
            now: &now,
        })
}

fn run(source: &str) -> Evaluated {
    evaluate(source, &Context::new([]), &Limits::default()).unwrap()
}

/// Each source has the value of its expected expression, without warnings.
#[track_caller]
fn gives(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let result = run(source);
        assert_eq!(result.warnings, [], "{source}");
        assert_eq!(result.value, run(expected).value, "{source}");
    }
}

#[track_caller]
fn matching(cases: &[&str]) {
    for source in cases {
        gives(&[(source, "true")]);
    }
}

#[track_caller]
fn not_matching(cases: &[&str]) {
    for source in cases {
        gives(&[(source, "false")]);
    }
}

/// Each source is `null` with one warning of this kind.
#[track_caller]
fn warns(kind: WarningKind, sources: &[&str]) {
    for source in sources {
        let result = run(source);
        assert_eq!(result.value, Value::Null, "{source}");
        let kinds: Vec<_> = result.warnings.iter().map(|w| w.kind).collect();
        assert_eq!(kinds, [kind], "{source}");
    }
}

/// The evaluation of `source` with the string variable `text`.
fn with_text(source: &str, text: &str, limits: &Limits) -> Result<Value, LimitExceeded> {
    let variables = Context::new([("text".into(), Value::from(text))]);
    evaluate(source, &variables, limits).map(|e| e.value)
}

#[test]
fn matches_searches_anywhere() {
    matching(&[
        r#"matches("foobar", "ob")"#,
        r#"matches("foobar", "^fo*b")"#,
        r#"matches("", "")"#,
        r#"matches(input: "a", pattern: "a", flags: "")"#,
        r#"matches("a€🐎b", "^a..b$")"#,
    ]);
    not_matching(&[r#"matches("foobar", "^bar")"#, r#"matches("", "a")"#]);
    warns(
        WarningKind::TypeMismatch,
        &[
            r#"matches(null, "a")"#,
            r#"matches("a", null)"#,
            r#"matches("a", "a", 1)"#,
        ],
    );
}

#[test]
fn flags() {
    matching(&[
        r#"matches("FooBar", "foo", "i")"#,
        r#"matches("\u212A", "k", "i")"#,
        r#"matches("a\nb", "a.b", "s")"#,
        r#"matches("a\rb", "a.b", "s")"#,
        r#"matches("a\nb", "^b$", "m")"#,
        r#"matches("abc", " a b\n c ", "x")"#,
        r#"matches("a b", "a[ ]b", "x")"#,
        r#"matches("ab", "\\p{ L u }?a", "x")"#,
        r#"matches("A\nB", "a.b", "smix")"#,
        r#"matches("x", "[^y]", "ii")"#,
    ]);
    not_matching(&[
        r#"matches("a\nb", "a.b")"#,
        // XML Schema leaves out both line breaks.
        r#"matches("a\rb", "a.b")"#,
        r#"matches("a\nb", "^b$")"#,
        r#"matches("Q", "[^q]", "i")"#,
        // Category escapes do not follow the flag `i`.
        r#"matches("a", "\p{Lu}", "i")"#,
        r#"matches("A", "\P{Lu}", "i")"#,
        r#"matches("a b", "a b", "x")"#,
    ]);
    warns(
        WarningKind::NoResult,
        &[
            r#"matches("a", "a", "q")"#,
            r#"matches("a", "a", "U")"#,
            r#"matches("a", "[\p{Lu}]", "i")"#,
            // XPath has no line after a final line break, `regex` has one.
            r#"matches("a\n", "^$", "m")"#,
        ],
    );
}

#[test]
fn character_classes_are_those_of_xml_schema() {
    matching(&[
        r#"matches("\t", "^\s$")"#,
        r#"matches("\u00A0", "^\S$")"#,
        r#"matches("٣", "^\d$")"#,
        r#"matches("x", "^\D$")"#,
        r#"matches("é+", "^\w\w$")"#,
        r#"matches("_", "^\W$")"#,
        r#"matches("_a:b-1.c", "^\i\c*$")"#,
        r#"matches("1", "^\I$")"#,
        r#"matches(" ", "^\C$")"#,
        r#"matches("A", "^\p{Lu}\P{Ll}?$")"#,
        r#"matches("b", "^[a-z-[aeiou]]$")"#,
        r#"matches("5", "^[^a-z-[aeiou]]$")"#,
        r#"matches("e", "^[a-z-[a-z-[e]]]$")"#,
        r#"matches("-", "^[-a]$")"#,
        r#"matches("-", "^[a-]$")"#,
        r#"matches("&&~", "^[&&][&][~]$")"#,
        r#"matches("7", "^[\d\s]$")"#,
        r#"matches(".|^?*+{}()[]$-", "^\.\|\^\?\*\+\{\}\(\)\[\]\$\-$")"#,
        r#"matches("a#b c", "^a#b c$")"#,
    ]);
    not_matching(&[
        r#"matches("\u00A0", "\s")"#,
        r#"matches("_", "\w")"#,
        r#"matches("a", "^[a-z-[aeiou]]$")"#,
        r#"matches("a", "^[^a-z-[0-9]]$")"#,
    ]);
}

#[test]
fn syntax_that_xpath_does_not_have_is_null() {
    for pattern in [
        r"\b",
        r"\A",
        r"\z",
        r"\x41",
        r"\\u0041",
        r"\q",
        r"\\",
        "(?i)a",
        "(?=a)",
        "(?P<n>a)",
        "a**",
        "a++",
        "*a",
        "a{,2}",
        "a{2,1}",
        "a{x}",
        "a{",
        "}",
        "]",
        "(",
        ")",
        "[",
        "[]",
        "[^]",
        "[a-",
        "[z-a]",
        "[[a]",
        "[a-z-b]",
        r"[\d-z]",
        "[a--[b]]c]",
        r"\p{Greek}",
        r"\p{IsGreek}",
        r"\pL",
        r"[\1]",
        "a|*",
    ] {
        let source = format!(r#"matches("a", "{pattern}")"#);
        warns(WarningKind::NoResult, &[&source]);
    }
}

#[test]
fn back_references_are_null_with_a_warning() {
    for source in [
        r#"matches("aa", "(a)\1")"#,
        r#"replace("aa", "(a)\1", "b")"#,
        r#"split("aa", "(a)\1")"#,
    ] {
        let result = run(source);
        assert_eq!(result.value, Value::Null, "{source}");
        assert!(
            result.warnings[0].message.contains("back-reference"),
            "{}",
            result.warnings[0].message
        );
    }
}

#[test]
fn replace_substitutes_every_match() {
    gives(&[
        (r#"replace("abab", "a", "x")"#, r#""xbxb""#),
        (
            r#"replace("abcd", "(ab)|(a)", "[1=$1][2=$2]")"#,
            r#""[1=ab][2=]cd""#,
        ),
        (r#"replace("abc", "b", "$0$0")"#, r#""abbc""#),
        (r#"replace("abc", "(b)", "$2|")"#, r#""a|c""#),
        (r#"replace("abc", "(b)", "$10")"#, r#""ab0c""#),
        (r#"replace("abc", "b", "$12")"#, r#""a2c""#),
        (r#"replace("abc", "b", "\$\\\\")"#, r#""a$\c""#),
        (r#"replace("abc", "B", "x", "i")"#, r#""axc""#),
        (r#"replace("", "a", "x")"#, r#""""#),
        (r#"replace("aaa", "a+?", "b")"#, r#""bbb""#),
        (
            r#"replace("abcdefghij", "(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)", "$10$1")"#,
            r#""ja""#,
        ),
        (
            r#"replace(flags: "i", replacement: "y", pattern: "A", input: "a")"#,
            r#""y""#,
        ),
    ]);
    warns(
        WarningKind::NoResult,
        &[
            r#"replace("abc", "b", "$")"#,
            r#"replace("abc", "b", "$x")"#,
            r#"replace("abc", "b", "\x")"#,
            r#"replace("abc", "b", "\\")"#,
            // A pattern that matches the empty string.
            r#"replace("abc", "x*", "-")"#,
            r#"replace("", "", "-")"#,
            r#"replace("abc", "^", "-")"#,
        ],
    );
    warns(
        WarningKind::TypeMismatch,
        &[r#"replace(null, "a", "b")"#, r#"replace("a", "a", null)"#],
    );
}

#[test]
fn split_cuts_at_every_match() {
    gives(&[
        (r#"split("John Doe", "\s")"#, r#"["John", "Doe"]"#),
        (r#"split("a;b;c;;", ";")"#, r#"["a", "b", "c", "", ""]"#),
        (r#"split("a1b22c", "(\d)+")"#, r#"["a", "b", "c"]"#),
        (r#"split("abc", ";")"#, r#"["abc"]"#),
        (r#"split("", ";")"#, r#"[""]"#),
        (r#"split(delimiter: ",", string: "a,b")"#, r#"["a", "b"]"#),
    ]);
    warns(
        WarningKind::NoResult,
        &[r#"split("abc", "")"#, r#"split("abc", "x?")"#],
    );
    warns(
        WarningKind::TypeMismatch,
        &[r#"split(null, ",")"#, r#"split("a", null)"#],
    );
}

#[test]
fn a_pattern_that_is_too_large_is_an_error() {
    let limits = Limits::default();
    // Too large once compiled, too deep, and too long as text.
    let deep = format!("{}a{}", "(".repeat(100), ")".repeat(100));
    let long = "a".repeat(limits.max_regex_size + 1);
    for pattern in [r"(\w{1000}){1000}", "a{4000000000}", &deep, &long] {
        for source in [
            "matches(\"a\", text)",
            "replace(\"a\", text, \"b\")",
            "split(\"a\", text)",
        ] {
            let error = with_text(source, pattern, &limits).unwrap_err();
            assert!(
                matches!(error, LimitExceeded::RegexSize | LimitExceeded::Steps),
                "{source}: {error:?}"
            );
        }
    }
    let small = Limits {
        max_regex_size: 1000,
        ..Limits::default()
    };
    assert_eq!(
        with_text("matches(\"a\", text)", r"\w{50}", &small),
        Err(LimitExceeded::RegexSize)
    );
}

#[test]
fn steps_are_paid_for_pattern_times_input() {
    let limits = Limits::default();
    let text = "a".repeat(100_000);
    for source in [
        r#"matches(text, "abcdefghijkl")"#,
        // Repetitions count as if they were written out.
        r#"matches(text, "b{50}")"#,
        r#"split(text, "bbbbbbbbbbbb")"#,
        r#"replace(text, "bbbbbbbbbbbb", "")"#,
        // Every match may read the rest of the input.
        r#"split(text, "a.*z|a")"#,
        // Every reference is written for every match.
        r#"replace(text, "a()", "$1$1$1$1$1$1$1$1$1$1$1$1")"#,
    ] {
        assert_eq!(
            with_text(source, &text, &limits),
            Err(LimitExceeded::Steps),
            "{source}"
        );
    }
    // Compiling is paid for, too.
    let classes = r"\w".repeat(2000);
    assert_eq!(
        with_text(r#"matches("", text)"#, &classes, &limits),
        Err(LimitExceeded::Steps)
    );
}

#[test]
fn long_input_with_a_slow_pattern_takes_linear_time() {
    let text = format!("{}!", "a".repeat(100_000));
    let value = with_text(r#"matches(text, "^(a+)+$")"#, &text, &Limits::default());
    assert_eq!(value, Ok(Value::from(false)));
}

#[test]
fn a_result_that_is_too_large_is_an_error() {
    let limits = Limits {
        max_value_weight: 1000,
        ..Limits::default()
    };
    let text = "a".repeat(100);
    for source in [
        r#"replace(text, "a", "0123456789")"#,
        r#"replace(text, "(a+)", "$1$1$1$1$1$1$1$1$1$1")"#,
        r#"split(text, "a")"#,
    ] {
        assert_eq!(
            with_text(source, &text, &limits),
            Err(LimitExceeded::ValueWeight),
            "{source}"
        );
    }
}

#[test]
fn compiling_is_paid_by_the_work_it_takes() {
    let limits = Limits {
        max_steps: 50_000,
        ..Limits::default()
    };
    // Cheap to search in an empty input, but not to compile again and again.
    for call in [
        r#"matches("", ".{1000}")"#,
        r#"matches("", "[ -\U10FFFF]", "i")"#,
    ] {
        let source = format!("[{}]", [call; 10].join(","));
        let result = evaluate(&source, &Context::new([]), &limits);
        assert_eq!(result.unwrap_err(), LimitExceeded::Steps, "{call}");
    }
}

#[test]
fn every_category_and_the_deepest_nesting_compile() {
    let categories = "L Lu Ll Lt Lm Lo M Mn Mc Me N Nd Nl No P Pc Pd Ps Pe Pi Pf Po \
                      Z Zs Zl Zp S Sm Sc Sk So C Cc Cf Co Cn";
    for category in categories.split_whitespace() {
        let result = run(&format!(r#"matches("", "\p{{{category}}}")"#));
        assert_eq!((result.value, result.warnings), (false.into(), vec![]));
    }
    let groups = format!("{}a{}", "(".repeat(32), ")*".repeat(32));
    let classes = format!("{}[a]{}", "[^b-".repeat(32), "]".repeat(32));
    for pattern in [groups, classes] {
        let source = format!(r#"matches("c", "{pattern}")"#);
        let result = run(&source);
        assert_eq!(result.warnings, [], "{source}");
    }
}

#[test]
fn a_class_is_read_in_linear_time() {
    // Each class is within its limit, so the whole pattern is read.
    let pattern = "[a]".repeat(100_000);
    let started = std::time::Instant::now();
    let result = with_text(r#"matches("a", text)"#, &pattern, &Limits::default());
    assert_eq!(result, Err(LimitExceeded::Steps));
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

#[test]
fn a_class_has_a_limited_number_of_items() {
    let limits = Limits::default();
    let class = |items: usize| format!("[{}]", "a".repeat(items));
    let subtracted = format!("[{}-{}]", "a".repeat(6000), class(6000));
    for pattern in [class(10_001), subtracted] {
        let result = with_text(r#"matches("a", text)"#, &pattern, &limits);
        assert_eq!(result, Err(LimitExceeded::RegexSize));
    }
    let result = with_text(r#"matches("a", text)"#, &class(10_000), &limits);
    assert_eq!(result, Ok(Value::from(true)));
}

#[test]
fn wide_escapes_in_brackets_are_paid_with_the_flag_i() {
    let limits = Limits::default();
    for class in [r"[a\S]", r"[\Sa]", r"[\Da]", r"[\wa]", r"[\W]", r"[^a-[b]]"] {
        for pattern in [class.repeat(100), format!("[{}]", r"\S".repeat(100))] {
            let result = with_text(r#"matches("", text, "i")"#, &pattern, &limits);
            assert_eq!(result, Err(LimitExceeded::Steps), "{class}");
        }
        // Once is affordable.
        let result = with_text(r#"matches("b", text, "i")"#, class, &limits);
        assert!(result.is_ok(), "{class}: {result:?}");
    }
    // Without the flag, or with narrow escapes, there is nothing to fold.
    for (source, class) in [
        (r#"matches("", text)"#, r"[a\S]"),
        (r#"matches("", text, "i")"#, r"[a\s]"),
    ] {
        let result = with_text(source, &class.repeat(100), &limits);
        assert_eq!(result, Ok(Value::from(false)), "{class}");
    }
}

#[test]
fn anchors_after_a_final_line_break_are_not_guessed() {
    warns(
        WarningKind::NoResult,
        &[
            r#"matches("a\n", "a\n$", "m")"#,
            r#"matches("a\n", "\s$", "m")"#,
            r#"matches("a\n", "a\n^", "m")"#,
            r#"replace("a\n", "\n$", "X", "m")"#,
        ],
    );
    gives(&[
        (r#"matches("a\n", "a$", "m")"#, "true"),
        (r#"matches("a\n", "a\s", "m")"#, "true"),
        (r#"replace("a\nb\n", "b$", "X", "m")"#, r#""a\nX\n""#),
        (r#"replace("a\n", "\n", "X", "m")"#, r#""aX""#),
    ]);
}

#[test]
fn replace_follows_the_flags() {
    gives(&[
        (r#"replace("a\nb", "a.b", "x", "s")"#, r#""x""#),
        (r#"replace("a\nb", "a.b", "x")"#, r#""a\nb""#),
        (r#"replace("a\nb", "^b$", "x", "m")"#, r#""a\nx""#),
        (r#"replace("a\nb", "^b$", "x")"#, r#""a\nb""#),
        (r#"replace("abc", " a b ", "x", "x")"#, r#""xc""#),
    ]);
    gives(&[(r#"split(",a", ",")"#, r#"["", "a"]"#)]);
}

#[test]
fn alternations_anchors_and_class_items_count_as_atoms() {
    let limits = Limits::default();
    let text = "a".repeat(10_000);
    for pattern in [
        "b(c|||||||||||||||||||||||||){40}".to_owned(),
        "b(?:^^^^^^^^^^^^^^^^^^^^$$$$$$$){40}".to_owned(),
        format!("b[{}]", "cd".repeat(100)),
        format!("b(?:[{}]){{40}}", "cdefg"),
    ] {
        let variables = Context::new([
            ("text".into(), Value::from(text.as_str())),
            ("pattern".into(), Value::from(pattern.as_str())),
        ]);
        let result = evaluate("matches(text, pattern)", &variables, &limits);
        assert_eq!(result.unwrap_err(), LimitExceeded::Steps, "{pattern}");
    }
}

#[test]
fn classes_are_paid_while_they_are_translated() {
    // The replacement is refused after the pattern has been translated.
    let pattern = r"\c".repeat(5000);
    let result = with_text(r#"replace("", text, "$")"#, &pattern, &Limits::default());
    assert_eq!(result, Err(LimitExceeded::Steps));
}

#[test]
fn a_repeated_class_finds_the_other_cases_once() {
    matching(&[
        r#"matches("abc", "^[\S]{1,60}$", "i")"#,
        r#"matches("abc", "^[\s\S]{0,30}$", "i")"#,
        r#"matches("abc", "^[^a-z-[x]]{0,30}$", "i") = false"#,
        r#"matches("123", "^[^a-z-[x]]{0,30}$", "i")"#,
        "matches(\"abc\", \"^[ -\\U10FFFF]{1,60}$\", \"i\")",
    ]);
}

#[test]
fn only_a_leading_caret_is_certain_about_the_last_line() {
    gives(&[
        (r#"replace("a\n# c\n", "^#.*\n", "", "m")"#, r#""a\n""#),
        (r#"matches("x\nab\n", "^ab\s", "m")"#, "true"),
        (r#"replace("a\nb\n", "^a\n|^b\n", "", "m")"#, r#""""#),
    ]);
    warns(
        WarningKind::NoResult,
        &[
            r#"matches("a\n", "a\n(^)", "m")"#,
            r#"matches("a\n", "a\n|\n^", "m")"#,
            r#"matches("a\n", "^a\n$", "m")"#,
        ],
    );
}

#[test]
fn common_patterns_fit_the_default_limits() {
    gives(&[
        (r#"matches("grace.hopper-1", "^[\w.-]{1,20}$")"#, "true"),
        // `_` is punctuation, which XPath leaves out of `\w`.
        (r#"matches("grace_hopper", "^[\w.-]{1,20}$")"#, "false"),
        (r#"matches("abcdefghijklmnopqrst", "^\w{20}$")"#, "true"),
        (
            r#"matches("grace.hopper+navy@example.org", "^[\w.+-]{1,64}@[\w-]{1,63}\.\w{2,10}$")"#,
            "true",
        ),
        (
            r#"matches("grace.hopper@example", "^[\w.+-]{1,64}@[\w-]{1,63}\.\w{2,10}$")"#,
            "false",
        ),
        (r#"matches("Größe", "^\p{L}{1,30}$")"#, "true"),
    ]);
}

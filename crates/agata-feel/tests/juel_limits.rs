//! Hostile JUEL (NFR-15, ADR-0037). Everything runs on a 2 MiB stack, the size
//! of a Tokio worker thread.

use agata_feel::juel::{EvalError, Reason, Translation, Untranslated, translate};
use agata_feel::{Context, DefaultZone, EvalContext, Evaluated, LimitExceeded, Limits, Now};
use proptest::prelude::*;

fn on_small_stack(test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(test)
        .unwrap()
        .join()
        .unwrap();
}

fn run(source: &str) -> Result<Translation, Untranslated> {
    translate(source, &Limits::default())
}

fn evaluate(translation: &Translation, limits: &Limits) -> Result<Evaluated, EvalError> {
    let zone = "Z".parse::<DefaultZone>().unwrap();
    translation.expr.evaluate(&EvalContext {
        variables: &Context::new([("a".into(), 1.into())]),
        limits,
        now: &Now::new(0, 0, &zone).unwrap(),
    })
}

#[test]
fn deep_nesting_is_an_error() {
    on_small_stack(|| {
        for unit in [
            "(",
            "!",
            "-",
            "not ",
            "empty ",
            "a[",
            "a?",
            "a?a:",
            "1+(",
            "a==(",
            "(a?a:",
            "a||a&&a==a<1+1*(",
        ] {
            let source = format!("${{{}", unit.repeat(60_000 / unit.len()));
            let e = run(&source).unwrap_err();
            assert_eq!(e.reason, Reason::Limit, "{unit}: {e}");
        }
        // Flat in JUEL, but nested in FEEL.
        for unit in ["==a", "<a", "['b']"] {
            let source = format!("${{a{}}}", unit.repeat(5_000));
            let e = run(&source).unwrap_err();
            assert_eq!(e.reason, Reason::Limit, "{unit}: {e}");
            assert_eq!(e.span, 0..source.len(), "{unit}");
        }
    });
}

#[test]
fn the_deepest_allowed_nesting_works() {
    on_small_stack(|| {
        for (open, close, at_least) in [
            ("(", ")", 25),
            ("!(", ")", 25),
            ("-", "", 25),
            ("a - (", ")", 25),
            ("a ? 1 : ", "", 25),
            // One of each precedence, so several levels in FEEL.
            ("a||a&&a==a<1+1*(", ")", 10),
            ("empty ", "", 25),
        ] {
            let deepest = (1..100)
                .take_while(|n| {
                    let source = format!("${{{}a{}}}", open.repeat(*n), close.repeat(*n));
                    // Most of these fail because `a` is a number.
                    run(&source)
                        .map(|t| evaluate(&t, &Limits::default()))
                        .is_ok()
                })
                .count();
            assert!(deepest >= at_least, "{open}: {deepest}");
        }
    });
}

#[test]
fn long_chains_are_flat() {
    on_small_stack(|| {
        for source in [
            format!("${{1{}}}", "+a".repeat(15_000)),
            format!("${{a{}}}", "*1".repeat(15_000)),
            format!("${{true{}}}", "&&true".repeat(5_000)),
            format!("${{false{}}}", "||false".repeat(5_000)),
            "${a}".repeat(4_000),
        ] {
            let translation = run(&source).unwrap();
            evaluate(&translation, &Limits::default()).unwrap();
        }
        run(&format!("${{a{}}}", ".b".repeat(30_000))).unwrap();
        run(&format!("${{a{}}}", "[0]".repeat(20_000))).unwrap();
    });
}

#[test]
fn the_source_is_limited() {
    let limits = Limits {
        max_source_len: 10,
        ..Limits::default()
    };
    assert!(translate("${a > 100}", &limits).is_ok());
    let e = translate("${a > 1000}", &limits).unwrap_err();
    assert_eq!((e.reason, e.span), (Reason::Limit, 0..11));
}

/// The FEEL text can be longer than the source.
#[test]
fn the_translation_is_limited() {
    let limits = Limits::default();
    let fits = format!("${{'{}'}}", "\u{1}".repeat(10_922));
    assert_eq!(run(&fits).unwrap().feel.len(), 6 * 10_922 + 2);
    for source in [
        format!("${{'{}'}}", "\u{1}".repeat(10_923)),
        "\\\\".repeat(limits.max_source_len / 2),
        "${a} ".repeat(10_000),
        format!("${{{}a}}", "empty a||".repeat(7_000)),
    ] {
        assert!(source.len() <= limits.max_source_len);
        let e = run(&source).unwrap_err();
        assert_eq!((e.reason, e.span), (Reason::Limit, 0..source.len()));
    }
}

#[test]
fn an_evaluation_stops_at_a_limit() {
    let translation = run(&format!("${{1{}}}", "+a".repeat(100))).unwrap();
    let limits = Limits {
        max_steps: 100,
        ..Limits::default()
    };
    let stopped = evaluate(&translation, &limits).unwrap_err();
    assert_eq!(stopped, EvalError::Limit(LimitExceeded::Steps));
}

/// Names in messages are shortened and escaped, and long ones do not repeat.
#[test]
fn messages_are_short() {
    let long = "x".repeat(10_000);
    for source in [
        format!("${{{long}()}}"),
        format!("${{a.{long}()}}"),
        format!("${{{long}$}}"),
        format!("${{f:{long}()}}"),
    ] {
        let e = run(&source).unwrap_err();
        assert!(e.message.len() < 250, "{}", e.message);
    }
}

fn check(source: &str) -> Result<(), TestCaseError> {
    let limits = Limits::default();
    match run(source) {
        Ok(translation) => {
            prop_assert!(translation.feel.len() <= limits.max_source_len);
            match evaluate(&translation, &limits) {
                Ok(result) => {
                    for w in result.warnings {
                        prop_assert!(translation.feel.get(w.span).is_some());
                    }
                }
                Err(EvalError::Failed(why)) => {
                    prop_assert!(translation.feel.get(why.span).is_some());
                }
                Err(EvalError::Limit(_)) => {}
            }
        }
        Err(e) => {
            prop_assert!(source.get(e.span.clone()).is_some(), "{:?}", e);
            prop_assert!(e.reason != Reason::Internal, "{:?} {:?}", source, e);
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn arbitrary_text(source in any::<String>()) {
        check(&source)?;
        check(&format!("${{{source}}}"))?;
    }

    #[test]
    fn token_soup(tokens in prop::collection::vec(prop::sample::select(vec![
        "${", "#{", "}", "\\", "\\${", "$", "{", "a", "b", "date", "time", "in", "a$", "é", "ª",
        "€", "1", "0", "5.", ".5", "1e999", "1e-7", "9223372036854775808", "'s'", "\"s\"", "'",
        "\\'", "+", "-", "*", "/", "%", "div", "mod", "==", "!=", "<", ">=", "eq", "&&", "||",
        "and", "or", "!", "not", "empty", "?", ":", "(", ")", "[", "]", ".", ",", "null", "true",
        "false", "instanceof", "now()", "now", "execution", "f(", "\u{202E}", "\n",
    ]), 0..30)) {
        check(&tokens.join(" "))?;
        check(&tokens.concat())?;
        check(&format!("${{{}}}", tokens.join(" ")))?;
    }
}

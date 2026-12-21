//! Random input never panics, and errors point into the source (NFR-15).

use agata_feel::{Context, EvalContext, Limits, Names, compile};
use proptest::prelude::*;

fn check(source: &str) {
    let limits = Limits::default();
    let names = Names::new(["first name", "a-b"]);
    match compile(source, &names, &limits) {
        Ok(expr) => {
            let variables = Context::new([("a".into(), 1.into())]);
            let cx = EvalContext {
                variables: &variables,
                limits: &limits,
            };
            if let Ok(result) = expr.evaluate(&cx) {
                for w in result.warnings {
                    assert!(source.get(w.span.clone()).is_some(), "{source:?} {w:?}");
                }
            }
        }
        Err(e) => assert!(source.get(e.span.clone()).is_some(), "{source:?} {e:?}"),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn arbitrary_text(source in any::<String>()) {
        check(&source);
    }

    #[test]
    fn token_soup(tokens in prop::collection::vec(prop::sample::select(vec![
        "1", "2.5", "1e6144", "1e-6143", "0", "\"s\"", "\"é\"", "a", "x", "`q r`", "first name",
        "a-b", "+", "-", "*", "/", "**", "=", "!=", "<", ">=", "(", ")", "[", "]", "{", "}", ",",
        ":", ".", "..", "in", "between", "and", "or", "not(", "if", "then", "else", "null",
        "true", "k:", "//", "/*", "*/", "\n", "@", "é", "\\",
    ]), 0..40)) {
        check(&tokens.join(" "));
        check(&tokens.concat());
    }
}

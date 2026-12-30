//! Helpers that several FEEL test files use.

// Each test file is a crate of its own and uses only some of them.
#![allow(dead_code)]

use agata_feel::{
    Context, DefaultZone, EvalContext, Evaluated, LimitExceeded, Limits, Names, Now, Value,
    WarningKind, compile,
};

/// Compiles `source` and evaluates it at the start of 1970 UTC.
pub fn evaluate(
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

/// The result with the default limits, which must not be exceeded.
pub fn run_with(source: &str, variables: &Context) -> Evaluated {
    evaluate(source, variables, &Limits::default()).unwrap_or_else(|e| panic!("{source}: {e}"))
}

/// The value of `source` without variables.
pub fn run(source: &str) -> Value {
    run_with(source, &Context::new([])).value
}

/// Each source has the value of its expected expression, without warnings.
#[track_caller]
pub fn gives(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let result = run_with(source, &Context::new([]));
        let expected = run(expected);
        assert_eq!(result.value, expected, "{source}");
        assert_eq!(result.warnings, [], "{source}");
    }
}

/// Each source is `null` with one warning of this kind.
#[track_caller]
pub fn warns(kind: WarningKind, sources: &[&str]) {
    for source in sources {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        let kinds: Vec<_> = result.warnings.iter().map(|w| w.kind).collect();
        assert_eq!(kinds, [kind], "{source}");
    }
}

/// Both expressions have the same value, without warnings.
#[track_caller]
pub fn same(source: &str, expected: &str) {
    let result = run_with(source, &Context::new([]));
    assert_eq!(result.warnings, [], "{source}");
    assert_eq!(result.value, run(expected), "{source} should be {expected}");
}

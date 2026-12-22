//! Rough timings of typical and hostile expressions:
//! `cargo run --release -p agata-feel --example bench`.

use std::hint::black_box;
use std::time::Instant;

use agata_feel::{Context, DefaultZone, EvalContext, Limits, Names, Now, Value, compile};

fn main() {
    let limits = Limits::default();
    let names = Names::default();
    let variables = Context::new([
        ("amount".into(), Value::from(1500)),
        ("status".into(), Value::from("open")),
    ]);
    // A fixed time, so that runs can be compared.
    let zone: DefaultZone = "Z".parse().expect("valid");
    let now = Now::new(0, 0, &zone).expect("valid");
    let cx = EvalContext {
        variables: &variables,
        limits: &limits,
        now: &now,
    };

    let source = "amount * 1.19 > 1000 and status = \"open\"";
    let start = Instant::now();
    for _ in 0..20_000 {
        black_box(compile(black_box(source), &names, &limits)).ok();
    }
    println!("compile a condition   {:?}", start.elapsed() / 20_000);
    let expr = compile(source, &names, &limits).expect("valid");
    let start = Instant::now();
    for _ in 0..20_000 {
        black_box(expr.evaluate(&cx)).ok();
    }
    println!("evaluate a condition  {:?}", start.elapsed() / 20_000);

    let keys = |n: usize| {
        let entries: Vec<_> = (0..n).map(|i| format!("a {i}:0")).collect();
        format!("{{{}}}", entries.join(","))
    };
    for (what, source) in [
        ("keys with spaces", keys(7_000)),
        ("long sum", vec!["1"; 32_000].join("+")),
        ("long division chain", vec!["7"; 32_000].join("/")),
        ("long power chain", vec!["1.1"; 12_000].join("**")),
        ("long number", "7".repeat(65_000)),
    ] {
        let start = Instant::now();
        let expr = compile(&source, &names, &limits);
        let compiled = start.elapsed();
        let start = Instant::now();
        if let Ok(expr) = &expr {
            black_box(expr.evaluate(&cx)).ok();
        }
        println!(
            "{what:<21} compile {compiled:?}, evaluate {:?}",
            start.elapsed()
        );
    }
}

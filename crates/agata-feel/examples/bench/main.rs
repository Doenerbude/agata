//! Rough timings of typical and hostile expressions:
//! `cargo run --release -p agata-feel --example bench`. With `worst <group>`
//! or `worst all`, the most expensive use of every operator and function; with
//! `compile`, the longest expressions; with `memory`, the largest values.

mod worst;

use std::hint::black_box;
use std::time::Instant;

use agata_feel::{
    Context, DefaultZone, EvalContext, Limits, List, Names, Now, Time, Value, compile,
};

fn main() {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => typical(),
        ["worst", group] if group == "all" || worst::GROUPS.contains(&group) => worst::run(group),
        ["compile"] => worst::compiling(),
        ["memory"] => worst::peaks(),
        ["memory", case, copies] => worst::peak(case, copies),
        _ => println!(
            "usage: bench [compile|memory|worst all|{}]",
            worst::GROUPS.join("|")
        ),
    }
}

fn typical() {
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

    // Two different lists, so that every pair of times is compared.
    for (what, left, right) in [
        ("times with an offset", "10:00:00Z", "10:00:00Z"),
        (
            "times in one zone",
            "10:00:00@Pacific/Chatham",
            "10:00:00@Pacific/Chatham",
        ),
        (
            "times in an alias",
            "10:00:00@Asia/Calcutta",
            "10:00:00@Asia/Kolkata",
        ),
    ] {
        let times = |text: &str| {
            let time = Value::from(text.parse::<Time>().expect("valid"));
            Value::from(List::new(vec![time; 400_000]))
        };
        let variables = Context::new([("a".into(), times(left)), ("b".into(), times(right))]);
        let cx = EvalContext {
            variables: &variables,
            ..cx
        };
        let expr = compile("a = b", &names, &limits).expect("valid");
        let start = Instant::now();
        let result = black_box(expr.evaluate(&cx)).map(|e| e.value);
        println!("compare 400,000 {what}: {:?}, {result:?}", start.elapsed());
    }
}

//! Runs the same processes in Camunda 7 and in Agata and compares the results
//! (#125). `scripts/compare-camunda.sh` starts it; it is not part of the normal
//! tests. Only the tests of the comparison itself are.

#[path = "compare/cases.rs"]
mod cases;
mod common;
#[path = "compare/engines.rs"]
mod engines;
#[path = "compare/expected.rs"]
mod expected;
#[path = "compare/result.rs"]
mod result;

use std::collections::{BTreeMap, BTreeSet};

use engines::{Camunda, run_all};
use expected::EXPECTED;
use result::*;

const GUIDE: &str = include_str!("../../../docs/migration-from-camunda-7.md");

/// The comparison. Fails for every difference that is not in [`EXPECTED`], and for
/// every entry there that no longer occurs.
#[tokio::test]
#[ignore = "needs Camunda 7: scripts/compare-camunda.sh"]
async fn camunda_and_agata() {
    let address = std::env::var("AGATA_COMPARE_CAMUNDA")
        .expect("AGATA_COMPARE_CAMUNDA has the address of Camunda 7, such as 127.0.0.1:8080");
    let camunda = Camunda::connect(address.parse().expect("an address")).await;
    let cases = cases::all();
    let mut notes = String::new();
    let left = run_all(&camunda, &cases, &mut notes).await;
    println!("Errors in Camunda 7:\n{notes}");
    common::with_server(async |test| {
        let mut notes = String::new();
        let right = run_all(&test, &cases, &mut notes).await;
        println!("Errors in Agata:\n{notes}");
        let problems = problems(&left, &right, EXPECTED);
        for problem in &problems {
            println!("{problem}");
        }
        println!(
            "{} cases, {} expected differences, {} problems",
            cases.len(),
            EXPECTED.len(),
            problems.len()
        );
        assert!(problems.is_empty(), "the engines differ, see above");
    })
    .await;
}

/// Agata's half of the comparison: every case runs, and Agata does what the list
/// of expected differences says. Shows all results.
#[tokio::test]
#[ignore = "needs PostgreSQL: AGATA_TEST_DATABASE_URL"]
async fn agata_alone() {
    common::with_server(async |test| {
        let mut notes = String::new();
        let cases = cases::all();
        let results = run_all(&test, &cases, &mut notes).await;
        for (case, results) in &results {
            println!("{case}");
            for (field, value) in results {
                println!("  {field}: {value}");
            }
        }
        println!("Errors:\n{notes}{} cases", cases.len());
        for e in EXPECTED {
            let value = results[e.case].get(e.field).map_or(NOTHING, |value| value);
            assert_eq!(value, e.agata, "{}: {}", e.case, e.field);
        }
    })
    .await;
}

#[test]
fn the_guide_explains_every_expected_difference() {
    let headings: BTreeSet<&str> = GUIDE
        .lines()
        .filter_map(|line| line.strip_prefix("### "))
        .collect();
    let sections: BTreeSet<&str> = EXPECTED.iter().map(|e| e.section).collect();
    assert_eq!(headings, sections);
}

#[test]
fn every_expected_difference_belongs_to_one_case() {
    let cases: BTreeSet<&str> = cases::all().iter().map(|case| case.name).collect();
    let mut seen = BTreeSet::new();
    for e in EXPECTED {
        assert!(cases.contains(e.case), "no case {}", e.case);
        assert_ne!(e.camunda, e.agata, "{}: {}", e.case, e.field);
        assert!(
            seen.insert((e.case, e.field)),
            "{}: {} is there twice",
            e.case,
            e.field
        );
    }
}

fn case(fields: &[(&str, &str)]) -> BTreeMap<&'static str, Results> {
    let fields = fields.iter().map(|&(k, v)| (k.to_owned(), v.to_owned()));
    BTreeMap::from([("c", fields.collect())])
}

const ONE: Expected = Expected {
    case: "c",
    field: "state",
    camunda: "completed",
    agata: "active",
    section: "Any",
};

#[test]
fn equal_results_are_no_problem() {
    let both = case(&[("state", "completed"), ("variable a", "number 1")]);
    assert_eq!(problems(&both, &both, &[]), [""; 0]);
}

#[test]
fn a_difference_that_nobody_expects_is_a_problem() {
    let problems = problems(
        &case(&[("state", "completed")]),
        &case(&[("state", "active")]),
        &[],
    );
    assert_eq!(
        problems,
        ["c: state: Camunda 7 has \"completed\", Agata has \"active\". This is not expected"]
    );
}

#[test]
fn a_field_that_only_one_engine_has_is_a_problem() {
    let (without, with) = (case(&[]), case(&[("variable a", "null")]));
    let only_agata = problems(&without, &with, &[]);
    assert_eq!(
        only_agata,
        ["c: variable a: Camunda 7 has \"-\", Agata has \"null\". This is not expected"]
    );
    assert_eq!(problems(&with, &without, &[]).len(), 1);
}

#[test]
fn an_expected_difference_is_no_problem() {
    let camunda = case(&[("state", "completed")]);
    assert_eq!(
        problems(&camunda, &case(&[("state", "active")]), &[ONE]),
        [""; 0]
    );
}

#[test]
fn an_expectation_with_another_value_is_a_problem() {
    let camunda = case(&[("state", "completed")]);
    let agata = case(&[("state", "terminated")]);
    // The difference is not the expected one, and the expected one is missing.
    assert_eq!(problems(&camunda, &agata, &[ONE]).len(), 2);
}

#[test]
fn an_expectation_that_no_longer_occurs_is_a_problem() {
    let both = case(&[("state", "completed")]);
    assert_eq!(
        problems(&both, &both, &[ONE]),
        [
            "c: state: the list expects \"completed\" in Camunda 7 and \"active\" in Agata, but this did not occur"
        ]
    );
}

#[test]
fn a_case_that_only_one_engine_has_run_is_a_problem() {
    let one = case(&[("state", "completed")]);
    assert_eq!(problems(&one, &BTreeMap::new(), &[]).len(), 1);
    assert_eq!(problems(&BTreeMap::new(), &one, &[]).len(), 1);
}

#[test]
fn after_a_start_that_only_one_engine_refuses_nothing_else_is_compared() {
    let camunda = case(&[("deploy", "ok"), ("start", "ok"), ("state", "completed")]);
    let agata = case(&[("deploy", "ok"), ("start", "refused")]);
    let found = problems(&camunda, &agata, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("c: start: "));
}

#[test]
fn numbers_have_one_form() {
    for (text, short) in [
        ("5", "5"),
        ("5.0", "5"),
        ("-0.50", "-0.5"),
        ("100", "100"),
        ("9007199254740993", "9007199254740993"),
        ("1E+3", "1000"),
        ("1.5e3", "1500"),
        ("2.5E-3", "0.0025"),
        ("0.0", "0"),
        ("0.30000000000000004", "0.30000000000000004"),
    ] {
        assert_eq!(number(text), short, "{text}");
    }
}

#[test]
fn moments_have_one_form() {
    for text in [
        "2026-12-24T10:00:00Z",
        "2026-12-24T10:00:00.000+0000",
        "2026-12-24T11:00:00.000+0100",
        "2026-12-24T11:00:00+01:00",
    ] {
        assert_eq!(moment(text), "2026-12-24T10:00:00Z", "{text}");
    }
}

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
use expected::{EXPECTED, MEANT, PINS};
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
    let (left, refusals) = run_all(&camunda, &cases).await;
    show("Camunda 7", &left, &refusals);
    let mut found = unmeant(Engine::Camunda, &refusals, MEANT);
    found.extend(loose(Engine::Camunda, &left, PINS));
    common::with_zone("Europe/Berlin", async |test| {
        let (right, refusals) = run_all(&test, &cases).await;
        show("Agata", &right, &refusals);
        found.extend(unmeant(Engine::Agata, &refusals, MEANT));
        found.extend(loose(Engine::Agata, &right, PINS));
        found.extend(problems(&left, &right, EXPECTED));
        for problem in &found {
            println!("{problem}");
        }
        println!(
            "{} cases, {} expected differences, {} meant failures, {} pins, {} problems",
            cases.len(),
            EXPECTED.len(),
            MEANT.len(),
            PINS.len(),
            found.len()
        );
        assert!(found.is_empty(), "see above");
    })
    .await;
}

/// Prints the errors of an engine, and all results if `AGATA_COMPARE_SHOW` is set.
fn show(engine: &str, all: &BTreeMap<&str, Results>, refusals: &Refusals) {
    if std::env::var_os("AGATA_COMPARE_SHOW").is_some() {
        println!("Results in {engine}:");
        for (case, results) in all {
            println!("{case}");
            for (field, value) in results {
                println!("  {field}: {value}");
            }
        }
    }
    println!("Errors in {engine}:");
    for ((case, field), refusal) in refusals {
        println!("  {case}: {field}: {} {}", refusal.message, refusal.cause);
    }
    println!();
}

/// Agata's half of the comparison: every case runs, and Agata does what the lists
/// say. `AGATA_COMPARE_SHOW=1` shows all results.
#[tokio::test]
#[ignore = "needs PostgreSQL: AGATA_TEST_DATABASE_URL"]
async fn agata_alone() {
    common::with_zone("Europe/Berlin", async |test| {
        let cases = cases::all();
        let (results, refusals) = run_all(&test, &cases).await;
        show("Agata", &results, &refusals);
        let mut found = unmeant(Engine::Agata, &refusals, MEANT);
        found.extend(loose(Engine::Agata, &results, PINS));
        for e in EXPECTED {
            let value = results[e.case].get(e.field).map_or(NOTHING, |value| value);
            if value != e.agata {
                found.push(format!(
                    "{}: {}: Agata has {value:?}, but the list says {:?}",
                    e.case, e.field, e.agata
                ));
            }
        }
        for problem in &found {
            println!("{problem}");
        }
        println!("{} cases, {} problems", cases.len(), found.len());
        assert!(found.is_empty(), "see above");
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
fn a_blank_name_is_not_the_same_as_no_name() {
    assert_eq!(sorted(vec![]), "");
    assert_eq!(sorted(vec![String::new()]), "\"\"");
    assert_eq!(sorted(vec!["b".into(), "a".into()]), "a, b");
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

#[test]
fn a_due_date_to_come_counts_in_days() {
    let now = "2026-12-24T10:00:00Z".parse().expect("a moment");
    assert_eq!(due("2026-12-24T10:00:00Z", now), "2026-12-24T10:00:00Z");
    // With a change to or from summer time, or a slow engine in between.
    for text in ["2026-12-27T09:00:00Z", "2026-12-27T11:00:00.000+0000"] {
        assert_eq!(due(text, now), "in 3 days", "{text}");
    }
}

fn refusals(kind: &'static str, cause: &str) -> Refusals {
    let refusal = Refusal {
        kind,
        cause: cause.to_owned(),
        message: "why".to_owned(),
    };
    Refusals::from([(("c", "start".to_owned()), refusal)])
}

const fn meant(by: By) -> Meant {
    Meant {
        case: "c",
        field: "start",
        kind: "refused",
        by,
    }
}

#[test]
fn a_failure_that_nobody_means_is_a_problem_also_if_both_engines_share_it() {
    let both = case(&[("start", "refused")]);
    assert_eq!(problems(&both, &both, &[]), [""; 0]);
    for engine in [Engine::Camunda, Engine::Agata] {
        assert_eq!(unmeant(engine, &refusals("refused", ""), &[]).len(), 1);
    }
}

#[test]
fn a_meant_failure_is_no_problem() {
    let both = [meant(By::Both("condition G"))];
    let agata = refusals("refused", "condition G");
    assert_eq!(unmeant(Engine::Agata, &agata, &both), [""; 0]);
    let camunda = refusals("refused", "");
    assert_eq!(unmeant(Engine::Camunda, &camunda, &both), [""; 0]);
}

#[test]
fn a_meant_failure_with_another_kind_or_cause_is_a_problem() {
    let both = [meant(By::Both("condition G"))];
    // The other failure is not meant, and the meant one is missing.
    for other in [
        refusals("refused", "task-field G"),
        refusals("not locked", "condition G"),
    ] {
        assert_eq!(unmeant(Engine::Agata, &other, &both).len(), 2);
    }
}

#[test]
fn a_meant_failure_that_does_not_occur_is_a_problem() {
    let none = Refusals::new();
    let count = |engine, by| unmeant(engine, &none, &[meant(by)]).len();
    assert_eq!(count(Engine::Camunda, By::Both("x")), 1);
    assert_eq!(count(Engine::Agata, By::Both("x")), 1);
    assert_eq!(count(Engine::Camunda, By::Camunda), 1);
    assert_eq!(count(Engine::Agata, By::Camunda), 0);
    assert_eq!(count(Engine::Camunda, By::Agata("x")), 0);
    assert_eq!(count(Engine::Agata, By::Agata("x")), 1);
}

#[test]
fn a_failure_that_only_the_other_engine_means_is_a_problem() {
    let camunda = refusals("refused", "");
    let found = unmeant(Engine::Camunda, &camunda, &[meant(By::Agata("x"))]);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn a_pin_has_to_hold() {
    let pin = |engine, field, value| Pin {
        case: "c",
        engine,
        field,
        value,
    };
    let results = case(&[("state", "active")]);
    let found = |pin| loose(Engine::Agata, &results, &[pin]).len();
    assert_eq!(found(pin(Engine::Agata, "state", "active")), 0);
    assert_eq!(found(pin(Engine::Agata, "state", "completed")), 1);
    assert_eq!(found(pin(Engine::Agata, "element E", NOTHING)), 1);
    assert_eq!(found(pin(Engine::Camunda, "state", "completed")), 0);
}

/// Otherwise the guide could say anything about the engine that goes on.
#[test]
fn every_start_that_only_one_engine_refuses_has_a_pin() {
    for e in EXPECTED {
        if !["deploy", "start"].contains(&e.field) {
            continue;
        }
        let goes_on = if e.agata == "ok" {
            Engine::Agata
        } else {
            Engine::Camunda
        };
        assert!(
            PINS.iter().any(|p| p.case == e.case && p.engine == goes_on),
            "no pin for {}",
            e.case
        );
    }
}

#[test]
fn every_meant_failure_and_every_pin_belongs_to_a_case() {
    let cases: BTreeSet<&str> = cases::all().iter().map(|case| case.name).collect();
    let meant = MEANT.iter().map(|m| (m.case, m.field, None));
    let pins = PINS.iter().map(|p| (p.case, p.field, Some(p.engine)));
    let mut seen = Vec::new();
    for entry in meant.chain(pins) {
        assert!(cases.contains(entry.0), "no case {}", entry.0);
        assert!(
            !seen.contains(&entry),
            "{}: {} is there twice",
            entry.0,
            entry.1
        );
        seen.push(entry);
    }
}

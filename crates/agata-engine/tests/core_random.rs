//! Random processes with random orders of commands (NFR-10, ADR-0056,
//! ADR-0057, ADR-0059).
//!
//! After every command, the changes are applied to a model of the tables
//! (`common::run_with_ids`), and the history of the instance is followed step by
//! step in `random::Checker`. Both must agree with the new state.
//!
//! Every run has the same cases. `PROPTEST_CASES=50000 PROPTEST_RNG_SEED=1 cargo
//! test -p agata-engine --test core_random` runs more and other ones. A failure
//! prints both numbers, which give the same cases again, and the smallest case
//! that fails. It has only plain values: make it a normal test with `check_case`
//! or `check_structured`. Nothing is written to a file.

mod common;
#[path = "common/random.rs"]
mod random;

use agata_engine::core::Definition;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use random::{
    REACH_CASES, any_model, assert_reached, case, check_case, check_structured, nested_case, reach,
    structured, tangled_model,
};

/// The seed of the default run, so that every run has the same cases.
const SEED: u64 = 88;

/// `cases` with [`SEED`], or `PROPTEST_CASES` and `PROPTEST_RNG_SEED`. Prints
/// both, as they give the same cases again; a test that passes hides it.
fn config(cases: u32) -> ProptestConfig {
    let is_set = |name| std::env::var_os(name).is_some();
    let mut config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    if !is_set("PROPTEST_CASES") {
        config.cases = cases;
    }
    if !is_set("PROPTEST_RNG_SEED") {
        config.rng_seed = RngSeed::Fixed(SEED);
    }
    if let RngSeed::Fixed(seed) = config.rng_seed {
        let cases = config.cases;
        println!("Again: PROPTEST_RNG_SEED={seed} PROPTEST_CASES={cases}");
    }
    config
}

proptest! {
    #![proptest_config(config(1_000))]

    #[test]
    fn random_commands_keep_the_state_the_rows_and_the_history_together(case in case()) {
        check_case(&case);
    }

    /// The same if any part is canceled at any time, with scopes in scopes and events
    /// that are attached (ADR-0079, ADR-0081).
    #[test]
    fn canceling_any_part_keeps_them_together_and_the_rest_goes_on(case in nested_case()) {
        check_case(&case);
    }

    /// What is loaded later is the process that was deployed (ADR-0063).
    #[test]
    fn a_stored_process_stays_the_same(model in prop_oneof![any_model(), tangled_model()]) {
        let definition = model.definition();
        let stored = definition.encode().expect("it can be stored");
        let options = definition.options();
        let (loaded, problems) = Definition::decode(stored.format, &stored.json, options)
            .expect("it can be read");
        assert_eq!(loaded.process(), definition.process());
        assert_eq!(problems, []);
        assert_eq!(loaded.encode().expect("it can be stored"), stored);
    }

    /// Whatever the order, such a process has no error, is never stuck and ends.
    #[test]
    fn a_structured_process_ends_when_its_work_is_done(case in structured()) {
        check_structured(&case);
    }
}

/// The random cases are worth something only if they get everywhere. The numbers
/// are lower than what they reach, most of them less than half of it.
#[test]
fn the_random_cases_reach_everything() {
    let least = [
        ("started", 500),
        ("went on", 1_500),
        ("timer fired", 100),
        ("message received", 100),
        ("an event waits on", 40),
        ("local variables at a boundary", 10),
        ("an event interrupts", 90),
        ("an event fires beside its activity", 55),
        ("an event repeats", 35),
        ("an activity ends before its event", 140),
        ("several events at an activity", 140),
        ("boundary before an event", 30),
        ("ended by itself", 180),
        ("ended with an unchanged variable", 140),
        ("ended with a changed variable", 70),
        ("without loops", 150),
        ("loop", 60),
        ("boundary before the start", 70),
        ("boundary at a join", 150),
        ("join completed", 60),
        ("join completed again", 12),
        ("several rounds", 400),
        ("stuck", 70),
        ("terminate", 120),
        ("terminate cancels an open boundary", 90),
        ("terminate cancels an open element", 120),
        ("terminate cancels an open join", 17),
        ("conditions", 340),
        ("inputs", 80),
        ("outputs", 60),
        ("checked paths", 1_800),
        ("checked paths behind a choice exactly", 80),
        ("checked paths behind a choice with bounds", 500),
        ("checked TooManyElements", 40),
        ("checked TooManyWaiting", 110),
        ("checked TooMuchWritten", 35),
        ("checked TooManyVariables", 20),
        ("error AlreadyStarted", 110),
        ("error Condition", 150),
        ("error Mapping", 30),
        ("error NoMatchingFlow", 50),
        ("error NoSuchElementInstance", 300),
        ("error NotRunning", 1_000),
        ("error WrongKind", 180),
    ];
    assert_reached(&reach(case(), check_case), &least);
}

#[test]
fn the_nested_cases_reach_everything() {
    let least = [
        ("part: a boundary", 240),
        ("part: a join", 140),
        ("part: a timer", 30),
        ("part: a receiver", 30),
        ("part: a user task", 80),
        ("part: an external task", 80),
        ("part: with others inside", 65),
        ("part: with others attached", 18),
        ("part: an event", 16),
        ("events in a scope", 15),
        ("an event interrupts", 75),
        ("an event repeats", 30),
        ("part: with a grandchild", 10),
        ("part: variables", 25),
        ("part: the instance goes on", 300),
        ("part: the instance ends", 280),
        ("part: only joins are left", 15),
        ("terminate leaves other scopes", 2),
        ("error LeftBehind", 900),
    ];
    assert_reached(&reach(nested_case(), check_case), &least);
}

#[test]
fn the_structured_cases_reach_everything() {
    let least = [
        ("ended by itself", REACH_CASES),
        ("parallel split", 200),
        ("nested parallel splits", 90),
        ("three wait", 1_000),
        ("join completed", 400),
        ("boundary at a join", 700),
        ("boundary before the start", 80),
        ("conditions", 180),
        ("an event interrupts", 45),
        ("an event fires beside its activity", 110),
        ("an event repeats", 65),
        ("an event waits on", 65),
        ("a send task waits", 200),
        ("a throw event waits", 200),
        ("an end event waits", 100),
    ];
    assert_reached(&reach(structured(), check_structured), &least);
}

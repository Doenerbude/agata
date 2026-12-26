# Review round 1: m2-feel-dates

Range: `b1d4f05^..56f3599`. code-reviewer: APPROVE WITH NITS. security-scanner: pass, 2 low findings (details with the owner, not here). No must-fix findings. All paths under `crates/agata-feel/`. Status: 1–7 and 9 and both security findings are fixed in the review fixes commit; 8 is left for feature 3 (#16).

1. minor, `src/number.rs` `trunc`: `@"PT0S" * 1e39` and `@"P0M" * 1e40` give `null`, expected `PT0S` / `P0M`. Return `Some(0)` first if the value is zero; add both to `scaling_durations`.
2. minor, `src/temporal.rs:630` `DateTime::from_str`: `9999-12-31T24:00:00xyz` and `…T24:00:00@Europe/Nowhere` are `OutOfRange`, expected `Invalid`. On `Err` of `tomorrow()`, set `scanner.out_of_range`, keep the date and let `zone()` and `end()` run; add tests.
3. minor, `tests/proptest_parser.rs` `values()`: no random `Date` or `Time` values. Add strategies.
4. nit, `tests/language.rs:904`: the comment "02:30 is skipped on that day" belongs to the last assertion.
5. nit, `src/eval.rs` `matches`: warnings of an undecided range element are not deferred when another element matches.
6. nit, `src/parser.rs` `name`: "does not take 1 arguments".
7. nit, `src/number.rs:122` `from_i128`: the doc comment is wrong about `None` above 34 digits.
8. nit, `src/temporal.rs`: consider submodules before feature 3.
9. nit, `src/temporal.rs`: the doc comment of `order` sits on `property`.

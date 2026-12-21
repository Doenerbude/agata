# M2 feature 1, FEEL core: report (2026-12-22)

- **Delivered:** crate `agata-feel` (ENG-12, DMN-2, NFR-15 in part): numbers, values, parser, evaluator, limits; the DMN TCK runner and its CI step.
- **Conformance:** 600 of 3,011 TCK cases pass. The others are listed with reasons in `crates/agata-feel/tests/tck-expected-failures.txt`; most need dates (feature 2) or functions and filters (feature 3).
- **Tests:** 154 → 187 in the workspace, plus the TCK run. A mutation check broke the code in 11 places; the tests noticed all of them.
- **Timings** (release build): compiling a condition 1.8 µs, evaluating it 0.3 µs, worst hostile 64 KiB source 82 ms.
- **Process:** done by the main session without subagents, at the owner's request. Review was a self-review; code and tests were largely written together, not strictly test-first.

## Deviations from the plan

- The TCK runner reads the XML itself, so there is no extraction script and no fixture.
- New limit `max_source_len` (64 KiB) and new error kind `Unsupported` (ADR-0036 and ADR-0037 updated).
- A duplicate context key is a syntax error; the TCK expects `null`.

## Open items

- A misspelled or missing built-in name with a space, such as `string length(x)`, gives a general syntax error: feature 3.
- `(=10)` as a range value (DMN 1.4) is not supported.
- `**` with a fractional exponent gives `null`: feature 3.

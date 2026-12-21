# ADR-0033: Agata implements FEEL itself instead of using DSNTK

- **Status:** Accepted (confirmed by project owner 2026-12-22)
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m2-feel.md`; requirements ENG-12, DMN-2, NFR-15; ADR-0011

## Context

ADR-0011 leaves open whether FEEL is our own crate or the existing DSNTK implementation. DSNTK was evaluated on 2026-12-21 (version 0.3.0, released 2026-04-29) by reading the published crates and with `spikes/m2-feel/dsntk`.

In its favor: the license fits (MIT OR Apache-2.0), it has decimal128 numbers, and it parses 32,000 nested parentheses on a 2 MiB stack without trouble.

Against it:

- **No evaluation limits.** We found no step, size or time limit. `count(for i in 1..30, j in 1..100 return i)` (3,000 iterations) took 186 ms; 30,000 iterations did not finish in 15 s. One deployed expression could block a worker (NFR-15).
- **I/O in the evaluator.** `dsntk-feel-evaluator` depends on `reqwest` and sends an HTTP POST for external Java functions. This breaks the pure core (ADR-0012), and no feature flag turns it off.
- **Dependencies.** The evaluator brings in `tokio`, `rustls`, `aws-lc-sys`, `chrono` (RUSTSEC-2026-0543, unmaintained) and the C library behind `dfp-number-sys`. The C code makes a WASM build for the modeler harder.
- **Small user base**: about 2,000 downloads in 90 days.

## Decision

Agata implements FEEL in its own crate, `agata-feel`: hand-written lexer and parser, a tree-walking evaluator, no I/O, no C code. The DMN TCK measures conformance (ADR-0038).

## Consequences

- We control limits (ADR-0037), error locations (ADR-0036) and dependencies.
- We carry the cost of the built-in functions and of FEEL's edge cases. The TCK makes that cost visible.
- DSNTK can serve as a second opinion in tests when the specification is unclear. It does not become a dependency.

## Alternatives considered

- **DSNTK as a dependency**: the reasons above. Running it in a thread with a timeout does not help, because a Rust thread cannot be stopped.
- **Fork DSNTK**: we would replace the number type, the date library and the evaluation loop, which is most of the crate.
- **Use only the DSNTK parser**: it still depends on `dsntk-feel`, and so on `chrono` and the C library.

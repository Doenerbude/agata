# Spike: M2 FEEL (2026-12-21)

Throw-away code behind ADR-0033, ADR-0034 and ADR-0035. It is not part of the workspace and never merges into `crates/`.

- `dsntk/`: DSNTK 0.3.0 on a 2 MiB stack. `cargo run --release -- nest 32000`, `cargo run --release -- expr '<feel>'`. The second form has no time limit.
- `libs/`: `bigdecimal`, `rust_decimal` and `jiff`. `cargo run --release`.

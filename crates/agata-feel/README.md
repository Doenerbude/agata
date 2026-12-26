# agata-feel

FEEL, the expression language of DMN 1.3, as a pure Rust crate: no I/O, no system clock, no C code (ADR-0033).

**Supported now:** numbers with 34 digits, strings, booleans, dates, times and durations (`@"…"` literals, conversion functions, `now`, `today`), lists, contexts, ranges, paths, arithmetic, comparison, `between`, `in`, three-valued logic, `if`, `not(…)`, loops, filters, `instance of` and the built-in functions. See `docs/plans/m2-feel.md`.

- **Names:** a variable name is one identifier. Write others in backquotes: `` `first name` ``, `` `a-b` ``. DMN models can pass known names with `Names` (ADR-0038).
- **Dates:** the caller passes the current time as `Now`; the rules for zones and comparison are in ADR-0042.
- **Errors:** `compile` returns the kind and position of a mistake. At run time a mistake gives `null` and a warning (ADR-0036).
- **JUEL:** `juel::translate` turns expressions of Camunda 7 such as `${amount < 1000}` into FEEL, or names the construct that has no safe translation and its position (ADR-0039). In the result, `null` behaves as in Camunda 7 and every other operation without a result is an error (ADR-0053).
- **Limits:** source length, nesting, steps, depth and size of values (ADR-0037). Exceeding one is an error.

## Conformance

```sh
scripts/fetch-dmn-tck.sh
cargo test -p agata-feel --test tck -- --ignored --nocapture
```

`tests/tck-expected-failures.txt` lists the cases that fail, with the reason. CI fails if a new case fails or a listed one passes. After an improvement, `TCK_UPDATE=1` rewrites the list. The TCK itself is downloaded, not copied.

Timings: `cargo run --release -p agata-feel --example bench`.

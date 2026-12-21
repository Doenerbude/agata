# ADR-0034: FEEL numbers are 34-digit decimals on top of bigdecimal

- **Status:** Accepted (confirmed by project owner 2026-12-22)
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m2-feel.md`; requirements DMN-2, VAR-1; architecture §3.4

## Context

DMN defines FEEL numbers as IEEE 754-2008 decimal128: 34 significant digits, rounded half-even. Measured in `spikes/m2-feel/libs`:

| Crate | Result |
|---|---|
| `rust_decimal` 1.43 | 28 digits; rejects a 34-digit integer and `1e30` |
| `bigdecimal` 0.4.11, rounded to 34 digits | correct for 1/3, 2/3, √2 and 34-digit integers; multiplication 79 ns, division 4.5 µs |
| `fastnum` 0.7.5 | not measured: needs Rust 1.94, the workspace supports 1.85 |
| `dec` 0.4.11 | not measured: C library, license ICU is not on our allowlist |

## Decision

1. `agata_feel::Number` is a newtype over `bigdecimal::BigDecimal`. The inner type is never public, so it can be replaced later.
2. Every operation rounds its result to 34 digits, half-even. Trailing zeros are removed for display; equality is by value (`0 = 0.00`).
3. The adjusted exponent must stay within −6143 to 6144. Overflow gives `null` with a warning; underflow gives 0. The exponent is checked **before** a literal or input is converted, so `1e999999999` allocates nothing.
4. There is no NaN and no infinity. Division by zero gives `null` (TCK 0077, 0078).
5. **Variables to FEEL:** JSON integers convert exactly, JSON floats through their shortest decimal text, and `decimal` variables from their string.
6. **FEEL to variables:** a result becomes a `number` if it fits `i64` or survives the round trip through `f64` unchanged. Otherwise it becomes a `decimal`. No digit is lost silently.
7. **Times and durations** have no variable type of their own. A mapping stores them as ISO 8601 text (`"PT1H"`), and an expression reads them back with `duration(x)` or `time(x)` (owner decision 2026-12-22).

## Consequences

- `0.1 + 0.2 = 0.3` is true, in contrast to JUEL with doubles.
- Each number allocates on the heap. That is acceptable next to a database transaction; feature 1 adds a benchmark.
- The type tag of a result can depend on its value (`number` or `decimal`). The API documentation must say so.

## Alternatives considered

- **`f64`**: wrong for money and not conformant.
- **`rust_decimal`**: fast and widely used, but not conformant.
- **Our own decimal128 on `u128`**: no allocation, but more arithmetic code to get right. The newtype keeps this open.

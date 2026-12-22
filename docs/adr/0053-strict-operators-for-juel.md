# ADR-0053: In translated JUEL, an operator without a result is an error

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Issue #71; requirements ENG-21, DEP-5. Evidence: `docs/plans/juel-table.md`. Changes the rows `c ? x : y` and `empty x` and the rule for unknown variables in ADR-0039.

## Context

ADR-0039 wants every difference between JUEL and FEEL to end in `null` or a diagnostic. The check against the source of Camunda 7 shows that `null` is not enough: `=`, `!=`, `empty` and text accept `null` and turn it into a plausible value.

| JUEL, with `a` = null | Camunda 7 | FEEL by ADR-0039 |
|---|---|---|
| `a + 1 == 1` | `true` | `false` |
| `!a == true` | `true` | `false` |
| `Order ${a ? "x" : "y"}` | `Order y` | `Order ` |

A model would take another path and nobody would notice.

## Decision

1. **Strict operators.** Expressions that come from JUEL are evaluated in a strict mode of `agata-feel`. These are errors there, also in mappings:
   - arithmetic, negation, a comparison, `and`, `or`, `not` or `if` that has no result or no boolean condition
   - a path or `get value` on a value that is neither a context nor `null`
   - a position on a value that is neither a list nor `null`

   A path, `get value` or position on `null`, a missing key and a position outside the list stay `null`, as in JUEL.
2. **Changed rows:**

   | JUEL | FEEL |
   |---|---|
   | `c ? x : y` | `if c then x else y` (strict: `null` or text as `c` is an error) |
   | `empty x` | `x in [null, "", [], {}]` (compares other types without a warning) |
3. **Unknown variables** stay errors, except in the condition of a conditional event: there the condition counts as not fulfilled, as in Camunda 7.
4. **Accepted exception: decimal arithmetic.** JUEL calculates with doubles and 64-bit integers, Agata with decimals (ADR-0034). `100 * 1.1 > 110` is `true` in Camunda 7 and `false` in Agata. No diagnostic is given, because the decimal result is the one the author meant. The migration documentation names it.

## Consequences

- Every other difference found in #71 ends in an error, except the rare ones listed at the end of `docs/plans/juel-table.md`.
- Some expressions fail although JUEL and FEEL agree, such as `amount > 1000 || vip` with `amount` = null and `vip` = true. Migrated models can get more incidents; the message must name the operator and the `null`.
- The FEEL text shown by `migrate check` behaves differently when a user copies it into a FEEL field, because strict mode applies only to JUEL.
- Issue #18 has to add the strict mode to `agata-feel`. Warnings are not enough: they do not cover `null` in `and`, `or` and `not`, and do not tell a path on `null` from other type errors.

## Alternatives considered

- **Keep ADR-0039 as it is**: the three cases above stay silent.
- **Treat every warning as an error**: also rejects `customer.name == null` with a missing customer, which works in Camunda 7.
- **Do not translate calculated operands of `==`, `!=`, `empty` and text**: loses common conditions such as `loopCounter + 1 == nrOfInstances`.
- **Copy the JUEL conversions in FEEL text**: rejected in ADR-0039 as unreadable.
- **A deployment warning for every calculation with fractions** (point 4): would appear on most price conditions and be ignored.

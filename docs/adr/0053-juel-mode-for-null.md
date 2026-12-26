# ADR-0053: In expressions from JUEL, `null` behaves as in Camunda 7

- **Status:** Accepted (confirmed by project owner 2026-12-23)
- **Date:** 2026-12-23
- **Source:** Issue #71; requirements ENG-21, DEP-5. Evidence: `docs/plans/juel-table.md`. Changes two rows and the rule for unknown variables in ADR-0039. For expressions from JUEL it is an exception to ADR-0036 points 2 (a failed operation gives `null` and a warning) and 4 (a mapping may then store that `null`).

## Context

ADR-0039 wants every difference between JUEL and FEEL to end in `null` or a diagnostic. The source of Camunda 7 shows that `null` is not enough: `=`, `!=`, `empty` and text turn it into another plausible value, and the process silently takes another path.

## Decision

**In an expression that comes from JUEL, `null` behaves as in Camunda 7. Every other operation without a result is an error.** `agata-feel` gets a JUEL mode for this:

1. **`null`** is a variable, key, list position or literal that is null in JUEL too.
   - `<` and `>` with `null` are `false`; `<=` and `>=` are `true` only if both sides are `null`.
   - In `and`, `or`, `not` and as the condition of `if`, `null` counts as `false`.
   - In `+ - * /` with a number or another `null`, and after a minus sign, `null` counts as 0. `null / null` is 0.
   - A path, `get value` or position on `null` is `null`.
2. **Errors**, at once and also in mappings: `a / 0`, operands of the wrong type, dates that cannot be compared, a path on a value that is no context, a position on a value that is no list. They never become `null` first.
3. **`and` and `or`** evaluate from left to right and stop at a deciding operand. An operand that is no boolean leaves the result open; only a result that stays open is an error.
4. **Changed rows:** `c ? x : y` becomes `if c then x else y`, and `empty x` becomes `x in [null, "", [], {}]`.
5. **An unknown variable** stays an error, but makes the condition of a conditional event `false`, as in Camunda 7.
6. A whole **condition** that is `null` stays an error (ADR-0036 point 3).

| JUEL | Camunda 7 | Plain FEEL | Agata |
|---|---|---|---|
| `amount > 1000 \|\| vip`, `amount` null, `vip` true | true | true | true |
| `!(a > 5)`, `a` null | true | null | true |
| `a + 1 == 1`, `a` null | true | **false** | true |
| `a / 0 != 1`, `a` = 5 | true | true | error |
| `a > 1`, `a` = "5" | true | null | error |
| `due.year` in 2026 | 126 | **2026** | error |

**Accepted exceptions**, where both sides give a different value:
- **Decimal arithmetic** (ADR-0034), without a diagnostic. `a * 1.1 > 110` with 100 is true in Camunda 7 and false in Agata. Decimals are not always closer: `a / 3 * 3 == a` with 1 is true with doubles and false with decimals.
- **Text**: `Order ${a}` can give `Order 5.0` in Camunda 7 and `Order 5` in Agata, and dates look different. Deployment warns with `juel-text-format`.
- The **rare cases** at the end of `juel-table.md`, without a diagnostic.

## Consequences

- Conditions that rely on `null` keep working. Those that rely on converting text to numbers or booleans fail with an error.
- The FEEL text shown by `migrate check` can give another result when copied into a FEEL field, because JUEL mode applies only to JUEL.
- The translator (#72) includes the JUEL mode in the evaluator.

## Alternatives considered

- **Every operator without a result is an error, also with `null`** (first draft): simpler, but `amount > 1000 || vip` would fail although both languages agree.
- **Keep ADR-0039 as it is**: `a + 1 == 1` stays silently wrong.
- **Treat every warning as an error**: also rejects `customer.name == null` without a customer.
- **Copy the JUEL conversions in FEEL text**: rejected in ADR-0039 as unreadable.

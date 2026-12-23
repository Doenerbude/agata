# ADR-0039: JUEL is translated to FEEL only where a difference cannot go unnoticed

- **Status:** Accepted (confirmed by project owner 2026-12-22)
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m2-feel.md`; requirements ENG-21, DEP-5, NFR-14; ADR-0011, ADR-0023
- **Checked** against the source of Camunda 7.24.0 and Operaton 2.2.3 on 2026-12-23 (#71): `docs/plans/juel-table.md`. ADR-0053 changes the rows `c ? x : y` and `empty x` and the rules on `null`, failed operations and unknown variables. ADR-0054 (Proposed) refines the paragraph "Diagnostics".

## Context

D1 promises that existing Camunda 7 models work. JUEL converts types freely (`"5" > 1` is true) and treats null as false in logic and as 0 in arithmetic; an ordering comparison with null is false. FEEL does not. A careless translation would send processes down the wrong path without anyone noticing.

## Decision

`agata_feel::juel` parses JUEL with the limits of ADR-0037 and produces FEEL source text, which is then compiled normally. `migrate check` shows that text. The guiding rule: where FEEL and JUEL differ, the result must be `null` or a diagnostic, not another plausible value.

| JUEL | FEEL |
|---|---|
| `a.b`, `a['b']` | path, `get value` |
| `a[0]` (literal index without a sign) | `a[1]` |
| `== != < <= > >=`, `eq ne lt le gt ge` | `= != < <= > >=` |
| `&& \|\| !`, `and or not` | `and`, `or`, `not(…)` |
| `- * /`, `div` | `- * /` |
| `a + b` | only if one side is a numeric literal or an arithmetic expression; otherwise two strings would be joined instead of added |
| `c ? x : y` | `if c = true then x else if c = false then y else null` |
| `empty x` | `(x = null or x = "" or x = [] or x = {}) = true` |
| `Order ${id}` | `string join(["Order ", string(id)])` (null becomes empty, as in JUEL) |
| `\${` | the text `${` |
| `now()` | `now()` |

Not translated:
- method calls and beans, `execution`, `task`, `externalTask`, `caseExecution` and `authenticatedUserId`
- functions other than `now()`, such as `dateTime()`, `currentUser()`, `currentUserGroups()`, `S()`, `XML()` and `JSON()`
- `%` and `mod`, because the sign differs for negative numbers
- computed indexes
- names that are FEEL keywords or contain `$` or invisible characters

**Unknown variables.** In Camunda 7 an unknown variable is an error, except in a conditional event, whose condition then counts as `false`. In FEEL, `typo != "x"` would be `true`. The engine therefore treats the `unknown-variable` warning as an error when the expression came from JUEL.

**Diagnostics.** `juel-untranslatable` names the construct and its position. It is a warning by default and an error with the new parse option `strict_expressions`. If the model is deployed anyway, evaluating the expression is an error; the source is never used as text. Composite text gives the warning `juel-text-format`, because dates and numbers can be formatted differently.

## Consequences

- Strings compared with numbers, and ordering comparisons or `!` on null, end in an error if they are the whole condition. Inside `==`, `!=`, `empty`, `? :` or text the `null` can become another plausible value (found in #71); ADR-0053 fixes this.
- All arithmetic uses decimals instead of doubles, so late digits can differ, and with them a comparison: `0.1 + 0.2 == 0.3` is false in JUEL.

## Alternatives considered

- **Add conversions that copy JUEL exactly**: unreadable FEEL that users would have to maintain.
- **Leave ENG-21 (priority S) for later**: M3 could then not run typical Camunda 7 models, whose conditions use JUEL.
- **Interpret JUEL directly**: rejected in ADR-0011.

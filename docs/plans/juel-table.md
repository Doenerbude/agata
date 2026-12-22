# JUEL table: evidence and result pairs

Check of ADR-0039 against the source (#71, 2026-12-23). Nothing was executed: all results follow from reading the code.

## Sources

| Short name | Source |
|---|---|
| C7 | `camunda/camunda-bpm-platform`, tag `7.24.0` (`2d8b7ed8`). `juel/` = `juel/src/main/java/org/camunda/bpm/impl/juel/`, `el/` = `engine/src/main/java/org/camunda/bpm/engine/impl/el/` |
| OP | `operaton/operaton`, tag `v2.2.3` (`686bcc00`), the same files under `org/operaton` |
| EL | `jakarta.el:jakarta.el-api:4.0.0`, source JAR from Maven Central. The Camunda JUEL JAR contains it (C7 `juel/pom.xml`) |
| FEEL | `crates/agata-feel/src` at the commit this branch starts from (`55224bf`) |

OP was compared with C7 by diff for the operators, conversions, properties, identifiers, scanner and conditions. Differences in behavior were found only for `BigDecimal`: `==` compares the value in OP, but also the scale in C7, and a double becomes a `BigDecimal` by its shortest text in OP, but by its exact binary value in C7.

"Memory" marks what was not read in a source.

## Rows of ADR-0039

| Row | Verdict | Evidence |
|---|---|---|
| `a.b`, `a['b']` | Confirmed for maps: `null.b` and a missing key are null. A Java `Date` also has `year`, `month` and `day`, with other meanings (see Dates) | C7 `juel/AstProperty.java`; EL `MapELResolver`, `BeanELResolver` |
| `a[0]` | Confirmed for lists and arrays, null outside the list. On a map, JUEL looks for the number as a key, while FEEL takes the map as a list of one. Only for literals without a sign: `a[-1]` is null in JUEL and the last element in FEEL | EL `ListELResolver`, `ArrayELResolver`, `MapELResolver`; FEEL `eval.rs` `filter`, `at_position` |
| `== != < <= > >=` and words | Operators confirmed. Types are converted, also for `==` | C7 `juel/Scanner.java`, `juel/BooleanOperations.java` |
| `&& \|\| !` and words | Confirmed; the operands become booleans, null is false | C7 `juel/AstBinary.java`, `juel/AstUnary.java`, `juel/TypeConverterImpl.java` |
| `- * /` | Confirmed; `/` is never an integer division (`5 / 2` is 2.5). `div` was missing | C7 `juel/NumberOperations.java`, `juel/Scanner.java` |
| `a + b` | Confirmed: always adds, never joins. A string literal does not count as numeric: `"1" + a` | C7 `juel/NumberOperations.java` |
| `c ? x : y` | **Wrong** for null: JUEL takes `y`; the FEEL text silently gives null | C7 `juel/AstChoice.java` |
| `empty x` | Values confirmed: null, `""`, empty list, array or map; `false` for numbers, booleans and dates. The text relies on type errors, which ADR-0053 forbids | C7 `juel/BooleanOperations.java` |
| `Order ${id}` | Confirmed, null becomes empty | C7 `juel/AstComposite.java`, `juel/TypeConverterImpl.java` |
| `\${` | Confirmed, also `\#{`. A backslash elsewhere stays | C7 `juel/Scanner.java` `nextText` |
| `now()` | Confirmed, the engine clock as a `Date` | C7 `el/DateTimeFunctions.java`, `cfg/ProcessEngineConfigurationImpl.java` |

## Not translated

| Entry | Verdict | Evidence |
|---|---|---|
| Methods, beans, `execution`, `task` | Confirmed. Missing: `externalTask`, `caseExecution`, `authenticatedUserId`, and the functions `dateTime()`, `currentUser()`, `currentUserGroups()`, `S()`, `XML()`, `JSON()` | C7 `el/VariableScopeElResolver.java`, `el/CommandContextFunctions.java`, `SpinProcessEnginePlugin.java` |
| `%` | Confirmed: Java remainder, sign of the dividend (the sign rule itself: memory). The word `mod` was missing | C7 `juel/NumberOperations.java`; FEEL plan, feature 3 |
| Computed indexes | Confirmed; `a["0"]` on a list is also an index | EL `ListELResolver` |
| Names with `$` or FEEL keywords | Confirmed: JUEL accepts every Java identifier | C7 `juel/Scanner.java` |

## Unknown variables and conditions

- An unknown variable raises `PropertyNotFoundException`, reported as a `ProcessEngineException`: confirmed (C7 `juel/AstIdentifier.java`, `el/JuelExpression.java`). A variable that exists with the value null is null.
- **Not in conditional events:** `tryEvaluate` turns this exception into `false` (C7 `el/UelExpressionCondition.java`; called by the boundary, intermediate, event-subprocess and event-based-gateway behaviors in `bpmn/behavior/`).
- A sequence flow condition that is null or no `Boolean` is an error, also the text `"true"`: confirmed (C7 `el/UelExpressionCondition.java`).

## Result pairs

"Error" under FEEL means strict mode (ADR-0053). "Old" is the result by ADR-0039 where it was another plausible value. Where JUEL fails, no working model depends on the result, so FEEL may give any value.

### Comparison

| Expression | Values | JUEL | FEEL |
|---|---|---|---|
| `a == 5` | 5, 5.0 | true | true |
| | "5" | true | error |
| | "x", true, date, list | error | error |
| | null | false | false |
| `a == 0` | "" | true | error |
| `a != 5` | null | true | true |
| | "5" | false | error |
| `a == true` | "true" | true | error |
| | "yes" | false | error |
| | null | false | false |
| `a == b` | null, null | true | true |
| `a > 1` | "5" | true | error |
| | null | false | error |
| `a <= b` | null, null | true | error |
| `a < b` | "5", "10" | false | false |
| `(a > 1) == false` | null | true | error (old: false) |
| any | unknown variable, if it is evaluated | error | error |

### Logic

| Expression | Values | JUEL | FEEL |
|---|---|---|---|
| `!a` | null, "" | true | error |
| | "true" | false | error |
| | 5, date, list | error | error |
| `a && b` | null, true | false | error |
| | null, false | false | false |
| `a \|\| b` | null, true | true | true |
| | null, false | false | error |
| | "true", false | true | error |
| `!a == b` | null, true | true | error (old: false) |
| `a ? x : y` | null | y | error (old: null, and empty in text) |
| | "true" | x | error |

### Arithmetic

| Expression | Values | JUEL | FEEL |
|---|---|---|---|
| `a + 1` | "5" | 6 | error |
| | null, "" | 1 | error |
| | date, list, true | error | error |
| `a + 1 == 1` | null | true | error (old: false) |
| `a - b != 0` | null, null | false | error (old: true) |
| `-a` | null | 0 | error |
| `a / 2` | 5 | 2.5 | 2.5 |
| `a / 0` | 5 | Infinity | error |
| `a / 0 != 1` | 5 | true | error |
| `Order ${a + 1}` | null | `Order 1` | error (old: `Order `) |
| `0.1 + 0.2 == 0.3` | – | false | **true** (accepted, ADR-0053 point 4) |
| `a * 1.1 > 110` | 100 | true | **false** (accepted, ADR-0053 point 4) |

### `empty`

| Values | JUEL | FEEL `x in [null, "", [], {}]` |
|---|---|---|
| null, "", empty list, empty map | true | true |
| 0, 5, 5.0, true, false, "5", date, list with entries | false | false |
| `empty (a + 1)`, `a` = null | false | error (old: true) |

### Dates

| Expression | JUEL | FEEL |
|---|---|---|
| `due < now()`, `due == other`, all with an offset | by instant | by instant |
| `due < now()`, `due` without an offset | – (a `Date` is always an instant) | error |
| `due < "2026-07-01"` | compares with `Date.toString()`, a plausible but useless boolean | error |
| `due == "2026-07-01"` | false | error |
| `due > 5`, `due + 1` | error | error |
| `due.year` in 2026 | 126 (memory: `java.util.Date.getYear`) | error (old: 2026) |
| `due.month` in July | 6 (memory) | error (old: 7) |
| `due.day` | day of the week, Sunday = 0 (memory) | error (old: day of the month) |

### Paths and positions

| Expression | Values | JUEL | FEEL |
|---|---|---|---|
| `a.b`, `a['b']`, `a[0]` | `a` = null | null | null |
| `a.b` | map without `b` | null | null |
| | Java object without `b` | error | – (no Java objects) |
| | 5, "x", list | error | error |
| `a[0]` | list | first element | first element |
| | empty list | null | null |
| | map | null | error (old: the map) |

### Text

`Order ${a}` gives the same text for strings, booleans, null and whole numbers. The warning `juel-text-format` covers the rest:

| Value | JUEL | FEEL |
|---|---|---|
| 5.0 as a double, or `4 / 2` | `5.0`, `2.0` | `5`, `2` |
| 5e10 as a double | `5.0E10` (memory) | `50000000000` |
| date | `Wed Jul 01 10:00:00 CEST 2026` (memory) | ISO 8601 |
| list of strings | `[a, b]` (memory) | `["a", "b"]` |

## Rare differences that stay silent

- Whole numbers beyond 64 bits wrap around in JUEL, and beyond 2^53 lose digits when compared with a double. Agata is exact.
- `BigDecimal` values, which only Java code creates: C7 finds 5 and 5.0 unequal, and `/` keeps the scale of the dividend.
- Lists compared with `==`: Java also compares the number types of the entries, so `[5]` and `[5.0]` differ (memory). In Agata they are equal.
- `<` and `>` on strings compare UTF-16 units in Java (memory) and Unicode code points in Agata. This matters only for characters beyond U+FFFF.
- `empty x` is `true` in FEEL for the one list `[null, "", [], {}]`.

## For the translator (#18)

- **Always write parentheses** around operands. In JUEL `!a == b` is `(!a) == b`, `a == b == c` is allowed, and `==` binds weaker than `<` (C7 `juel/Parser.java`). The variables in `date and time` would otherwise read as one FEEL name (not tried).
- JUEL reads `5.` and `.5` as numbers; the FEEL lexer has no `5.`.
- JUEL strings know only the escapes `\\` and the own quote. Everything else must be escaped again for FEEL.
- An expression uses either `${…}` or `#{…}`; mixing them is a syntax error by the grammar comment in C7 `juel/Parser.java`.
- `a ${x} ` with text or a space around it is a string, so as a condition it is an error in Camunda 7.

## Not checked

- No expression was run, neither in Camunda 7 nor in Agata.
- The JDK classes (`Date`, `Double.toString`, string comparison) were not read; see "memory".
- Expressions in DMN and in scripts use other code paths and were not looked at. Spin objects were not looked at beyond the names of their functions.

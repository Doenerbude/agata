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
| `- * /` | Confirmed; `5 / 2` is 2.5, because integers are divided as doubles. Only `BigInteger` and `BigDecimal` keep the scale of the dividend, so with scale 0 they round to a whole number (5 / 2 is 3). `div` was missing | C7 `juel/NumberOperations.java`, `juel/Scanner.java` |
| `a + b` | Confirmed: always adds, never joins. A string literal does not count as numeric: `"1" + a` | C7 `juel/NumberOperations.java` |
| `c ? x : y` | **Wrong** for null: JUEL takes `y`; the FEEL text silently gives null | C7 `juel/AstChoice.java` |
| `empty x` | Values confirmed: null, `""`, empty list, array or map; `false` for numbers, booleans and dates. The text relies on failed comparisons, which are errors by ADR-0053 | C7 `juel/BooleanOperations.java` |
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
- **White space around an expression** (checked in 7.24.0 for #73): the text of a parameter, list value or map entry (C7 `bpmn/parser/BpmnParseUtil.java`, `parseParamValueProvider`), of a condition and each entry of a candidate list (C7 `bpmn/parser/BpmnParse.java`) is trimmed. A `humanPerformer`, `failedJobRetryTimeCycle` and attributes are not, so white space there turns the value into text. Agata trims all element texts and, like C7, no attribute.
- **Keys of map parameters** (checked in 7.24.0 for #77): C7 `bpmn/parser/BpmnParseUtil.java` makes every `key` an expression, without trimming it. `core/variable/mapping/value/MapValueProvider.java` puts the results into a `TreeMap`. A `null` key therefore fails. A number, boolean or date stays a key of its own type, and keys of different types fail. The keys are first compared by their text, before anything is evaluated: of entries whose key is written the same, also as an expression, only the last one remains, and the key is evaluated once. If different texts give the same key, the entry whose key text sorts last wins, without notice. In Agata a key must be a text that passes the rule for literal keys. Keys that are written the same give the warning `duplicate-map-key`, and the last entry is used, as in C7. Keys that only become equal at evaluation are an error.
- **Not in conditional events:** `tryEvaluate` turns this exception into `false` (C7 `el/UelExpressionCondition.java`; called by the boundary, intermediate, event-subprocess and event-based-gateway behaviors in `bpmn/behavior/`).
- A sequence flow condition that is null or no `Boolean` is an error, also the text `"true"`: confirmed (C7 `el/UelExpressionCondition.java`).

## Result pairs

The FEEL column is the result in JUEL mode (ADR-0053). "Old" is the result by ADR-0039 where it was another plausible value. Where JUEL fails, no working model depends on the result, so FEEL may give any value.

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
| `a > 1`, `a < 1`, `a >= 1`, `a <= 1` | null | false | false |
| | "5" | by number | error |
| `a < b`, `a > b` | null, null | false | false |
| `a <= b`, `a >= b` | null, null | true | true |
| `a < b` | null, any type | false | false |
| | "5", "10" | false | false |
| `(a > 1) == false` | null | true | true (old: false) |
| any | unknown variable, if it is evaluated | error | error |

### Logic

| Expression | Values | JUEL | FEEL |
|---|---|---|---|
| `!a` | null | true | true |
| | "" | true | error |
| | "true" | false | error |
| | 5, date, list | error | error |
| `!(a > 5)` | null | true | true |
| `a && b` | null, true | false | false |
| | null, unknown | false | false |
| | "true", false | false | false |
| | "true", true | true | error |
| `a \|\| b` | null, true | true | true |
| | null, false | false | false |
| | "true", false | true | error |
| | true, unknown | true | true |
| `amount > 1000 \|\| vip` | null, true | true | true |
| `!a == b` | null, true | true | true (old: false) |
| `a ? x : y` | null | y | y (old: null, and empty in text) |
| | "" | y | error |
| | "true" | x | error |

### Arithmetic

| Expression | Values | JUEL | FEEL |
|---|---|---|---|
| `a + 1`, `a - 1`, `a * 1`, `a / 1` | null | 1, -1, 0, 0 | the same |
| `a + 1.5`, `a - 1.5`, `a * 1.5`, `a / 1.5` | null | 1.5, -1.5, 0, 0 | the same |
| `a + b`, `a - b`, `a * b`, `a / b` (`+` with one side in parentheses, see ADR-0039) | null, null | 0 each | 0 each |
| `-a` | null | 0 | 0 |
| `1 / a` | null | Infinity | error |
| `0 / a`, `a / 0` | null | NaN | error |
| `a + 1` | "5", "" | 6, 1 | error |
| | date, list, true | error | error |
| `a - b` | null, date | error | error |
| `a + 1 == 1` | null | true | true (old: false) |
| `a - b != 0` | null, null | false | false (old: true) |
| `a / 2` | 5 | 2.5 | 2.5 |
| `a / 0 > 1`, `a / 0 != 1` | 5 | true | error |
| `Order ${a + 1}` | null | `Order 1` | `Order 1` (old: `Order `) |
| `0.1 + 0.2 == 0.3` | – | false | **true** (accepted exception) |
| `a * 1.1 > 110` | 100 | true | **false** (accepted exception) |
| `a / 3 * 3 == a` | 1 | true | **false** (accepted exception) |
| `a * -1.5 == 0` | null, 0 | false (memory) | **true** (accepted exception) |

The results with null come from `NumberOperations` (two nulls give 0 before anything is converted) and `TypeConverterImpl` (null becomes 0 of the type of the other side).

**Counterexamples looked for, one per operator:**

| Operator | Case tried | Result |
|---|---|---|
| `<`, `>`, `<=`, `>=` | null against text, a date, a list, null | none: JUEL looks for null before the types |
| `==`, `!=` | null against 0, "", false | none: null equals only null |
| `&&`, `\|\|` | null first and an unknown variable second | none: `&&` stops, `\|\|` fails in both |
| `!`, `? :` | null, and an operand that failed | none: a failure is an error before it could count as false |
| `+`, `*`, unary `-` | null with a whole number, a double, null | none that null causes. `null * -1.5` is -0.0 in JUEL, and `==` finds -0.0 and 0 different (memory). A stored 0 gives the same, so this belongs to decimal arithmetic |
| `-` | null and a date | none: an error in both, so null counts as 0 only next to a number or null |
| `/` | null / null | **null as 0 would be `0 / 0`, an error; JUEL gives 0.** ADR-0053 names it |

### `empty`

| Values | JUEL | FEEL `x in [null, "", [], {}]` |
|---|---|---|
| null, "", empty list, empty map | true | true |
| 0, 5, 5.0, true, false, "5", date, list with entries | false | false |
| `empty (a + 1)`, `a` = null | false | false (old: true) |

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
| `a[4294967296]` | list | first element (memory: `Number.intValue` keeps 32 bits) | not translated |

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
- `BigDecimal` values, which only Java code creates: C7 finds 5 and 5.0 unequal, and `/` keeps the scale of the dividend; `BigInteger` counts as scale 0. So 5 / 2 is 3 in JUEL and 2.5 in Agata.
- Lists and maps compared with `==`: Java also compares the number types of the entries, so `[5]` and `[5.0]` differ, and so do `{a: 5}` and `{a: 5.0}` (memory). In Agata they are equal.
- A Java `Date` has milliseconds (memory). `now()` and stored dates can be finer in Agata, so two moments within one millisecond can differ.
- Doubles have a negative zero, which `==` finds unequal to 0 (memory): `0 / -5 == 0` is false in JUEL and true in Agata.
- `<`, `>`, `<=` and `>=` on strings compare UTF-16 units in Java (memory) and Unicode code points in Agata. This matters only for characters beyond U+FFFF.
- `empty x` is `true` in FEEL for the one list `[null, "", [], {}]`.

## For the translator (#72)

- **Always write parentheses** around operands. In JUEL `!a == b` is `(!a) == b`, `a == b == c` is allowed, and `==` binds weaker than `<` (C7 `juel/Parser.java`). The variables in `date and time` would otherwise read as one FEEL name (not tried).
- JUEL reads `5.` and `.5` as numbers; the FEEL lexer has no `5.`.
- JUEL strings know only the escapes `\\` and the own quote. Everything else must be escaped again for FEEL.
- An expression uses either `${…}` or `#{…}`; mixing them is a syntax error by the grammar comment in C7 `juel/Parser.java`.
- `a ${x} ` with text or a space around it is a string, so as a condition it is an error in Camunda 7.

## Not checked

- No expression was run, neither in Camunda 7 nor in Agata.
- The JDK classes (`Date`, `Double.toString`, string comparison) were not read; see "memory".
- Expressions in DMN and in scripts use other code paths and were not looked at. Spin objects were not looked at beyond the names of their functions.

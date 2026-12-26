# M2: FEEL expressions – feature split

## 1. Goal & scope

Expressions in BPMN models are checked at deployment and can be evaluated by the engine core (M3) without I/O and within fixed limits.

| Req | Prio | Covered by |
|---|---|---|
| ENG-12 (FEEL part) | M | Features 1–4 |
| DMN-2 | M | Features 1–3; the rest with the DMN milestone (ADR-0038) |
| ENG-13 | M | Feature 4 evaluates mappings; applying them to scopes is M3 |
| VAR-1 | M | Value conversion in feature 4; storage is M4 |
| ENG-21 | S | Feature 5 |
| NFR-15 | M | Limits in every feature |
| NFR-14 | S | Feature 5 supplies the data; the CLI command is not part of M2 |

**Out of scope:** decision tables and unary tests, JavaScript, timer scheduling, process execution, variable storage, the `migrate check` command.

## 2. Crates

```
agata-engine::expr ──► agata-model   (expression table, diagnostics)
        └────────────► agata-feel    (new: number, value, syntax, eval, builtins, juel; no I/O)
```

`agata-feel` does not depend on `agata-model`. `agata-engine` compiles the table and maps positions (ADR-0022 point 3, ADR-0036).

## 3. Features

Order: 1 → 2 → 3 → 4 → 5. Feature 4 needs only 1 and 2, so it can be done before 3 if M3 is urgent.

### Feature 1

**FEEL core: numbers, parser, evaluator** (ENG-12, DMN-2, NFR-15; ADR-0033, 0034, 0036, 0037, 0038)

Scope:
- the `agata-feel` crate, with `Number` and `Value`
- lexer and parser with byte positions: literals, names (backquotes, known names), arithmetic, comparison, three-valued logic, `if`, `between`, `in`, ranges, paths, lists, contexts
- the evaluator with warnings, steps, depth and weight
- the TCK download script (pinned commit), the runner with its list of expected failures, and the CI job

Out: date values, loops, filters, built-in functions except `not`.

```rust
pub struct Names { /* known multi-word names */ }
pub fn compile(source: &str, names: &Names, limits: &Limits) -> Result<Expr, CompileError>;
pub struct CompileError { pub kind: CompileErrorKind, pub span: Range<usize>, pub message: String }

pub trait Variables { fn get(&self, name: &str) -> Option<Value>; }
pub struct EvalContext<'a> { pub variables: &'a dyn Variables, pub limits: &'a Limits }
impl Expr { pub fn evaluate(&self, cx: &EvalContext<'_>) -> Result<Evaluated, LimitExceeded>; }
pub struct Evaluated { pub value: Value, pub warnings: Vec<Warning> }
```

Tests:
- numbers: 34 digits, half-even, exponent bounds, `1e999999999` without allocation
- operator precedence and spans of syntax errors (DMN 1.3 §10.3.1)
- the ternary logic tables (TCK 0064–0066, 0106, 0107) and equality across types (0068)
- arithmetic without dates (0100), `if` (0032), `between` (0071), `in` (0072)
- limits: 64 KiB of `(`, `-`, `[`, `{a:` and `1+` on a 2 MiB stack
- proptest: the parser never panics
- benchmark: a typical condition

### Feature 2

**Dates, times and durations; `chrono` removed** (ENG-12, ENG-20 in part, NFR-10; ADR-0035)

Scope:
- date, time, date and time, both duration types, `@"…"`, their properties and arithmetic
- the conversion functions `date`, `time`, `date and time`, `duration`, `years and months duration`
- `now` and `today` from the evaluation context
- `Clock` on jiff; the `chrono` dependency, the `sqlx` feature and the `deny.toml` exception removed

Out: timer cycles and cron (M1b/M5), the mapping to `timestamptz` (M4).

```rust
// EvalContext gains: now (instant) and time zone. Exact jiff types: check the 1.1 docs.
```

Tests:
- TCK 0093, 0074, 1115–1117, 1120, 1121, 1148, 1149 and the date part of 0100
- DST gap and overlap in Berlin; leap days; adding a month to January 31
- years beyond 9999 give `null` with a warning
- `now()` returns the same value twice within one evaluation
- `cargo deny check` passes without the exception

### Feature 3

**Iteration and built-in functions** (DMN-2, NFR-15; ADR-0037, 0038)

Scope:
- `for` (with `partial`), `some`, `every`, filters, `instance of`, named arguments
- built-in functions for strings, numbers, lists, contexts, dates and ranges
- the final TCK list, with a reason for each entry

Out: `function(…)`, `sort` with a function argument, unary tests.

String functions (#35), where DMN 1.3 leaves a choice:
- A character is a Unicode scalar value.
- `substring` has no position 0 and no negative length (`null`); a start before the first character is the first one; fractions are cut off.
- `string join` ignores null entries, takes a single string as a list of one, and reads a null delimiter, prefix or suffix as empty.
- `string` of a list, context or range is a FEEL literal: quoted strings and keys, `@"…"` for dates, times and durations.
- `string` of the second occurrence of a repeated hour in a named zone has the offset instead of the zone name (`2026-10-25T02:30:00+01:00`), so that it reads back as the same instant.

Loops (#38), where DMN 1.3 leaves a choice:
- A domain is a list, or a range of whole numbers (within `i64`) or of dates, written `a..b` or as a range value; open ends are left out. `a..b` counts down if `a` is after `b`; a range value that runs downwards, such as `[2..1]`, is invalid (TCK 0084). Anything else, also a single value, makes the whole expression `null` with a warning.
- `some` and `every` also take `a..b`. A condition that is no boolean counts as `null`, with a warning. They stop at the first round that decides.
- The variables of one loop must have different names. A name may have several words without backquotes, as a context key, but no numbers; a reserved word, `true`, `false` or `null` ends it.
- `partial` is the list of all results so far, over all variables. A variable of this name hides it, and outside a `for` body it is a plain name. It is copied only if the body keeps it, at one step per element.
- Each value of each variable costs a step. Names and keys cost a step per 64 bytes where they are bound, removed or looked up, a lookup costs that and a step for each further scope it searches, and `odd` and `even` cost 10 more steps. In a context with more than 4 entries, or for a key of 64 bytes or more, finding a key costs more (see the context functions).

Number functions (#36), where DMN 1.3 leaves a choice:
- A scale is from -6111 to 6176, else `null`; a fraction of it is cut off.
- `log` is the natural logarithm. A negative number has no fractional power (`null`).
- `modulo` has the sign of the divisor and is exact before it is rounded to 34 digits.
- `abs` also takes durations. A number with a fraction is neither `odd` nor `even`.
- `number` takes `null` for a separator it does not have; without a decimal separator a point is one.
- `+`, `-` and `*` of two numbers cost 1 step more than other operators, and `/` 10 more. `log` and `exp` cost 100 steps, `**` 6 steps for each bit of a whole exponent (10 more if it is negative) and 200 for an exponent that is no `i64` integer, `sqrt` and `modulo` 10.
- They are computed with integers to 120 decimal places, without `f64`.

List functions (#39), where DMN 1.3 leaves a choice:
- A single value counts as a list of one; `null` does not (`null` with a warning). For `all` and `any`, `null` is an unknown condition and gives `null` without a warning. `min`, `max`, `sum`, `mean`, `median`, `mode`, `stddev`, `product`, `all`, `any`, `concatenate` and `union` also take several arguments, but by name only `list`.
- An empty list gives `null` with a warning for `min`, `max`, `sum`, `mean`, `median`, `stddev` (also one number) and `product`, `[]` for `mode`, `true` for `all` and `false` for `any`. A null entry makes the number functions, `min` and `max` `null` with a warning; `all` and `any` follow the ternary logic.
- `sum`, `mean`, `median` and `stddev` (of a sample) are exact and rounded once, so the order of the entries does not matter. `product` keeps 100 digits on the way. Only the result must be in range.
- Values of different types are different. A comparison that cannot be decided, such as a time with and one without an offset, gives `null` with a warning; in `list contains` a match still decides.
- `insert before`, `remove` and `list replace` need a position that exists, also counted from the end (-1), else `null`. `sublist` treats positions as `substring` does.
- `distinct values` and `union` keep the first of equal values. They compare every pair, which bounds the number of different values; see "Measured limits".
- `list replace` with a function argument is not supported, like every `function(…)`.
- Steps: one per element read or copied, and those of each comparison. Sorting costs the number of elements times the bits of that number, `product` 4 more per number, and a sum 1 per 16 digits between its largest and smallest scale and at least 1 per different scale (`stddev` three times that).

Filters and `instance of` (#40), where DMN 1.3 leaves a choice:
- The filter is evaluated with the first element: a number is a position, anything else makes it a condition, evaluated for every element. For an empty list it is evaluated without an element and without warnings, so a bare name is the outer variable: `[][a]` is `null` if `a` is a number, otherwise `[]`.
- A position counts from 1, or from the end if it is negative. 0, a fraction and a position outside the list give `null` with a warning.
- A condition keeps the elements for which it is `true`; `false` and `null` drop them. Any other type, also a number after the first element, makes the whole result `null` with a warning.
- A single value, also a range, counts as a list of one. `null` does not, as in the list functions (`null` with a warning); the TCK has no case for it.
- `item` and the entries of a context element hide outer variables; an entry named `item` hides the element. The names of entries are not known while compiling, so one with spaces needs backquotes, unless it is a key of a context literal earlier in the expression.
- `[` after the end of a range closes the range (`[1..a[`). A filter there needs parentheses: `[1..(a[1])]`.
- `instance of` binds tighter than arithmetic, also than a minus sign: `(-1) instance of number`. The longest type name wins: `x instance of date and time` is one test.
- `list`, `context`, `range` and `function` may stand without their parts. A context may have more entries than the type. `null` is only an instance of `Null`, but as an element, entry or bound it is of every type (TCK 0070). Nothing is an instance of a function type. A type name that is not built in is `feel-unsupported` at deployment.
- Steps: one per filter and per element, and those of the filter for each element; a position looks at the first element only. `instance of` costs a step per value it looks at. Measured in a release build: at most about 0.35 s for the default step limit (samples, not a proof).

Context, date and range functions (#41), where DMN 1.3 leaves a choice:
- `get value` gives `null` with a warning for an unknown key, as `.key` does, and takes no list of keys. A value it reads from a large input does not count as built.
- `context` ignores other entries than `key` and `value`; a key that repeats gives `null` with a warning. In `context merge` the last value of a key wins, at the place of the first. Both also take a single context.
- `context put` with a list of keys creates no contexts on the way: a key before the last that is missing or holds no context gives `null` with a warning, as does an empty list.
- The date functions take a date, or the local date of a date and time. Weeks are those of ISO 8601, so January 1 can be in week 53. Names are English. Text is not converted.
- `is` compares type and value: times with different offsets are different, also at the same instant, and so are values that `=` cannot compare. It never gives `null`.
- The range functions follow the formulas of DMN 1.3. A missing end, such as the start of `(< 5)`, lies beyond every value, so `includes((< 5), 1)` is `true` as `1 in (< 5)` is. An end that is `null` or cannot be compared gives `null` with a warning if the result depends on it.
- By name, `before(point, range)` and `before(range, point)` (also `after`) differ only in the order in which the arguments are written, so there it counts. The names only choose the order of the arguments; the form then follows from their types, so `before(point: [1..2], range: 5)` works. `key` and `keys` of `context put` both take a string or a list.
- Steps: finding a key in a context takes up to one comparison more than the size of the context has bits. It costs a step per 4 comparisons, and in each comparison one per 64 bytes of the key. This holds for paths, `get value`, `instance of`, variables and comparisons of contexts, and for each entry that is copied. So a changed context costs as much as a copy, on every level of the path.
- Not supported: `sort` (needs function definitions, DMN milestone), and `range` with a text, which is newer than DMN 1.3.

Pattern functions (#37), with the `regex` crate (linear-time search; only `std`, `perf`, `unicode-case` and `unicode-gencat`):
- Patterns are translated from XPath syntax. Back-references, Unicode blocks (`\p{Is…}`), unknown flags (also `q`) and syntax XPath does not have give `null` with a warning, as does a `replace` or `split` pattern that matches `""`.
- `.` leaves out `\n` and `\r` without the flag `s`. `\p`, `\i` and `\c` ignore the flag `i`, and in brackets cannot be combined with it.
- With the flag `m`, XPath has neither a line start nor a line end after a final line break. In `matches` and `replace`, a match that reaches the end of such an input, with a pattern that has `$` or a `^` within it, is `null` with a warning; a `^` that leads a top-level alternative only if the match starts there. `split` has no flags.
- `split("", ",")` gives `[""]`.
- The flag `i` compares by Unicode simple case folding.
- A `null` flags argument is the same as none.
- `max_regex_size` limits the compiled size and the source length; groups and subtracted classes nest at most 32 deep, and one class in brackets has at most 10,000 items.
- Steps: the pattern length with repetitions written out, times the input length (ADR-0037), once more for each captured group. A class counts by its items, and `|`, `^` and `$` count as one each. To compile: 10 per atom and 1000 per Unicode class, and the text of each class escape while translating. With the flag `i`, a class in brackets with a large set of characters costs more, once however often it is repeated. After each match, the rest of the input divided by 64, because finding all matches can take quadratic time.

Measured limits (#42), with `cargo run --release -p agata-feel --example bench -- worst <group>` (also `compile` and `memory`) on a virtual server with 2 cores of an AMD EPYC 7502, best of 3 runs. Almost 600 cases repeat an operator, a built-in function, a lookup in a wide context or a pair of these with expensive arguments until the default step limit stops them (the tool marks the few that end for another reason):

| Slowest cases at `max_steps` | Time |
|---|---|
| `-` with `log` | 0.64 s |
| entries of an element with 500,000 keys | 0.59 s |
| `log` | 0.59 s |
| `modulo`, operands far apart, with `sum` of one number | 0.55 s |
| `instance of` with 4,000 keys of a context with 500,000 | 0.55 s |
| `log` with a small context literal | 0.54 s |
| `log` with `sum` of one number | 0.54 s |
| `modulo`, operands far apart | 0.54 s |
| `**` with a large exponent and a variable | 0.53 s |
| `modulo` of other operands with `sum` | 0.53 s |

- Times vary between runs: the highest for any measured case with the current prices was 0.75 s. So a step of these cases costs at most about 0.75 µs, and `max_steps` stays at 1,000,000. These are samples, not a proof: another expression may cost more.
- Patterns take up to about 0.45 s, mostly for compiling them again and again.
- Compiling: of the longest allowed expressions that were measured, the slowest takes about 45 ms, also one that reaches the limit for names.
- Memory: among the measured cases, a value of the greatest weight takes up to about 36 MiB, and an evaluation that keeps as many of them as its steps allow up to about 150 MiB.
- Comparing two texts costs its step and one per 64 bytes of the shorter one (#70, one per byte before). `=` of texts with different lengths reads no bytes and costs only its step. The slowest measured case with texts takes about 0.25 s: comparing two lists of 200,000 contexts with four keys and texts of 63 bytes each, scattered in memory (group `wide`).
- `distinct values` and `union` reach the step limit at about 1,410 different numbers or texts of up to 63 bytes, such as UUIDs, and at about 700 texts of 200 bytes. `union` of a list with itself takes 999 of them, because every value is searched twice. That is enough for lists of IDs in a form or an order, not for bulk data; `max_steps` can be raised.

Tests:
- TCK 0001, 0012, 0013 (expected failure), 0050–0063, 0067–0070, 0080–0084, 0094–0098, 1100–1111, 1140–1147, 1155, 1156
- the loop and doubling attacks from ADR-0037; dropping the largest allowed value does not overflow the stack
- regex: a pattern that is too large, back-references, a slow pattern on long input
- worst case at `max_steps`: at most 1 s in a release build, otherwise adjust the default

### Feature 4

**Expressions in the engine** (ENG-12, ENG-13, VAR-1, DEP-3, NFR-15; ADR-0036)

Scope:
- `agata_engine::expr`: compiles the table and reports all errors of a model with line and offset
- strict conditions, mapping values, typed targets
- `Value` to and from variables (ADR-0034 points 5 to 7, ADR-0048), as `agata_engine::variable`
- evaluated identifiers (topic, assignee, candidates, references, keys, tenant) pass the same check as literals. `agata-model` makes that check public. This closes the open item in `m1-deferred.md`; M3 must use these functions.
- JUEL entries compile through the translation of feature 5

```rust
pub struct CompiledExpressions { /* parallel to CompiledProcess::expressions */ }
pub fn compile_expressions(p: &CompiledProcess, o: &ExprOptions) -> (CompiledExpressions, Vec<Diagnostic>);
impl CompiledExpressions {
    // `Evaluation` holds the clock and the budget of the command (#81). The clock
    // is read once per call; limits and zone come from `ExprOptions`.
    // Warnings are kept on success too.
    pub fn condition(&self, id: ExprId, variables: &dyn Variables, evaluation: &mut Evaluation)
        -> Result<Condition, ExprError>;
    pub fn value(&self, id: ExprId, variables: &dyn Variables, evaluation: &mut Evaluation)
        -> Result<Evaluated, ExprError>;
    pub fn identifier(&self, id: ExprId, variables: &dyn Variables, evaluation: &mut Evaluation)
        -> Result<Typed<String>, ExprError>;
    // Also `identifier_list` (all expressions of one field), `priority` (i32)
    // and `timestamp` (ADR-0047).
}
```

Tests:
- error positions with a leading `=`, several lines and XML escapes (approximate, ADR-0023)
- conditions returning null, a number or a string fail and carry the warnings
- number round trips: `i64` limits, 0.1, 34 digits; dates; contexts
- an evaluated topic with a bidi character is rejected; the source never appears as a value
- fixture `agata/feel.bpmn` compiles; time to compile 1,000 expressions is recorded

Recorded (2026-12-22, release build, 2 cores): 1,000 conditions of the form `if amount > 100 and region = "EU" then manager else clerk` compile in about 4 ms.

### Feature 5

**JUEL translation** (ENG-21, NFR-14, DEP-5; ADR-0039, ADR-0053; evidence and result pairs: [juel-table.md](juel-table.md))

Scope: the JUEL parser, the translator, composite text, `strict_expressions`, the diagnostics, the FEEL text for `migrate check`. Needs `string join` and `get value` from feature 3.

The translator (#72) includes the JUEL mode in the evaluator (ADR-0053).

Built in #72, in `agata_feel::juel`:
- `translate` gives the FEEL text, the compiled expression and whether values are put into text (for `juel-text-format`). Otherwise it gives the first reason in the source, with its kind and byte range.
- The FEEL text has only the parentheses that FEEL needs. A property test checks that random trees keep their structure.
- `a ? b : now()` is not translated, because Camunda 7 reads a function `b:now`. `a ? b : (now())` works.
- Positions beyond 32 bits are not translated, because Java cuts them off.
- Among the measured expressions of the longest allowed size, translating takes at most about 35 ms and evaluating about 70 ms (release build, 2 cores).

Built in #73, in `agata_engine::expr`:
- `compile_processes` translates JUEL, with `strict_expressions` and the diagnostics `juel-syntax`, `juel-untranslatable` and `juel-text-format` (ADR-0054). JUEL sources and their FEEL texts count towards `max_total_source`.
- `CompiledExpression::Juel` keeps the FEEL text for `migrate check`. Escape it where it is shown.
- `ExprError::Failed` keeps the kind of the failed operation. Conditional events (not parsed yet) must treat `ExprError::UnknownVariable` as `false`.
- In the fixture, `${payments.charge(order)}` is a `camunda:expression`, so the parser reports it as `java-delegate-as-external-task`. In other fields it is `juel-untranslatable`.

Tests:
- the result pairs of juel-table.md
- one test per row of the ADR-0039 table, and one per untranslatable construct
- result pairs (JUEL in Camunda 7 vs Agata) for null, strings holding numbers and `empty`: equal, or an error
- an unknown variable is an error for JUEL and a warning for FEEL (in conditions an error too, ADR-0060)
- the `camunda7/*.bpmn` fixtures: `${amount < 1000}` works, `${payments.charge(order)}` is reported
- limits and proptest as for FEEL; the translated text is at most 64 KiB

## 4. Decisions → ADRs

| ADR | Decision |
|---|---|
| [0033](../adr/0033-own-feel-implementation.md) | Own implementation, not DSNTK |
| [0034](../adr/0034-feel-numbers-decimal128.md) | 34-digit decimals on `bigdecimal` |
| [0035](../adr/0035-jiff-for-dates.md) | `jiff` replaces `chrono` |
| [0036](../adr/0036-feel-error-semantics.md) | Deployment errors, `null` with warnings, strict conditions |
| [0037](../adr/0037-feel-resource-limits.md) | Deterministic limits |
| [0038](../adr/0038-feel-scope-and-conformance.md) | Scope, names, TCK |
| [0039](../adr/0039-juel-to-feel-translation.md) | JUEL translation rules |
| [0054](../adr/0054-juel-problems-at-deployment.md) | Which JUEL problems stop a deployment |

Doc changes (done): architecture §3.4 (decimal results), §3.5 (where compilation happens, "AST rewriter" → FEEL text), §12 (M2 row without DSNTK); requirements §5 (FEEL/DMN row).

## 5. Decided questions

**Q1. How is a time or duration stored when a mapping produces one?** As an ISO 8601 string such as `"PT1H"`; expressions read it back with `duration(x)` (owner, 2026-12-22; ADR-0034 point 7).

## 6. Risks

1. **Effort of the built-in functions.** The TCK list shows progress; feature 4 does not depend on feature 3.
2. **Limits are measured on samples** (feature 3); they are configurable.
3. **JUEL behavior** is written down from knowledge of Camunda 7 and has not been checked against a running engine. The ADR-0039 table was checked against the Camunda 7 source (#71, [juel-table.md](juel-table.md)).
4. **`bigdecimal` edge cases** (`exp`, `log`, large powers): `log` may need our own code. Feature 3 decides from TCK 0052 and 0053.
5. **TCK license**: the README and the license file disagree, so CI downloads the cases instead of copying them (ADR-0038).

## 7. Weakest points

1. **Strict conditions** may cause many incidents in migrated models. If so: an option per deployment, not a softer default.
2. **Heap-allocated numbers** could be slow in large decision tables. If so: replace the inside of `Number`.
3. **Hand-written parser**: names and ranges (`]a..b[`) make FEEL's grammar ambiguous in places. If the TCK shows trouble: compare with DSNTK's grammar.

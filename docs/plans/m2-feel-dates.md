# M2 feature 2: dates, times and durations; `chrono` removed

Issue #9. Scope approved in [`m2-feel.md`](m2-feel.md) §3 "Feature 2".

## 1. Goal & scope

FEEL expressions can read, compare and calculate with dates, times and durations, and Agata uses one date library.

| Req | Covered here |
|---|---|
| ENG-12 | Temporal values, `@"…"`, conversion functions, arithmetic, properties |
| ENG-20 (part) | ISO 8601 text to and from durations and dates; no timer scheduling |
| NFR-10 | `Clock` on jiff; `now()` and `today()` come from the caller |
| NFR-15 | Limits for the new operations (§2.7) |

**Out of scope**
- Timer cycles and cron (M1b/M5), `timestamptz` mapping (M4).
- The engine setting for the default time zone: feature 4, where the engine first evaluates expressions.
- Feature 3: `string()`, `instance of`, filters, named arguments, `is`, `day of year`, range properties. 0100 alone has 66 cases that need `string()`; they stay on the expected-failures list.

No DB changes, no migrations. No change to `docs/03-architecture.md`.

## 2. Design

### 2.1 jiff facts (checked against the 1.1.1 source and a probe program)

- MSRV 1.85, license `Unlicense OR MIT`; features `std` and `tzdb-bundle-always` with `default-features = false`. It pulls in `jiff-core` and `jiff-tzdb` only.
- Require **`1.1.1`**: 1.1.0 fixed a wrong `None` from `SignedDuration::checked_sub`.
- The zoned type is `jiff::ZonedDateTime` (`Zoned` before 1.0). Others used: `Timestamp`, `SignedDuration`, `civil::{Date, Time, DateTime}`, `tz::{TimeZone, TimeZoneDatabase, Offset}`.
- Civil years −9999 to 9999, year 0 exists. `Timestamp` ends earlier: −9999-01-02T01:59:59Z and 9999-12-30T22:00:00.999999999Z. A zoned value on the outermost days therefore fails although its date is valid.
- `TimeZone::to_ambiguous_zoned_datetime(dt).compatible()`: Berlin 2026-03-29T02:30 → 03:30+02:00; 2026-10-25T02:30 → +02:00.
- `ZonedDateTime::checked_add(SignedDuration)` adds elapsed time.

Traps:
- `==` on `ZonedDateTime` compares instants only.
- `TimeZone::fixed(Offset::UTC).iana_name()` is `Some("UTC")`, so the name cannot tell `Z` from `@UTC`.
- The database accepts `Etc/Unknown` (no `iana_name`); Agata rejects it. Lookup ignores case and returns the canonical spelling.
- `SignedDuration::from_nanos_i128`, `from_hours`, `from_mins`, `abs` and the operators panic on overflow. Use `checked_*` and `unsigned_abs`.
- jiff prints negative years with six digits (`-002017`), so Agata has its own formatter.

### 2.2 Types: new module `crates/agata-feel/src/temporal.rs`

jiff does not appear in the public API (ADR-0035 point 1).

```rust
pub struct Date(civil::Date);
pub struct Time { time: civil::Time, zone: Zone }         // Zone: Local | Offset(Offset) | Named(TimeZone)
pub struct DateTime(Moment);                              // Moment: Local(civil::DateTime) | Offset(ZonedDateTime) | Named(ZonedDateTime)
pub struct DaysTimeDuration(SignedDuration);
pub struct YearsMonthsDuration(i64);                      // months

#[non_exhaustive] pub enum TemporalError { Invalid, OutOfRange }
// each type: FromStr<Err = TemporalError>, Display, Clone, Debug, PartialEq, Eq

impl DateTime {
    /// `zone` as in FEEL text: `Z`, `+02:00` or `Europe/Berlin`.
    pub fn from_unix(seconds: i64, nanoseconds: i32, zone: &str) -> Result<Self, TemporalError>;
}
```

- `Value` gains `Date`, `Time`, `DateTime`, `DaysTimeDuration`, `YearsMonthsDuration`; `type_name` returns the FEEL names (`date and time`, `days and time duration`, …). Weight 16, depth 0.
- Rust `==` is **structural** (local fields, offset, zone name), so tests and the TCK runner notice a lost offset. The FEEL operator `=` is separate (§2.5).
- Time zones come from a `static LazyLock<TimeZoneDatabase>` with `TimeZoneDatabase::bundled()`, not from the global database.

### 2.3 Text format

Own strict parser and formatter, following the XML Schema lexical forms plus `@zone` (TCK 1115–1117, 1120).

| Part | Accepted | Rejected (TCK) |
|---|---|---|
| Year | `-?` and 4 to 9 digits, no leading 0 beyond 4 | `998`, `01211`, `+2012`, 10 digits |
| Time | `HH:MM:SS` with 0–9 fraction digits; `24:00:00` is 00:00 of the next day | `7:00:00`, `07:20`, `23:59:60`, `24:00:01` |
| Offset | `Z`, `±HH:MM`, `±HH:MM:SS` up to ±14:00; `-00:00` is `Z` | `+19:00`, `+5`, `+02:00@Europe/Paris` |
| Days/time duration | `-?P(nD)?(T(nH)?(nM)?(n(.f*)?S)?)?`, at least one part; `PT0.S` is valid | `P`, `P0`, `P1H`, `1D` |
| Years/months duration | `-?P(nY)?(nM)?` | mixed forms such as `P1Y1D` |

- Years of 5 to 9 digits and overflowing durations are `OutOfRange`, everything else is `Invalid`.
- `date and time("2012-12-24")` is midnight, but `@"2012-12-24"` is a date.
- Output is normalized: `P1D` for `PT24H`, `P2Y2M` for `P26M`, `PT0S`, `P0M`, fraction without trailing zeros, `Z` for offset 0, seconds always written.

### 2.4 Literals and functions

- **`@"…"`** is checked when compiling and becomes `NodeKind::Literal`. `Invalid` → `CompileErrorKind::Syntax`, `OutOfRange` → `Unsupported`, with the span of the whole literal (ADR-0042 point 1).
- **Functions**: new module `builtins.rs`. Feature 3 adds variants; nothing else is prepared for it.

```rust
pub(crate) enum Function { Date, Time, DateAndTime, Duration, YearsAndMonthsDuration, Now, Today }
impl Function { pub(crate) fn find(name: &str) -> Option<Self>; pub(crate) fn accepts(self, arguments: usize) -> bool; }
// ast: NodeKind::Call(Function, Vec<Node>)
```

- Arity: `date` 1 or 3, `time` 1, 3 or 4, `date and time` 1 or 2, `duration` 1, `years and months duration` 2, `now` and `today` 0. Otherwise `WrongArguments`.
- A `:` after an argument is reported as `Unsupported` ("named arguments").
- **Names with spaces** (ADR-0038 point 1): the lexer matches `date and time` and `years and months duration` only when `(` follows, so `date and time` with two boolean variables stays a conjunction. `time offset` always matches. `date` and `time` without `(` remain variables.
- A bad argument (null, wrong type, unparsable text) gives `null` with a warning. The warning never contains the argument text.
- Conversions: `date(date and time)` takes the local date; `time(date)` is `00:00:00Z`; `time(date and time)` keeps the zone; `date and time(d, t)` takes the date of `d` and the time **and zone** of `t`; the offset argument of `time` may be null and must be whole seconds within ±14 h.
- `years and months duration(from, to)` counts whole months between the two **local dates**; times and zones do not count (TCK 1121 024, 034).
- `now()`/`today()`: `EvalContext` gains `pub now: &'a DateTime`. One value carries the instant and the zone, so it cannot change during an evaluation. `today()` is its local date.

### 2.5 Equality and order (ADR-0042)

| Types | `=`, `<` |
|---|---|
| date – date | calendar |
| date and time | both local: calendar; both with offset or zone: instant; mixed: `null` |
| time | both local, or same zone name: clock time; both with offset: clock time minus offset; otherwise `null`, because the offset of a zone depends on the date |
| durations | same kind: length; days/time against years/months: `null` |
| different types, e.g. date – date and time | `null` |

- All with nanosecond precision. **Deviation:** the TCK ignores fractions of a second in `=` (0068 `time_005`, `datetime_003_a`). Both stay on the list.
- `null` comes with a warning; for mixed values it says that one side has no offset.
- Ranges, `in` and `between` accept all five types as bounds.

### 2.6 Arithmetic and properties (TCK 0100, 0099, 0074)

| Operation | Result |
|---|---|
| date and time ± days/time | elapsed time; `P1D` is always 24 h, also across a DST change |
| date and time ± years/months | calendar months on the local value, day limited to the end of the month, then `compatible` |
| date ± days/time | counted from midnight, then the date: `2021-01-02 − PT1S` = `2021-01-01` |
| date ± years/months | as above: January 31 + `P1M` = February 28 or 29 |
| time ± days/time | wraps around midnight, keeps the zone |
| date − date; date and time − date and time | days/time duration; mixed local and zoned: `null` |
| date − zoned date and time (and reverse) | the date counts as midnight UTC; with a local one: `null` |
| time − time | days/time duration; `null` where §2.5 gives `null` |
| duration ± duration, −duration | same kind only |
| duration × number, number × duration, duration ÷ number | truncated to whole nanoseconds or months |
| duration ÷ duration | number, same kind only; divisor 0: `null` |

- Date-only calculations use `civil::DateTime`, not `Timestamp`, because of the narrower `Timestamp` range.
- Everything else is `null` with `TypeMismatch`; out of range is `null` with `NoResult`.
- `Number` gains `pub(crate) fn from_i128(i128) -> Option<Self>` and `pub(crate) fn trunc_to_i128(&self) -> Option<i128>`. The second one checks the exponent first, so `1e6000` allocates nothing.

Properties:
- date: `year`, `month`, `day`, `weekday` (Monday = 1); time: `hour`, `minute`, `second`, `time offset`, `timezone`; date and time: all of them
- days/time duration: `days`, `hours`, `minutes`, `seconds`; years/months duration: `years`, `months`. All parts of a negative duration are negative.
- `second` and `seconds` are whole numbers. `time offset` and `timezone` are `null` without a warning if the value has none; for a time with a zone name, `time offset` is `null` with a `NoResult` warning.
- Any other property: `null` with `UnknownKey`. `list.year` works through the existing path rule.

### 2.7 Limits (ADR-0037)

All operations take constant time except parsing. Text conversions pay one step per byte before they parse, and digit runs are parsed with checked arithmetic. No new limit is needed.

### 2.8 `chrono`

Only `clock.rs` and the `sqlx` feature use it. In a trial copy, removing both took `chrono` out of `Cargo.lock`, and `cargo deny check` passed without the exception.

```rust
pub trait Clock: Send + Sync { fn now(&self) -> jiff::Timestamp; }
impl ManualClock { pub fn new(start: Timestamp) -> Self; pub fn advance(&self, by: SignedDuration); }
```

## 3. Test plan (TDD order)

Unit tests go next to the code, language tests into `tests/language.rs`, hostile input into `tests/limits.rs`.

| # | Test | Behavior |
|---|---|---|
| 1 | `manual_clock_advances` | existing test, on `Timestamp` and `SignedDuration` |
| 2 | `dates_parse_and_print` | round trip incl. `-2017-12-31`, `0000-01-01`, leap day; rejects §2.3 and `2023-02-29` |
| 3 | `times_parse_and_print` | fractions, offsets with seconds, `-00:00` → `Z`, zone names, `24:00:00`; rejects §2.3 |
| 4 | `date_times_parse_and_print` | all zone forms; `T24:00:00` on December 31; `Etc/Unknown` rejected |
| 5 | `years_out_of_range` | `99999-12-31` is `OutOfRange`, ten digits `Invalid`; a zoned value on 9999-12-31 does not panic |
| 6 | `berlin_gap_and_overlap` | 02:30 → 03:30+02:00; the ambiguous 02:30 has the earlier offset |
| 7 | `rust_equality_is_structural` | the same instant with another offset, and `Z` against `@UTC`, are not `==` |
| 8 | `from_unix_uses_the_zone` | `Z`, `+02:00`, `Europe/Berlin`; an unknown zone is an error |
| 9 | `days_time_durations_parse_and_normalize` | TCK 1120 forms, negative, `PT0.S`, ten fraction digits rejected |
| 10 | `years_months_durations_parse_and_normalize` | `P26M` → `P2Y2M`, `P0Y` → `P0M` |
| 11 | `duration_overflow_is_out_of_range` | 30-digit counts in every position |
| 12 | `at_literals` | each type; `@"2012-12-24"` is a date |
| 13 | `invalid_at_literals_are_compile_errors` | `@"foo"`, `@"2023-02-29"`, `@1`: `Syntax`; year 99999: `Unsupported`; spans |
| 14 | `date_and_time_functions` | §2.4 conversions |
| 15 | `duration_functions` | both kinds from text; month difference in both directions, month ends |
| 16 | `bad_arguments_give_null_and_a_warning` | null, wrong type, bad text, fractional day number; the text is not in the message |
| 17 | `function_arity_and_named_arguments` | `date()`, `date(1,2)`: `WrongArguments`; `date(from: x)`: `Unsupported` |
| 18 | `spaced_names_only_match_calls` | variables `date` and `time`; `date and time("…")`; `foo(1)` still unknown |
| 19 | `conversion_pays_for_its_text` (limits) | a large input string hits `Steps`, no panic |
| 20 | `temporal_equality` | §2.5 table; `+01:00` equals `@Europe/Paris` in winter |
| 21 | `temporal_order_ranges_and_in` | `<`, `between`, `in`, mixed bounds rejected |
| 22 | `fractions_of_a_second_count` | documents the deviation |
| 23 | `mixed_local_and_zoned_is_null_with_a_warning` | for `=`, `<` and `−` |
| 24 | `adding_durations_to_dates_and_times` | §2.6; midnight wrap; negative years |
| 25 | `adding_a_day_across_dst_is_24_hours` | Berlin 2026-03-28T12:00 + `P1D` = 13:00 |
| 26 | `adding_months_limits_the_day` | January 31 + `P1M`, leap year, February 29 + `P1Y`, result in a DST gap |
| 27 | `subtracting_temporal_values` | §2.6 incl. date − zoned |
| 28 | `scaling_durations` | truncation toward zero, ÷ 0, ÷ duration, negation |
| 29 | `arithmetic_out_of_range_is_null` | 9999-12-31 + `P1D`, longest duration + itself, negating the shortest, × `1e6000` |
| 30 | `properties` | every property per type, negative durations, missing zone, `list.year` |
| 31 | `now_and_today` | `now() = now()`; both follow the zone of the context around midnight |

## 4. Steps

Each step is one commit and ends with fmt, clippy `-D warnings`, `cargo test --workspace` and the TCK run green. From step 4 on, `TCK_UPDATE=1` rewrites the list; the diff may only remove IDs, and remaining reasons are updated by hand.

The numbers of new passes are estimates from the text of the cases, not from a run. Expected overall: from 600 to about 1,790 of 3,011.

| Step | Title | Design | Tests | Files | TCK |
|---|---|---|---|---|---|
| 1 | jiff replaces `chrono` in `Clock` | 2.1, 2.8 | 1; `cargo deny check`; `grep chrono Cargo.lock` finds nothing | root and engine `Cargo.toml`, `Cargo.lock`, `clock.rs`, `deny.toml` | – |
| 2 | Date, time, and date and time values | 2.1–2.3 | 2–8 | feel `Cargo.toml`, new `temporal.rs`, `lib.rs` (exports) | – |
| 3 | Duration values | 2.2, 2.3 | 9–11 | `temporal.rs`, `lib.rs` | – |
| 4 | Values and `@"…"` literals | 2.2, 2.4 | 12, 13 | `value.rs`, `parser.rs` `primary`, `tests/tck.rs` `value()` (reads `date`, `time`, `dateTime`, `duration`) | 0093: 7; the `error_when_*` cases of 0100 without functions; 0099: 3 |
| 5 | Conversion functions | 2.4, 2.7 | 14–19 | new `builtins.rs`, `ast.rs`, `lexer.rs` `next`, `names.rs`, `parser.rs` `name`, `eval.rs` | 1115: 43, 1116: 73, 1117: 69, 1120: 47, 1121: 32, 0075: 5 |
| 6 | Equality, order, ranges | 2.5 | 20–23 (23 without `−`) | `temporal.rs`, `eval.rs` `equal`, `order`, `range`, `compare` | 0068: 43, 0071: 25, 0072: 209 |
| 7 | Arithmetic | 2.6 | 23 (`−`), 24–29 | `temporal.rs`, `number.rs`, `eval.rs` `arithmetic`, `Negate` | the rest of 0100 (632 with step 4); 0099: 4 |
| 8 | Properties, `now` and `today` | 2.4, 2.6 | 30, 31 | `eval.rs` `EvalContext`, `path`; `builtins.rs`; all callers in tests and the crate example | 1148, 1149: `now(123)`, `today(123)` |

Notes for the developer:
- Step 4 changes the test in `language.rs` that expects `@"P1D"` to be `Unsupported`.
- Until step 8, `now` and `today` stay unknown functions; add their two variants there.
- **TCK 0074 never runs**: the runner skips the whole model because one decision is a boxed context. Test 30 covers its properties instead. Likewise 1148/1149 `001` need `instance of` (feature 3).
- Stay on the list for good: 0093 `test_001` (rejected at deployment), the two cases in §2.5, years beyond 9999 (1115, 1117).

## 5. Decisions → ADRs

- [ADR-0042](../adr/0042-feel-temporal-semantics.md) (Proposed): what Agata does where FEEL leaves room for temporal values, and the deviation on fractions of a second.
- Follows ADR-0012, 0034, 0036, 0037 and 0038. ADR-0042 point 1 narrows one sentence of **ADR-0035**: a year beyond 9999 gives `null` with a warning at run time, but in an `@` literal it is a deployment error.

## 6. Risks & open questions

**For the owner**
- **Q1.** Fractions of a second count in `=` (ADR-0042 point 2). Recommended; the alternative passes two more TCK cases but makes `a = b` and `a < b` true together.

**Risks**
1. The DMN 1.3 text could not be opened (omg.org blocks the download), so semantics rest on the pinned TCK cases. Where no case exists, the plan decides: month-end limit, DST, times with zone names, whole `second`. bpmn-expert should check these against §10.3.2.3 and tables 53–56.
2. `date and time` text in a DST overlap loses which of the two instants was meant, so a mapping that stores it (ADR-0034 point 7) can shift it by one hour. Text with an offset is safe.
3. `2026-12-22T10:00:00@Europe/Berlin` is not ISO 8601. Feature 4 must decide what a mapping stores for values with a zone name.

## 7. Self-critique

1. **Own date parser.** More code than using jiff's. If it proves faulty: parse the parts with jiff after a strict check of the shape.
2. **`P1D` as 24 hours** surprises people who expect "same time tomorrow" across a DST change. If users complain: document `date and time(date(x) + @"P1D", time(x))`; the type cannot tell `P1D` from `PT24H`.
3. **Step 5 is the largest** (lexer, parser and evaluator together). If it grows too big: move `years and months duration` and the spaced names into their own commit.

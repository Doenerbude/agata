# M2 feature 2: dates, times and durations; `chrono` removed

Issue #9. Scope approved in [`m2-feel.md`](m2-feel.md) §3 "Feature 2".

## 1. Goal & scope

FEEL expressions can read, compare and calculate with dates, times and durations, and Agata uses one date library.

| Req | Covered here |
|---|---|
| ENG-12 | Temporal values, `@"…"`, conversion functions, arithmetic, properties |
| NFR-10 | `Clock` on jiff; `now()` and `today()` come from the caller |
| NFR-15 | Limits for the new operations (§2.7) |

**Out of scope**
- ENG-20: timers need their own duration parser, because FEEL rejects `P1W`, `P1M15D` and `P1Y1D`, which are valid ISO 8601. `timestamptz` mapping (M4).
- The engine setting for the default time zone: feature 4, where the engine first evaluates expressions.
- Feature 3: `string()`, `instance of`, filters, named arguments, `is`, `day of year`, range properties. 0100 alone has 66 cases that need `string()`; they stay on the expected-failures list.

No DB changes or migrations. No change to `docs/03-architecture.md`.

## 2. Design

### 2.1 jiff facts (checked against the 1.1.1 source and probe programs)

- MSRV 1.85, license `Unlicense OR MIT`; features `std` and `tzdb-bundle-always` with `default-features = false`. It pulls in `jiff-core` and `jiff-tzdb` only. Require **`1.1.1`**: 1.1.0 fixed a wrong `None` from `SignedDuration::checked_sub`.
- Civil years −9999 to 9999, year 0 exists. `Timestamp` and `ZonedDateTime` end earlier (9999-12-30T22:00Z), so Agata does not store them (§2.2).
- `TimeZone::to_ambiguous_zoned_datetime(dt).offset()` gives `Unambiguous`, `Gap` or `Fold` with the offsets, and works on the first and last civil day too.
- A zone never had a transition exactly if `preceding(Timestamp::MAX).next()` is `None`: true for `UTC`, `Etc/UTC`, `GMT`, `Etc/GMT+5`; false for Berlin, Tokyo, Kolkata. `to_fixed_offset()` fails for `Etc/UTC`, so do not use it.

Traps:
- `Span::new().months(n)` and the other unit setters **panic** outside their range (months: ±239,976). Use `try_months`.
- `SignedDuration::new` (nanosecond carry), `from_nanos_i128`, `from_hours`, `from_mins`, `abs` and the operators panic on overflow. Use `checked_*` and `unsigned_abs`.
- The database accepts `Etc/Unknown` (no `iana_name`); Agata rejects it. Lookup ignores case and corrects it, but `iana_name()` keeps an alias as written.
- `TimeZone ==` treats aliases as equal (`Asia/Calcutta` and `Asia/Kolkata`). FEEL comparison uses it; the structural Rust `==` compares `iana_name()`, so do not derive `PartialEq` on `Zone`.
- jiff prints negative years with six digits (`-002017`), so Agata has its own formatter.

### 2.2 Types: new module `crates/agata-feel/src/temporal.rs`

jiff does not appear in the public API (ADR-0035 point 1).
```rust
pub struct Date(civil::Date);
pub struct Time { time: civil::Time, zone: Zone }
enum Zone { Local, Offset(Offset), Named(TimeZone) }
pub struct DateTime { local: civil::DateTime, zone: Zone, offset: Option<Offset> }  // offset: None only for Local
pub struct DaysTimeDuration(SignedDuration);
pub struct YearsMonthsDuration(i64);                      // months
#[non_exhaustive] pub enum TemporalError { Invalid, OutOfRange }
// each type above: FromStr<Err = TemporalError>, Display, Clone, Debug, PartialEq, Eq
/// `Z`, `+02:00` or `Europe/Berlin`; never local. An unknown zone fails here, once at startup.
pub struct DefaultZone(Zone);                             // FromStr<Err = TemporalError>
/// The instant and zone of one evaluation.
pub struct Now(DateTime);                                 // Display, Clone, Debug, PartialEq, Eq; no FromStr
impl Now { pub fn new(seconds: i64, nanoseconds: i32, zone: &DefaultZone) -> Result<Self, TemporalError>; }
impl DateTime {
    fn instant(&self) -> Option<SignedDuration>;          // since 1970 UTC: local − EPOCH − offset; None if local
    fn at(instant: SignedDuration, zone: &Zone) -> Option<Self>;
    fn resolve(local: civil::DateTime, zone: &Zone, prefer: Option<Offset>) -> Option<Self>;
}
```

- **Range:** every civil value from −9999-01-01 to 9999-12-31 works with any offset or zone, so `9999-12-31T23:59:59Z` is valid. Instants are `SignedDuration`, which is far wider than the civil range.
- `at` asks the zone for its offset with the instant clamped to `Timestamp::MIN..=MAX`; only the outermost two days are affected, and no zone changes its offset there.
- `resolve`: `Fold` takes `prefer` if it is one of the two offsets, otherwise the earlier one (`before`); `Gap` moves the local value forward by `after − before` and takes `after`. This is ADR-0035 point 4.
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

- `OutOfRange`: years of 5 to 9 digits, `9999-12-31T24:00:00`, more than nine fraction digits, and overflowing durations. Everything else is `Invalid`. The parser stays strict: `+0100` without a colon, as Camunda 7 writes it, is `Invalid` (§6, risk 3).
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

- Arity: `date` 1 or 3, `time` 1, 3 or 4, `date and time` 1 or 2, `duration` 1, `years and months duration` 2, `now` and `today` 0. Otherwise `WrongArguments`. Arguments are parsed through `bracketed`, like `not(…)`, so the nesting limit applies.
- A `:` after an argument is reported as `Unsupported` ("named arguments").
- **Names with spaces** (ADR-0038 point 1): the lexer matches `date and time` and `years and months duration` only when `(` follows, so `date and time` with two boolean variables stays a conjunction. `time offset` always matches. `date` and `time` without `(` remain variables.
- A bad argument (null, wrong type, unparsable text) gives `null` with a warning. The warning never contains the argument text.
- Conversions: `date(date and time)` takes the local date; `time(date)` is `00:00:00Z`; `time(date and time)` keeps the offset or the zone **name** (TCK 1116 `036`); `date and time(d, t)` takes the date of `d` and the time **and zone** of `t`; the offset argument of `time` may be null and must be whole seconds within ±14 h.
- `time(h, m, s)`: `s` may have a fraction (TCK 0007 expects `12:59:01.3-01:00`), cut to whole nanoseconds; it must be below 60. All other number arguments must be whole.
- `years and months duration(from, to)` counts whole months between the two **local dates**; times and zones do not count (TCK 1121 024, 034). Day numbers are compared without a month-end rule, as in Camunda: January 31 to February 28 is `P0M`. Swapping the arguments negates the result.
- `now()`/`today()`: `EvalContext` gains `pub now: &'a Now`, so the value is never local and cannot change during an evaluation. `today()` is its local date. Zone `Z` prints `…Z`, zone `UTC` prints `…@UTC`; both compare alike. Feature 4 uses **`Z`** as the default, so that the text of `now()` is ISO 8601.

### 2.5 Equality and order (ADR-0042)

| Types | `=`, `<` |
|---|---|
| date – date | calendar |
| date and time | both local: calendar; both with offset or zone: instant; mixed: `null` |
| time | both local: clock time; otherwise the rule below |
| durations | same kind: length; days/time against years/months: `null` |
| different types, e.g. date – date and time | `null` |

**Times with an offset or zone.** A time *has an offset* if it was written with one or if its zone never had a transition (`UTC`, `Etc/GMT+5`).
1. Both have an offset: clock time minus offset, **not wrapped** at midnight. `23:30:00-01:00` is 24:30 UTC, so it is later than `00:45:00Z` and not equal to `00:30:00Z`.
2. Same zone, aliases included (jiff `==`): clock time.
3. Otherwise (local against zoned, or a zone with transitions against anything else): `null`.

- The rule also holds for `time(now())`, `time − time` and range bounds. `a < b` exactly if `a − b` is negative.
- All with nanosecond precision. **Deviation:** the TCK ignores fractions of a second in `=` (0068 `time_005`, `datetime_003_a`). Both stay on the list.
- `null` comes with a warning. For two values of the same type it says what to do: "add an offset or zone", or "use a time with the same zone name".
- `equal` and `order` **return** why there is no answer: type mismatch, or undecided with the advice text, if two temporal values **of the same type** cannot be compared. This also holds from inside nested lists. Do not keep it as a flag in the evaluator: it would leak into later comparisons.
- **Lists in `in`:** if a comparison is undecided and nothing else matches, the result is `null` with a warning. This includes the comparison with the whole list and both bounds of a range. Elements of another type stay "no match" (TCK 0072).
- **Ranges, `in`, `between`** accept all five types. `range()` also rejects two bounds that cannot be compared with each other (`[local..zoned]`).

### 2.6 Arithmetic and properties (TCK 0100, 0099, 0074)

| Operation | Result |
|---|---|
| date and time ± days/time | elapsed time; `P1D` is always 24 h, also across a DST change |
| date and time ± years/months | calendar months on the local value, day limited to the end of the month, then `resolve` with the old offset as `prefer`; so `+ @"P0M"` changes nothing |
| date ± days/time | counted from midnight, then the date: `2021-01-02 − PT1S` = `2021-01-01` |
| date ± years/months | as above: January 31 + `P1M` = February 28 or 29 |
| time ± days/time | wraps around midnight, keeps the zone |
| date − date; date and time − date and time | days/time duration; mixed local and zoned: `null` |
| date − zoned date and time (and reverse) | the date counts as midnight UTC, without a warning (TCK 0100; exception in ADR-0042 point 3); with a local one: `null` |
| time − time | days/time duration, signed and not wrapped (TCK 0100: `-PT1H`); `null` where §2.5 gives `null` |
| duration ± duration, −duration | same kind only |
| duration × number, number × duration, duration ÷ number | truncated to whole nanoseconds or months |
| duration ÷ duration | number, same kind only; divisor 0: `null` |

- Everything else is `null` with `TypeMismatch`; out of range is `null` with `NoResult`.
- `Number` gains `pub(crate) fn from_i128(i128) -> Option<Self>` and `pub(crate) fn trunc_to_i128(&self) -> Option<i128>`. The second one checks the exponent first, so `1e6000` allocates nothing.

Properties:
- date: `year`, `month`, `day`, `weekday` (Monday = 1); time: `hour`, `minute`, `second`, `time offset`, `timezone`; date and time: all of them
- days/time duration: `days`, `hours`, `minutes`, `seconds`; years/months duration: `years`, `months`. All parts of a negative duration are negative.
- `second` and `seconds` are whole numbers. `time offset` and `timezone` are `null` without a warning if the value has none; for a time whose zone has transitions, `time offset` is `null` with a `NoResult` warning.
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
| 3 | `times_parse_and_print` | fractions, offsets with seconds, `-00:00` → `Z`, zone names, `24:00:00`; rejects §2.3 and `+0100` |
| 4 | `date_times_parse_and_print` | all zone forms; `T24:00:00` on December 31; `Etc/Unknown` rejected |
| 5 | `years_out_of_range` | `99999-12-31` and `9999-12-31T24:00:00` are `OutOfRange`, a year of ten digits is `Invalid` |
| 6 | `first_and_last_day_work_in_every_zone` | `9999-12-31T23:59:59` with `Z`, `-14:00`, `@Europe/Berlin` and `-9999-01-01T00:00:00+14:00` parse and print unchanged |
| 7 | `berlin_gap_and_overlap` | 02:30 → 03:30+02:00; the ambiguous 02:30 has the earlier offset |
| 8 | `rust_equality_is_structural` | the same instant with another offset, `Z` against `@UTC`, and `@Asia/Calcutta` against `@Asia/Kolkata`, are not `==` |
| 9 | `now_from_instant_and_zone` | `Z`, `UTC`, `+02:00`, Berlin and their text; 2026-10-25T01:30Z in Berlin is the second 02:30 (+01:00); unknown or empty zone is an error of `DefaultZone`; `i64::MIN`/`MAX` seconds with `i32::MIN`/`MAX` nanoseconds are `OutOfRange`, no panic |
| 10 | `days_time_durations_parse_and_normalize` | TCK 1120 forms, negative, `PT0.S`; ten fraction digits are `OutOfRange` |
| 11 | `years_months_durations_parse_and_normalize` | `P26M` → `P2Y2M`, `P0Y` → `P0M`; `P1W`, `P1Y1D` rejected |
| 12 | `duration_overflow_is_out_of_range` | 30-digit counts in every position |
| 13 | `at_literals` | each type; `@"2012-12-24"` is a date; `@"9999-12-31T23:59:59Z"` compiles |
| 14 | `invalid_at_literals_are_compile_errors` | `@"foo"`, `@"2023-02-29"`, `@1`: `Syntax`; year 99999 and a 30-digit duration: `Unsupported`; spans |
| 15 | `date_function` | from text, numbers, date, date and time (local date) |
| 16 | `time_function` | §2.4; `time(12, 59, 1.3, @"-PT1H")` is `12:59:01.3-01:00`; ten fraction digits are cut; second 60 is `null`; a zoned value keeps its zone name |
| 17 | `duration_function` | both kinds from text |
| 18 | `bad_arguments_give_null_and_a_warning` | null, wrong type, bad text, fractional day or minute; the text is not in the message |
| 19 | `function_arity_and_named_arguments` | `date()`, `date(1,2)`: `WrongArguments`; `date(from: x)`: `Unsupported` |
| 20 | `calls_respect_the_limits` (limits) | a large input string hits `Steps`; deeply nested `date(date(…))` hits the nesting limit; no panic |
| 21 | `spaced_names_only_match_calls` | variables `date` and `time`; `date and time("…")`; `foo(1)` still unknown |
| 22 | `date_and_time_function` | date-only text is midnight; `(d, t)` takes the zone of `t`, not of `d` |
| 23 | `years_and_months_duration_function` | January 31 to February 28 is `P0M`, to March 30 `P1M`; swapped arguments negate; times and zones ignored |
| 24 | `temporal_equality` | §2.5 table; `+01:00` equals `@Europe/Paris` in winter for date and time; two values on 9999-12-31 |
| 25 | `times_with_an_offset_are_not_wrapped` | `23:30:00-01:00 < 00:45:00Z` and `= 00:30:00Z` are `false`; `00:01:00Z = 00:01:00@Etc/UTC` is `true` |
| 26 | `times_in_zones_with_transitions` | Berlin against Berlin, and `@Asia/Calcutta` against `@Asia/Kolkata`: clock time; Berlin against `Z`, `+01:00`, `@Europe/Paris`: `null` with a warning |
| 27 | `temporal_order_ranges_and_in` | `<`, `between`, `in` for each type |
| 28 | `fractions_of_a_second_count` | in `=` and `<`; documents the deviation |
| 29 | `mixed_local_and_zoned_is_null_with_a_warning` | `=`, `<`, `between`, `in` a range, `in` a list, in a nested list; `[local] in [zoned]` and `zoned in [[local..null]]` are `null`; after an undecided comparison, `1 = "x"` in the same expression has its normal message; `true` if another element matches; elements of another type give `false` without a warning; `[local..zoned]` is `null` |
| 30 | `adding_durations_to_dates_and_times` | §2.6; `23:59:00Z + PT2M` = `00:01:00Z`; negative years |
| 31 | `adding_a_day_across_dst_is_24_hours` | Berlin 2026-03-28T12:00 + `P1D` = 13:00; `9999-12-31T00:00:00@Europe/Berlin + PT1H` works |
| 32 | `adding_months_limits_the_day` | January 31 + `P1M`, leap year, February 29 + `P1Y`, result in a DST gap |
| 33 | `adding_months_keeps_the_offset_in_an_overlap` | the second 02:30 on 2026-10-25 in Berlin + `P0M` is unchanged; 2026-11-25T02:30 − `P1M` is the second 02:30, 2026-09-25T02:30 + `P1M` the first (seen through `− @"…Z"`) |
| 34 | `subtracting_temporal_values` | §2.6 incl. date − zoned without a warning; mixed: `null` with a warning; `10:10:10+11:00 − 11:10:10+11:00` = `-PT1H`; `23:30:00-01:00 − 00:15:00Z` = `P1DT15M` |
| 35 | `scaling_durations` | truncation toward zero, ÷ 0, ÷ duration, negation |
| 36 | `arithmetic_out_of_range_is_null` | 9999-12-31 + `P1D`; ±`P999999999M` and ± the longest months duration on date, local and zoned values; longest duration + itself; negating the shortest; × `1e6000` |
| 37 | `temporal_arithmetic_never_panics` (proptest) | every operator on pairs of extreme and random values of all types |
| 38 | `properties` | every property per type, negative durations, missing zone, `time offset` of `@Etc/UTC` and `@Europe/Berlin`, `list.year` |
| 39 | `now_and_today` | `now() = now()`; both follow the zone around midnight; `now() - today()` at 10:00 in Berlin in winter is `PT9H` |
| 40 | `time_of_now_against_a_literal` | at 10:00 UTC, `time(now()) >= @"08:00:00Z"` is `true` with zone `Z`, `UTC`, `+01:00`, and `null` with a warning with Berlin; there `@"08:00:00@Europe/Berlin"` gives `true`. At 23:00 UTC it is `true` with `Z` but `false` with `+02:00` (01:00+02:00, not wrapped) |

## 4. Steps

Each step is one commit and ends with fmt, clippy `-D warnings`, `cargo test --workspace` and the TCK run green. From step 4 on, `TCK_UPDATE=1` rewrites the list; the diff may only remove IDs, and remaining reasons are updated by hand.

The numbers of new passes are estimates from the text of the cases, not from a run. Expected overall: from 600 to about 1,790 of 3,011.

| Step | Title | Design | Tests | Files | TCK |
|---|---|---|---|---|---|
| 1 | jiff replaces `chrono` in `Clock` | 2.1, 2.8 | 1; `cargo deny check`; `grep chrono Cargo.lock` finds nothing | root and engine `Cargo.toml`, `Cargo.lock`, `clock.rs`, `deny.toml` | – |
| 2 | Date, time, date and time values, `Now` | 2.1–2.3 | 2–9 | feel `Cargo.toml`, new `temporal.rs`, `lib.rs` (exports) | – |
| 3 | Duration values | 2.2, 2.3 | 10–12 | `temporal.rs`, `lib.rs` | – |
| 4 | Values and `@"…"` literals | 2.2, 2.4 | 13, 14 | `value.rs`, `parser.rs` `primary`, `tests/tck.rs` `value()` (reads `date`, `time`, `dateTime`, `duration`) | 0093: 7; the `error_when_*` cases of 0100 without functions; 0099: 3 |
| 5 | Calls; `date`, `time`, `duration` | 2.4, 2.7 | 15–20 | new `builtins.rs`, `ast.rs`, `names.rs`, `parser.rs` `name`, `eval.rs`, `temporal.rs`, `number.rs` (`trunc_to_i128`) | 1115, 1116, 1120, 0075: up to 168, less those that call `date and time` |
| 6 | Names with spaces; `date and time`, `years and months duration` | 2.4 | 21–23 | `lexer.rs` `next`, `builtins.rs`, `temporal.rs` | the rest of step 5; 1117: 69, 1121: 32 |
| 7 | Equality, order, ranges | 2.5 | 24–29 | `temporal.rs`, `eval.rs` `equal`, `order`, `range`, `compare`, `matches` | 0068: 43, 0071: 25, 0072: 209 |
| 8 | Arithmetic | 2.6 | 30–37 | `temporal.rs`, `number.rs` (`from_i128`), `eval.rs` `arithmetic`, `Negate` | the rest of 0100 (632 with step 4); 0099: 4 |
| 9 | Properties, `now` and `today` | 2.4, 2.6 | 38–40 | `eval.rs` `EvalContext`, `path`; `builtins.rs`; all callers in tests and the crate example | 1148, 1149: `now(123)`, `today(123)` |

Notes for the developer:
- Step 4 changes the test in `language.rs` that expects `@"P1D"` to be `Unsupported`.
- `Function` starts in step 5 with `Date`, `Time` and `Duration`. Step 6 adds two variants, step 9 adds `Now` and `Today`; until then these names stay unknown functions. Likewise add `DateTime::instant` in step 7, its first use (clippy: dead code).
- Before step 7, `equal` and `order` give `None` for temporal values. Tests of steps 4–6 therefore compare results with Rust `==`, not with FEEL `=`.
- **TCK 0074 never runs**: the runner skips the whole model because one decision is a boxed context. Test 38 covers its properties instead. Likewise 1148/1149 `001` need `instance of` (feature 3).
- Stay on the list for good: 0093 `test_001` (rejected at deployment), the two cases in §2.5, years beyond 9999 (1115, 1117).

## 5. Decisions → ADRs

- [ADR-0042](../adr/0042-feel-temporal-semantics.md) (Accepted): Agata's rules for temporal values, and where they deviate from the DMN standard, the TCK or Camunda.
- Follows ADR-0012, 0034, 0036, 0037 and 0038. ADR-0042 point 1 narrows one sentence of **ADR-0035** for `@` literals; ADR-0035 and the index carry a note.

## 6. Risks & open questions

**Decided by the owner (2026-12-22)**: both as recommended
- **Q1.** Fractions of a second count in `=` (ADR-0042 point 2). Recommended, as in Camunda. The alternative, whole seconds, follows the TCK and DMN 1.3 as quoted and passes two more cases, but values up to a second apart would be equal.
- **Q2.** With a default zone such as `Europe/Berlin`, `time(now()) >= @"08:00:00Z"` is `null` with a warning (ADR-0042 point 4). Recommended; Camunda calculates with the zone's standard offset, which is an hour off in summer. With a fixed offset such as `+02:00` there is an answer, but around midnight not the one that `Z` gives (test 40).

**Risks**
1. The DMN document was not read (omg.org blocks the download). Semantics rest on the pinned TCK cases, on passages quoted in TCK issues, and on Camunda. To check once it is available: §10.3.2.3.4–.6, tables 52–54, and the arithmetic table (57 in DMN 1.5).
2. `date and time` text in a DST overlap loses which of the two instants was meant, so a mapping that stores it (ADR-0034 point 7) can shift it by one hour. Text with an offset is safe.
3. For feature 4: `2026-12-22T10:00:00@Europe/Berlin` is not ISO 8601, so a mapping must decide what it stores for values with a zone name. Camunda 7 writes offsets as `+0100`; variables taken over from there need a conversion before `date and time(…)`.
4. For M4: values on the last two days of year 9999 do not fit into `jiff::Timestamp`; the mapping to `timestamptz` must not go through it unchecked.

## 7. Self-critique

1. **Own date parser and own offset handling.** More code than using jiff's `ZonedDateTime`, but only `at` and `resolve` touch zones. If they prove faulty: use `ZonedDateTime` inside its range and the own path only for the outermost days.
2. **`P1D` as 24 hours** surprises people who expect "same time tomorrow" across a DST change. If users complain: document `date and time(date(x) + @"P1D", time(x))`; the type cannot tell `P1D` from `PT24H`.
3. **`null` for times in zones with transitions** can annoy authors who mix `Z` and zone names. If so: add a function that converts a date and time to another zone, instead of guessing an offset.

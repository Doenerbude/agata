# M2 feature 2: challenge findings and resolutions

Plan: `m2-feel-dates.md`, ADR-0042. "Probe" = run against jiff 1.1.1.

## Round 1: devils-advocate (PROCEED WITH CHANGES)

| # | Sev. | Finding | Suggested change | Resolution |
|---|---|---|---|---|
| M1 | major | `@"9999-12-31T23:59:59Z"` ("never expires") is rejected: jiff's `Timestamp` ends at 9999-12-30T22:00 (probe). ADR-0042 point 1 names only years beyond 9999; test 5 checks only "no panic". (§2.1, §2.2) | Store zoned values as `civil::DateTime` + offset (+ zone) and compare/subtract with civil or `i128` arithmetic; or make the limit an owner question and assert the exact result in test 5 | |
| M2 | major | `date("2021-01-01") + duration("P999999999M")` can panic: `Span::new().months(n)` panics outside ±239,976 (probe); the other unit setters document the same. (§2.1, §2.6, test 29) | Add the `Span` setters to the traps, require `try_months`; test ±`P999999999M` and `i64::MIN`/`MAX` months on date, local and zoned values; proptest operator × extreme values: no panic | |
| M3 | major | `now() in [@"2026-12-24T00:00:00", …]` gives `false` without a warning, because the list branch of `matches` (`eval.rs`) drops `None`. `range()` compares only `type_name`, so `[local..zoned]` is accepted. Contradicts ADR-0042 point 3 and ADR-0036. (§2.5) | A local/zoned mix in a list gives `null` with a warning unless another element matches; other type mismatches stay `false` (TCK 0072). `range()` rejects local/zoned bounds. Extend tests 21 and 23, plus `between` | |
| M4 | major | `time(now()) >= @"08:00:00Z"` works with zone `"Z"` but is `null` with `"Europe/Berlin"` and `"UTC"` (a named zone, probe). So the result depends on the server setting, which the ADR says it avoids. (§2.4, §2.5; ADR points 3, 4) | Let a time taken from a zoned date and time keep its known offset, or state in the ADR that it does not; fix and test the text of the default zone; document `now() >= date and time(today(), @"08:00:00@Europe/Berlin")`; the warning says "add an offset or zone" | |
| M5 | major | ADR point 3 says `-` between values with and without a zone gives `null`; §2.6 treats the date in `date − zoned date and time` as midnight UTC without a warning. `now() - today()` at 10:00 in Berlin (winter) gives `PT9H`. | Record the exception and its reason (TCK 0100) in the ADR, with guidance for authors | |
| m1 | minor | `now() + @"P0M"` at 2026-10-25T01:30Z in Berlin moves by an hour, as the local 02:30 is resolved again (probe) (§2.6) | Return the value unchanged for 0 months; keep the current offset if still valid; test 8 checks that `from_unix` keeps the second 02:30 | |
| m2 | minor | `now: &DateTime` allows a local value (§2.4); ADR-0035 point 3 asks for instant plus zone | A small type built only from both, so an unknown zone fails once at startup | |
| m3 | minor | ENG-20 is overstated (§1): FEEL rejects `P1W`, `P1M15D`, `P1Y1D`, which are valid timer durations | Say that timers need their own parser, or drop ENG-20 | |
| m4 | minor | ADR-0035 has no pointer to its narrowing; ADR-0042 point 1 omits overflowing durations | Note in ADR-0035's status and the index; name the durations; list "`null` at run time" as an alternative | |
| m5 | minor | Step 5 is too large, and its file list lacks `temporal.rs` | Split: (a) `Call` node, arity, `date`, `time`, `duration`; (b) spaced names, `date and time`, `years and months duration` | |
| m6 | minor | `time(11, 59, 45.5)` is undefined (§2.4) | Decide; add to test 14 or 16 | |
| m7 | minor | `@"23:30:00-01:00" > @"00:15:00Z"` depends on wrapping at midnight (§2.5) | State the rule, also for `time − time`; test it | |
| m8 | minor | Camunda 7's `+0100` (no colon) is rejected (§2.3) | Keep the parser strict; note the conversion for feature 4 | |

No finding: §2.7 needs no new limit, provided call arguments go through `bracketed` like `not(…)` (say so in the plan); own parser and formatter; `Function` enum.

## Round 1: bpmn-expert (no blockers)

Sources: TCK at the pinned commit; feel-scala `main` (excerpts); DMN text only as quoted in TCK [PR 389](https://github.com/dmn-tck/tck/pull/389) (1.3), [issue 767](https://github.com/dmn-tck/tck/issues/767) and [PR 766](https://github.com/dmn-tck/tck/pull/766) (1.5). The DMN document itself was not read.

| # | Sev. | Finding | Suggested change | Resolution |
|---|---|---|---|---|
| E1 | major | ADR-0042 point 3 is presented as a gap in the standard. For `<` it is not: Table 54 (quoted) says an input without an offset uses the other input's offset. `null` is still right under D1: Camunda does the same; TCK 0100 `subtract_lhs_dateAndTime_minus_rhs_dateAndTime_002`–`005`, `009` expect `null` for `-`; `=` is not covered. | Correct title, context and point 3: a deliberate deviation from Table 54 that follows Camunda. Add "take the other value's offset" (Drools) as a rejected alternative | |
| E2 | minor | Month-end clamping: no TCK case, standard unverified; Camunda clamps | ADR point 6 cites Camunda, not the standard | |
| E3 | minor | `compatible` after month arithmetic always picks the earlier offset in an overlap (same cause as m1) | Keep the original offset if still valid (`OffsetConflict::PreferOffset`), otherwise `compatible`; add to test 26 | |
| E4 | minor | Fractions in `=`: DMN 1.3 (quoted) also works in whole seconds, so this is not only the TCK. Camunda compares nanoseconds. "`=` would contradict `<`" holds only if `<` keeps nanoseconds | Cite Camunda and correct the argument. Whole-number `second` is fine | |
| E5 | minor | Fixed-offset zones: DMN 1.5 Table 72 (quoted) has `time("23:59:00z") + duration("PT2M") = time("00:01:00@Etc/UTC")` as `true`; the plan gives `null` (relates to M4) | Treat a zone without transitions as its offset for `=`, `<`, `-`. `to_fixed_offset()` fails for tz-data zones; check that `preceding()`/`following()` yield nothing | |
| E6 | minor | Named-zone times against other zones or offsets: `null` is defensible, but Camunda uses the zone's standard offset | Note the deviation from Camunda in the ADR | |
| E7 | minor | Plan §6 "Tables 53–56" is incomplete | "§10.3.2.3.4–.6, tables 52–54, and the arithmetic table (57 in DMN 1.5)" | |
| E8 | minor | `time(h, m, s)` must accept a fractional second: TCK 0007-date-time expects `12:59:01.3-01:00` (settles m6) | State in §2.4; add to test 14 | |
| E9 | minor | `time − time` must be signed and not wrapped: 0100 `subtract_lhs_time_minus_rhs_time_002`, `003` give `-PT1H` (part of m7) | State in §2.6 | |
| E10 | minor | `years and months duration` at month ends is undefined | Compare day numbers without clamping: January 31 to February 28 is `P0M` (as Camunda); state in §2.4, test 15 | |

Confirmed: `P1D` = 24 hours (0068 `dt_duration_002`, 1120 `020`); DST gap and overlap; date-times compare by instant (0068 `datetime_008`–`013`); a date is UTC midnight "where necessary" (§10.3.2.3.5 as quoted, supports M5). No further TCK contradictions, by reading, not by a run.

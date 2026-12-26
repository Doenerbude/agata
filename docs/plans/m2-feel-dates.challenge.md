# M2 feature 2: challenge findings and resolutions

Plan: `m2-feel-dates.md`, ADR-0042. "Probe" = run against jiff 1.1.1.

## Round 1: devils-advocate (PROCEED WITH CHANGES)

| # | Sev. | Finding | Suggested change | Resolution |
|---|---|---|---|---|
| M1 | major | `@"9999-12-31T23:59:59Z"` ("never expires") is rejected: jiff's `Timestamp` ends at 9999-12-30T22:00 (probe). ADR-0042 point 1 names only years beyond 9999; test 5 checks only "no panic". (§2.1, §2.2) | Store zoned values as `civil::DateTime` + offset (+ zone) and compare/subtract with civil or `i128` arithmetic; or make the limit an owner question and assert the exact result in test 5 | Accepted. Values are stored as civil date and time plus offset and zone; instants are `SignedDuration`. Every civil value up to 9999-12-31 works with any zone (§2.2; tests 6, 13, 24, 31) |
| M2 | major | `date("2021-01-01") + duration("P999999999M")` can panic: `Span::new().months(n)` panics outside ±239,976 (probe); the other unit setters document the same. (§2.1, §2.6, test 29) | Add the `Span` setters to the traps, require `try_months`; test ±`P999999999M` and `i64::MIN`/`MAX` months on date, local and zoned values; proptest operator × extreme values: no panic | Accepted. `Span` setters are listed as a trap, `try_months` is required (§2.1; test 36, proptest 37) |
| M3 | major | `now() in [@"2026-12-24T00:00:00", …]` gives `false` without a warning, because the list branch of `matches` (`eval.rs`) drops `None`. `range()` compares only `type_name`, so `[local..zoned]` is accepted. Contradicts ADR-0042 point 3 and ADR-0036. (§2.5) | A local/zoned mix in a list gives `null` with a warning unless another element matches; other type mismatches stay `false` (TCK 0072). `range()` rejects local/zoned bounds. Extend tests 21 and 23, plus `between` | Accepted, also for nested lists: `equal`/`order` set a flag, `matches` turns it into `null` with a warning; `range()` rejects such bounds (§2.5; test 29) |
| M4 | major | `time(now()) >= @"08:00:00Z"` works with zone `"Z"` but is `null` with `"Europe/Berlin"` and `"UTC"` (a named zone, probe). So the result depends on the server setting, which the ADR says it avoids. (§2.4, §2.5; ADR points 3, 4) | Let a time taken from a zoned date and time keep its known offset, or state in the ADR that it does not; fix and test the text of the default zone; document `now() >= date and time(today(), @"08:00:00@Europe/Berlin")`; the warning says "add an offset or zone" | Resolved differently: a time keeps the zone name, not a hidden offset (that would make `=` non-transitive and invisible in the text). Zones without transitions count as offsets, so `Z`, `UTC` and `+01:00` work; Berlin gives `null` with a warning. The setting still matters, also silently around midnight with a fixed offset; the ADR says so (point 4, consequences). The `today()` idiom is documented with its limit: `today()` is the date in the configured zone. Default zone text is `Z` (tests 9, 25, 26, 40) |
| M5 | major | ADR point 3 says `-` between values with and without a zone gives `null`; §2.6 treats the date in `date − zoned date and time` as midnight UTC without a warning. `now() - today()` at 10:00 in Berlin (winter) gives `PT9H`. | Record the exception and its reason (TCK 0100) in the ADR, with guidance for authors | Accepted. Exception, reason and guidance in ADR point 3 (tests 34, 39) |
| m1 | minor | `now() + @"P0M"` at 2026-10-25T01:30Z in Berlin moves by an hour, as the local 02:30 is resolved again (probe) (§2.6) | Return the value unchanged for 0 months; keep the current offset if still valid; test 8 checks that `from_unix` keeps the second 02:30 | Resolved with E3: keeping a still valid offset leaves `+ P0M` unchanged without a special case (§2.2 `resolve`; tests 9, 33) |
| m2 | minor | `now: &DateTime` allows a local value (§2.4); ADR-0035 point 3 asks for instant plus zone | A small type built only from both, so an unknown zone fails once at startup | Accepted: `DefaultZone` and `Now` (§2.2, §2.4; test 9) |
| m3 | minor | ENG-20 is overstated (§1): FEEL rejects `P1W`, `P1M15D`, `P1Y1D`, which are valid timer durations | Say that timers need their own parser, or drop ENG-20 | Accepted: ENG-20 dropped from plan and ADR; timers need their own parser (§1) |
| m4 | minor | ADR-0035 has no pointer to its narrowing; ADR-0042 point 1 omits overflowing durations | Note in ADR-0035's status and the index; name the durations; list "`null` at run time" as an alternative | Accepted: note in ADR-0035 and the index; durations and the `null` alternative are in ADR-0042 |
| m5 | minor | Step 5 is too large, and its file list lacks `temporal.rs` | Split: (a) `Call` node, arity, `date`, `time`, `duration`; (b) spaced names, `date and time`, `years and months duration` | Accepted: steps 5 and 6, 9 steps in total |
| m6 | minor | `time(11, 59, 45.5)` is undefined (§2.4) | Decide; add to test 14 or 16 | Settled by E8 |
| m7 | minor | `@"23:30:00-01:00" > @"00:15:00Z"` depends on wrapping at midnight (§2.5) | State the rule, also for `time − time`; test it | Accepted: not wrapped, also for `time − time` (§2.5, §2.6). The example gives `true` either way, so tests 25 and 34 use values that tell the two rules apart |
| m8 | minor | Camunda 7's `+0100` (no colon) is rejected (§2.3) | Keep the parser strict; note the conversion for feature 4 | Accepted: parser stays strict, note for feature 4 (§2.3, §6 risk 3; test 3) |

No finding: §2.7 needs no new limit, provided call arguments go through `bracketed` like `not(…)` (say so in the plan); own parser and formatter; `Function` enum.

## Round 1: bpmn-expert (no blockers)

Sources: TCK at the pinned commit; feel-scala `main` (excerpts); DMN text only as quoted in TCK [PR 389](https://github.com/dmn-tck/tck/pull/389) (1.3), [issue 767](https://github.com/dmn-tck/tck/issues/767) and [PR 766](https://github.com/dmn-tck/tck/pull/766) (1.5). The DMN document itself was not read.

| # | Sev. | Finding | Suggested change | Resolution |
|---|---|---|---|---|
| E1 | major | ADR-0042 point 3 is presented as a gap in the standard. For `<` it is not: Table 54 (quoted) says an input without an offset uses the other input's offset. `null` is still right under D1: Camunda does the same; TCK 0100 `subtract_lhs_dateAndTime_minus_rhs_dateAndTime_002`–`005`, `009` expect `null` for `-`; `=` is not covered. | Correct title, context and point 3: a deliberate deviation from Table 54 that follows Camunda. Add "take the other value's offset" (Drools) as a rejected alternative | Accepted: title, context and point 3 corrected; the offset of the other value is a rejected alternative |
| E2 | minor | Month-end clamping: no TCK case, standard unverified; Camunda clamps | ADR point 6 cites Camunda, not the standard | Accepted: ADR point 6 cites Camunda |
| E3 | minor | `compatible` after month arithmetic always picks the earlier offset in an overlap (same cause as m1) | Keep the original offset if still valid (`OffsetConflict::PreferOffset`), otherwise `compatible`; add to test 26 | Accepted, through our own `resolve` instead of `OffsetConflict` (§2.2, §2.6; test 33) |
| E4 | minor | Fractions in `=`: DMN 1.3 (quoted) also works in whole seconds, so this is not only the TCK. Camunda compares nanoseconds. "`=` would contradict `<`" holds only if `<` keeps nanoseconds | Cite Camunda and correct the argument. Whole-number `second` is fine | Accepted: ADR point 2 and its alternative corrected, also Q1 |
| E5 | minor | Fixed-offset zones: DMN 1.5 Table 72 (quoted) has `time("23:59:00z") + duration("PT2M") = time("00:01:00@Etc/UTC")` as `true`; the plan gives `null` (relates to M4) | Treat a zone without transitions as its offset for `=`, `<`, `-`. `to_fixed_offset()` fails for tz-data zones; check that `preceding()`/`following()` yield nothing | Accepted: `preceding(Timestamp::MAX)` is empty exactly for such zones (probe) (§2.1, §2.5; tests 25, 30) |
| E6 | minor | Named-zone times against other zones or offsets: `null` is defensible, but Camunda uses the zone's standard offset | Note the deviation from Camunda in the ADR | Accepted: deviation from Camunda in ADR point 4 |
| E7 | minor | Plan §6 "Tables 53–56" is incomplete | "§10.3.2.3.4–.6, tables 52–54, and the arithmetic table (57 in DMN 1.5)" | Accepted (§6 risk 1) |
| E8 | minor | `time(h, m, s)` must accept a fractional second: TCK 0007-date-time expects `12:59:01.3-01:00` (settles m6) | State in §2.4; add to test 14 | Accepted: a fraction is allowed and cut to nanoseconds (§2.4; test 16) |
| E9 | minor | `time − time` must be signed and not wrapped: 0100 `subtract_lhs_time_minus_rhs_time_002`, `003` give `-PT1H` (part of m7) | State in §2.6 | Accepted (§2.6; test 34) |
| E10 | minor | `years and months duration` at month ends is undefined | Compare day numbers without clamping: January 31 to February 28 is `P0M` (as Camunda); state in §2.4, test 15 | Accepted (§2.4; test 23) |

Confirmed: `P1D` = 24 hours (0068 `dt_duration_002`, 1120 `020`); DST gap and overlap; date-times compare by instant (0068 `datetime_008`–`013`); a date is UTC midnight "where necessary" (§10.3.2.3.5 as quoted, supports M5). No further TCK contradictions, by reading, not by a run.

## Round 2: devils-advocate (PROCEED; only the revision `59a98a8` was checked)

All other round 1 resolutions hold. The orchestrator adopted these items directly in the plan and the ADR.

| # | Sev. | Finding | Resolution |
|---|---|---|---|
| R1 | minor | `[local] in [zoned]` is still `false` without a warning: the comparison with the whole list drops "undecided" (M3) | §2.5, test 29 |
| R2 | minor | The `undecided` flag leaks into later messages, and clearing it in `compare` breaks `zoned in [[local..null]]` | returned instead of stored: §2.5, test 29 |
| R3 | minor | "Same zone name" is undefined for aliases | same zone for FEEL, different for Rust `==`: §2.1, §2.5, tests 8 and 26, ADR point 4 |
| R4 | minor | `9999-12-31T24:00:00` and ten fraction digits: the plan says invalid, the ADR unsupported | both `OutOfRange`: §2.3, tests 5 and 10, ADR point 1 |
| R5 | minor | Step 5 needs `trunc_to_i128`, planned for step 8 | moved to step 5 |
| R6 | minor | `Now` triggers `dead_code` in step 2; `Now::new` can panic at extreme values | `Display` and `PartialEq` stated; test 9 |

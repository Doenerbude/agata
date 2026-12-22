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

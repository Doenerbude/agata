# ADR-0042: Semantics of FEEL dates, times and durations, and deviations from DMN and the TCK

- **Status:** Accepted (confirmed by project owner 2026-12-22)
- **Date:** 2026-12-22
- **Source:** Plan `docs/plans/m2-feel-dates.md`; requirements ENG-12, NFR-10; ADR-0035, ADR-0036, ADR-0038

## Context

ADR-0035 chose the library and the rule for DST gaps. It does not say how values with and without a time zone compare, what a day is across a DST change, or when an invalid `@"…"` literal is reported.

**The DMN document itself was not read**, because omg.org blocks the download. What this ADR says about the standard comes from passages quoted in issues and pull requests of the DMN TCK ([389](https://github.com/dmn-tck/tck/pull/389), [766](https://github.com/dmn-tck/tck/pull/766), [767](https://github.com/dmn-tck/tck/issues/767)). The other sources are the TCK cases at the pinned commit and Camunda's `feel-scala`.

Not every rule below fills a gap. Some deviate on purpose, because the rule of the standard or the TCK can give a wrong answer without anyone noticing:

| Point | DMN standard (as quoted) | TCK | Camunda |
|---|---|---|---|
| 1 Literals | not checked | deviates: 0093 `test_001`; years beyond 9999 in 1115 and 1117 | not checked |
| 2 Fractions of a second | deviates: DMN 1.3 compares whole seconds | deviates: 0068 `time_005`, `datetime_003_a` | same |
| 3 With and without offset | deviates for `<`: Table 54 uses the offset of the other value | same for `-` (0100); `=` not covered | same |
| 4 Times with a zone name | follows the example in DMN 1.5, Table 72 | cases for `=` are commented out | deviates: uses the zone's standard offset |
| 5 `P1D` is 24 hours | not checked | same (0068, 1120) | not checked |
| 6 End of month | not checked | not covered | same |

## Decision

1. **Literals are checked at deployment.** An invalid `@"…"` is `feel-syntax`. A valid one that Agata cannot represent is `feel-unsupported`: years beyond 9999 (also `9999-12-31T24:00:00`), more than nine fraction digits of a second, and durations that overflow 64-bit seconds or months. This narrows ADR-0035, which gives `null` with a warning; that still applies to the conversion functions, whose text is only known at run time. Every date and time up to `9999-12-31T23:59:59` is valid in every zone.
2. **Fractions of a second count** in `=` and in ordering, to the nanosecond.
3. **Values with and without an offset or zone are not comparable.** `=`, `<`, `in` and `-` between them give `null` with a warning, and they cannot be the two bounds of a range. Neither the configured zone nor the offset of the other value is filled in.
   - **Exception:** in `date − date and time` (and the reverse) the date counts as midnight **UTC** if the other value has an offset or zone. The TCK requires this (0100). So `now() - today()` at 10:00 in Berlin in winter is `PT9H`. For the time since local midnight, write `now() - date and time(today(), @"00:00:00@Europe/Berlin")`.
4. **Dates and times with an offset or zone compare by instant. Times compare by offset, or by clock within one zone:**
   - A time has an offset if it is written with one, or if its zone never had a transition, such as `UTC`. Two such times compare by clock time minus offset, without wrapping at midnight. `time − time` follows the same rule.
   - Two times in the same zone compare by clock time. Aliases such as `Asia/Calcutta` and `Asia/Kolkata` are the same zone.
   - Everything else gives `null` with a warning, because the offset of the zone depends on the date.
   - `time(date and time)` keeps the zone name, not the offset of that day.
   - The property `timezone` is the zone name. For a local value and one with `Z` or an offset it is `null` without a warning; `time offset` gives the offset.
5. **A days and time duration is elapsed time.** `P1D` is 24 hours, also across a DST change.
6. **Adding months keeps the day or takes the last day of the month**, as Camunda does. January 31 plus `P1M` is February 28 or 29. The offset is kept if it is still valid for the new local time; otherwise ADR-0035 point 4 applies.

## Consequences

- A typo in a date literal is found at deployment. The TCK cases named in the table stay on the list of expected failures.
- `=` is transitive, and `a = b` and `a < b` are never both true.
- Comparing a local value with `now()` gives `null`, which is an incident in a condition (ADR-0036). Authors must write an offset or a zone.
- **The configured zone still matters for `time(now())`.** With `Z`, `UTC` or a fixed offset it compares with `@"08:00:00Z"`, but not with `@"08:00:00@Europe/Berlin"`. With `Europe/Berlin` it is the other way round. These combinations give `null` with a warning. One case is **silent**: with a fixed offset other than 0, the times around midnight belong to another UTC day. At 23:00 UTC, `time(now())` is `01:00:00+02:00`, which counts as earlier than `08:00:00Z`; with `Z` it is later. Guidance: configure the zone of the business hours, and write times with exactly that zone name or offset.
- `now() >= date and time(today(), @"08:00:00@Europe/Berlin")` gives an answer with every setting, but `today()` is the date in the configured zone. Around midnight that can be another day than in Berlin.
- "The same time tomorrow" in a zone with DST must be built from the date and the time.

## Alternatives considered

- **`null` with a warning at run time for invalid literals**: passes TCK 0093 `test_001`, but a typo that is visible at deployment would only show up in a running process.
- **Whole seconds in `=`**: two more TCK cases and closer to DMN 1.3, but timestamps up to a second apart would be equal. With nanoseconds in `<`, `a = b` and `a < b` could both be true; with whole seconds there too, such timestamps would have no order.
- **Take the offset of the other value** (Table 54, Drools): follows the standard for `<`, but a forgotten offset would go unnoticed, and `-` would contradict the TCK.
- **Treat local values as being in the configured zone**: convenient, but the result of the same expression would silently depend on a server setting.
- **Let `time(now())` remember its offset**: comparisons with `@"08:00:00Z"` would always work. But 10:00 in Berlin in summer and in winter would both equal `@"10:00:00@Europe/Berlin"` and not each other, and the text would not show why.
- **Wrap times at midnight UTC before comparing**: removes the silent case above, but `10:10:10+11:00` would then be later than `11:10:10+11:00`, and `<` would contradict `-`, for which the TCK expects `-PT1H` (0100).
- **The zone's standard offset for times** (Camunda): always gives an answer, but in summer it is wrong by an hour.
- **`P1D` as a calendar day**: impossible to do consistently, because FEEL treats `P1D` and `PT24H` as equal (TCK 0068).
- **`null` when the day does not exist after adding months**: a monthly due date would disappear on the 31st.

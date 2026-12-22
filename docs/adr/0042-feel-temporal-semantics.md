# ADR-0042: Semantics of FEEL dates, times and durations where the standard leaves room

- **Status:** Proposed
- **Date:** 2026-12-22
- **Source:** Plan `docs/plans/m2-feel-dates.md`; requirements ENG-12, ENG-20, NFR-10; ADR-0035, ADR-0036, ADR-0038

## Context

ADR-0035 chose the library and the rule for DST gaps. It does not say how values with and without a time zone compare, what a day is across a DST change, or when an invalid `@"…"` literal is reported. The DMN TCK answers part of this. In one place its answer is a problem for a process engine: `=` ignores fractions of a second, so `time("10:30:00.0001") = time("10:30:00.0002")` is expected to be `true`.

## Decision

1. **Literals are checked at deployment.** An invalid `@"…"` is `feel-syntax`. A valid one that jiff cannot represent (years beyond 9999) is `feel-unsupported`. This narrows ADR-0035, which gives `null` with a warning; that still applies to the conversion functions, whose text is only known at run time.
2. **Fractions of a second count** in `=` and in ordering, to the nanosecond. The two TCK cases that expect otherwise stay on the list of expected failures.
3. **Values with and without an offset or zone are not comparable.** `=`, `<` and `-` between them give `null` with a warning. The configured time zone is never filled in silently.
4. **Dates and times with an offset or zone compare by instant.** Times with a zone name compare only with times of the same zone, because the offset of a zone depends on the date.
5. **A days and time duration is elapsed time.** `P1D` is 24 hours, also across a DST change.
6. **Adding months keeps the day or takes the last day of the month.** January 31 plus `P1M` is February 28 or 29.

## Consequences

- A typo in a date literal is found at deployment. TCK 0093 `test_001` expects `null` and stays on the list.
- `a = b` and `a < b` are never both true.
- Comparing a local value with `now()` gives `null`, which is an incident in a condition (ADR-0036). Authors must write an offset or a zone.
- "The same time tomorrow" in a zone with DST must be built from the date and the time.

## Alternatives considered

- **Ignore fractions of a second in `=`**: two more TCK cases, but timestamps up to a second apart would be equal, and `=` would contradict `<`.
- **Treat local values as being in the configured zone**: convenient, but the result of the same expression would depend on a server setting.
- **`P1D` as a calendar day**: impossible to do consistently, because FEEL treats `P1D` and `PT24H` as equal (TCK 0068).
- **`null` when the day does not exist after adding months**: a monthly due date would disappear on the 31st.

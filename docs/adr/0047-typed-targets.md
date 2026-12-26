# ADR-0047: Converting expression results to identifiers, priorities and dates

- **Status:** Accepted
- **Date:** 2026-12-22
- **Source:** issue #26; ENG-12, NFR-15; builds on ADR-0036 point 5 and ADR-0042

## Context

ADR-0036 says that typed targets convert the result explicitly or fail. It does not say which results convert. Existing Camunda 7 models use comma-separated candidate strings and dates without an offset.

## Decision

1. **Identifiers** are strings. Evaluated values and literals follow one rule (`agata_model::identifier`): surrounding whitespace is removed; empty and over-long values, and values with control or invisible characters, are errors. An evaluated value is untrusted data: the caller must authorize an evaluated tenant before any lookup. Keys of map parameters follow the same rule, but keep their surrounding whitespace, as in Camunda 7; if two keys of a map are written the same, the last entry is used with a warning, and if they only become equal when they are evaluated, that is an error (#77).
2. **Candidate lists** accept a list of strings or a string that is split at commas, as in Camunda 7. Entries of a list are not split, so `=[dept]` keeps a value with a comma as one entry. An empty list names nobody. All expressions of one field share the limits: the number of entries and of expressions, the length of a candidate string, and the warnings of one evaluation.
3. **Priorities** are whole numbers, or their text, that fit the `integer` columns (32 bit).
4. **Due and follow-up dates** accept a date and time, a date, or their ISO 8601 text. A date is its midnight. A value without an offset or zone is in the configured default zone. ADR-0042 point 3, which fills in no zone, is about comparing values and does not apply here.
5. Accepted instants run from `0001-01-01T00:00:00Z` to `9999-12-30T22:00:00.999999999Z`; others are errors. The upper bound is `jiff::Timestamp::MAX`. The lower bound is Agata's choice within the range of PostgreSQL `timestamptz`.
6. Deviations from Camunda 7 (its behavior was not checked against its source): durations such as `P2D`, times without seconds and offsets such as `+0100` are errors for now, and a null date is an error rather than "not set" (ADR-0036 point 5). *(Note of 2026-12-23, #96: ADR-0061 amends this. A due or follow-up date, assignee, priority or form that is `null` is not set.)* *(Note of 2026-12-25, #125; decided during the implementation, reported to the owner on 2026-12-25: a comparison with Camunda 7.24.0 confirms that it accepts `P3D` and `+0100`, and that it reads a date without an offset in the time zone of its JVM.)*

## Consequences

M3 needs one call per field, for literals too. Changing the default zone changes the meaning of dates written without an offset. A Camunda 7 priority beyond 32 bit is rejected.

## Alternatives considered

- **Reject dates without an offset:** breaks existing models.
- **Do not split candidate strings:** `${"a,b"}` would name one user `a,b`, unlike Camunda 7.

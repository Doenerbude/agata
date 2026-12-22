# ADR-0047: Converting expression results to identifiers, priorities and dates

- **Status:** Proposed
- **Date:** 2026-12-22
- **Source:** issue #26; ENG-12, NFR-15; builds on ADR-0036 point 5 and ADR-0042

## Context

ADR-0036 says that typed targets convert the result explicitly or fail. It does not say which results convert. Existing Camunda 7 models use comma-separated candidate strings and dates without an offset.

## Decision

1. **Identifiers** are strings. Evaluated values and literals follow one rule (`agata_model::identifier`): surrounding whitespace is removed; empty, over-long and control or invisible characters are errors.
2. **Candidate lists** accept a list of strings or a string that is split at commas, as in Camunda 7. Entries of a list are not split. An empty list names nobody.
3. **Priorities** are whole numbers, or their text, that fit the `integer` columns (32 bit).
4. **Due and follow-up dates** accept a date and time, a date, or their ISO 8601 text. A date is its midnight. A value without an offset or zone is in the configured default zone. ADR-0042 point 3, which fills in no zone, is about comparing values and does not apply here.
5. A date that `jiff::Timestamp` cannot hold (the last two days of 9999) is an error.

## Consequences

M3 needs one call per field, for literals too. Changing the default zone changes the meaning of dates written without an offset. A Camunda 7 priority beyond 32 bit is rejected.

## Alternatives considered

- **Reject dates without an offset:** breaks existing models.
- **Do not split candidate strings:** `${"a,b"}` would name one user `a,b`, unlike Camunda 7.

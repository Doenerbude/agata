# ADR-0048: Storing values in variables

- **Status:** Accepted
- **Date:** 2026-12-22
- **Source:** Issue #27; requirements VAR-1, ENG-13, NFR-15; ADR-0034 point 7, ADR-0042
- **Extends:** ADR-0037 (point 6)

## Context

A mapping stores FEEL results in process variables, dates and times as ISO 8601 text (ADR-0034, architecture §3.4). FEEL also has values with a zone name, such as `2026-07-01T10:00:00@Europe/Berlin`, which ISO 8601 cannot express, and local values without an offset. Lists and contexts hold typed entries, but plain JSON has no dates and rounds long decimals in many readers.

## Decision

1. A date and time with a zone name is stored **with the offset in force at that time**: `2026-07-01T10:00:00+02:00`. The instant is kept, the zone name is lost.
2. A **local** date and time stays local text without an offset. It is not turned into an instant when it is stored. Only a typed target such as a due date applies the default zone (ADR-0047).
3. A **time** with a zone name is stored with the offset only if the zone never changed it, such as `Etc/UTC`. Otherwise there is no offset without a date, and storing it is an error.
4. Offsets with seconds, such as the local mean time `+00:53:28`, are written in full. ISO 8601 has no seconds in offsets, but rounding would move the instant. FEEL reads offsets of up to 14 hours. A date and time with a larger one, such as the local mean time of `Asia/Manila` in 1800 or of `America/Juneau` in 1850, cannot be stored; FEEL accepts the same input as before. A stored date and time is read only in the documented form: with a time, and local or with an offset.
5. Every entry of a list or context **keeps its own type tag** under the `json` variable. A date stays a date and a decimal stays a decimal.
6. A **stored value** has a size limit of its own, `max_variable_size`, 16 MiB by default. It is counted like `max_value_weight`, with numbers written out, and shared parts count every time. A mapping can therefore pass on a large input. **Reading** a variable limits only the depth (`max_value_depth`), because input variables do not count towards `max_value_weight` (ADR-0037).

## Consequences

- Later arithmetic on a stored date and time uses the fixed offset: adding six months to a summer value stays in summer time. Who needs the zone keeps its name in a second variable.
- The second occurrence of a time in a DST overlap keeps its instant.
- M4 must not put a local value into a `timestamptz` column without choosing a zone.
- M4 must choose a `jsonb` encoding that keeps the tags of nested entries. APIs that hand out plain JSON (external tasks, REST) must define how tags map to it.
- `jsonb` does not keep the order of object keys. A context needs an array encoding, or it loses its order.
- Nested tags take several JSON levels for each FEEL level. The decoder must set its depth limit explicitly instead of relying on a library default.
- Point 6 limits only values that come from FEEL. The REST and worker APIs (M4) must limit the size of the variables they accept.
- `VariableValue` prints its contents with `Debug`. It must not be logged once sensitive variables exist (VAR-5).

## Alternatives considered

- **Store `…@Europe/Berlin`**: keeps everything and FEEL reads it back, but it is not ISO 8601, and workers and APIs could not parse it.
- **Refuse values with a zone name**: nothing is lost, but common mappings such as `now()` with a named default zone would fail.
- **Store the UTC instant**: also loses the local time and offset that the author saw.
- **Plain JSON inside `json` variables**: simpler for workers, but dates come back as strings and long decimals can be rounded, both without any error.

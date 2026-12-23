# ADR-0035: jiff replaces chrono for dates and times

- **Status:** Accepted (confirmed by project owner 2026-12-22). Note: ADR-0042 narrows the consequence on years beyond 9999 for `@"…"` literals. Note 2026-12-23, confirmed by the project owner with the M4 plan: `timestamptz` is mapped with `jiff-sqlx` 1.0 and `sqlx` 0.9 (point 5), which needs Rust 1.94
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m2-feel.md`; requirements ENG-12, ENG-20, NFR-10; ADR-0012, ADR-0028; RUSTSEC-2026-0543

## Context

FEEL needs dates, times with offsets or IANA zones, and two duration types. `chrono` is reported as unmaintained (RUSTSEC-2026-0543); the advisory recommends `jiff` or `time`. `deny.toml` ignores the advisory until this decision is made. In our own code only `agata-engine/src/clock.rs` uses `chrono`; `sqlx` 0.8 also has its `chrono` feature enabled.

## Decision

1. `agata-feel` and `agata-engine` use **`jiff`** 1.x (MIT option of its license, Rust 1.85, time zones built in). Its types stay behind `agata-feel`'s own value types.
2. The time zone database is **bundled** (`tzdb-bundle-always`), so every node and platform gives the same answer. Updates arrive as dependency updates.
3. `now()` and `today()` never read the system clock. The caller passes one instant and one time zone per evaluation, taken from the engine's `Clock` (ADR-0012). The default zone is UTC and can be configured.
4. A local time that falls into a DST gap moves forward (02:30 → 03:30 in Berlin); an ambiguous one uses the earlier offset. This is jiff's `compatible` rule.
5. The `chrono` feature of `sqlx` and the `deny.toml` exception are removed in the same change as the `Clock` migration. `timestamptz` columns are mapped in M4: `jiff-sqlx` 1.0 requires `sqlx` 0.9, so M4 either upgrades `sqlx` or converts at the store boundary.

## Consequences

- One date library, and no advisory exception once `cargo deny check` passes without it.
- jiff supports the years −9999 to 9999. FEEL allows nine-digit years. Dates outside the range give `null` with a warning, and the affected TCK cases go on the exception list (ADR-0038).

## Alternatives considered

- **`time`**: maintained, but it has no IANA time zones of its own, and 0.3.55 requires Rust 1.88.
- **Stay on `chrono` with `chrono-tz`**: unmaintained.
- **System time zone data**: missing on Windows and in minimal containers, and different between nodes.

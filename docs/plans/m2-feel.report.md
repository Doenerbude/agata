# M2 FEEL: design report (2026-12-22)

- **Delivered:** the split of M2 into five features (`m2-feel.md`) and ADRs 0033–0039, all Accepted. Requirements: ENG-12, ENG-13, ENG-21, DMN-2, VAR-1, NFR-14, NFR-15. No production code.
- **Evidence:** `spikes/m2-feel` (DSNTK, number and date libraries) and a scan of the DMN TCK (commit `83608b1`).
- **Owner decisions:** plan and ADRs approved; times and durations are stored as ISO 8601 text.
- **Challenge:** one round, as a self-review by the main session. No independent review by devils-advocate or bpmn-expert. 2 blockers and 7 major findings resolved.
- **Checks:** `fmt` and `clippy` clean, 154 tests pass (no code changed).

## Open items

- Check the JUEL table (ADR-0039) against the Camunda 7 source: start of feature 5.
- Measure the default limits (ADR-0037): feature 3.
- `timestamptz` mapping with jiff, `sqlx` 0.8 or 0.9: M4 (ADR-0035).

## Next commands

1. `/feature docs/plans/m2-feel.md#feature-1`
2. `/feature docs/plans/m2-feel.md#feature-2`
3. `/feature docs/plans/m2-feel.md#feature-3`
4. `/feature docs/plans/m2-feel.md#feature-4` (needs only 1 and 2)
5. `/feature docs/plans/m2-feel.md#feature-5`

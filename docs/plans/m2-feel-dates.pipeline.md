# Pipeline state: m2-feel-dates

- Request: M2 feature 2 from docs/plans/m2-feel.md
- Issue: #9
- Branch: feat/m2-feel-dates (base: origin/dev @ d3ecd53, merged in)
- Pipeline: /feature
- Flags: none

| Stage | Status | Notes |
|---|---|---|
| Prep | done | |
| Plan | done | revised after round 1: 9 steps, 40 tests; ADR-0042 |
| Challenge | done | 2 rounds; round 1: 6 major, 17 minor; round 2: PROCEED, 6 minor; all resolved |
| Approve | done | 2026-12-22: plan approved, ADR-0042 Accepted; Q1 fractions count, Q2 `null` with a warning |
| Implement | open | steps 1–7 done (1 attempt each); next: step 8 of 9 |
| Review | open | security-scanner required (parsing, dependencies) |
| QA | open | |
| Docs | open | |
| Final | open | |

## Open items
- Brief agents with "read first" / "look up on demand" (stages.md, Token economy).
- Risk: the DMN document was not read; check plan §6 risk 1 if the owner supplies it.
- Step 8: `DateTime::resolve` has no `prefer` argument yet; add it in the `Fold` arm with test 33.
- Step 8: many 0100 `error_when_*` cases pass since step 4 only because there is no temporal arithmetic; they must stay `null`.
- Minor: `TCK_UPDATE=1` rewrites the list but still ends in a failed assertion (existing behavior; candidate for its own issue).
- TCK passes: 600 before, 1,064 after step 4, 1,320 after step 5, 1,419 after step 6, 1,615 after step 7.
- Docs stage: ADR-0038 point 1 says built-in names with spaces are "always known"; plan §2.4 matches the function names only before `(`. Record the narrowing in an ADR note.

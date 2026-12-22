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
| Implement | done | 9 of 9 steps, 1 attempt each |
| Review | in progress | round 1 done: no must-fix; code review 3 minor + 6 nits, security 2 low; next: fix the cheap items of `m2-feel-dates.review-r1.md`, then QA |
| QA | open | |
| Docs | open | |
| Final | open | |

## Open items
- Brief agents with "read first" / "look up on demand" (stages.md, Token economy).
- Risk: the DMN document was not read; check plan §6 risk 1 if the owner supplies it.
- Minor: `TCK_UPDATE=1` rewrites the list but still ends in a failed assertion (existing behavior; candidate for its own issue).
- TCK passes: 600 before, 1,064 after step 4, 1,320 after step 5, 1,419 after step 6, 1,615 after step 7, 1,797 after step 8, 1,799 after step 9 (of 3,011). Workspace tests: 187 before, 228 after step 9.
- Docs stage: ADR-0038 point 1 says built-in names with spaces are "always known"; plan §2.4 matches the function names only before `(`. Record the narrowing in an ADR note.
- Review fixes (known, minor): in `temporal.rs` the doc comment of `order` ended up on `property`, which was inserted between them in step 9; move it back.
- Docs stage: ADR-0042 is silent on `timezone` of a value with a plain offset or `Z`; the code gives `null` without a warning (no zone name).

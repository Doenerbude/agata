# M2 feature 2, FEEL dates: report (2026-12-22)

- **Delivered** (#9): dates, times, dates and times, and both duration types in `agata-feel`: `@"…"` literals, seven functions, comparison, ranges, arithmetic and properties. `Clock` uses `jiff`; `chrono` is gone. ENG-12, DMN-2, NFR-10 and NFR-15 in part.
- **ADRs:** 0042 (Accepted); notes on 0035 and 0038.
- **Conformance:** 1,799 of 3,011 TCK cases pass (before: 600). The list of expected failures only shrank.
- **Tests:** 187 → 230 in the workspace, plus the TCK run. `cargo deny` and `cargo audit` are clean.
- **Challenge:** 2 rounds. **Review:** 1 round by fresh agents, no must-fix finding; the fixes were checked by the main session.
- **QA:** 41 expressions by hand in three time zones (leap years, DST changes, ends of the calendar, invalid input), and the engine started on an empty PostgreSQL database.
- **Timing** (release build): comparing 400,000 pairs of times takes 8 ms with an offset, 10 ms in one zone (before the fixes: 204 ms) and 88 ms for two names of the same zone.

## Open items

- `temporal.rs` has about 1,700 lines; consider submodules at the start of feature 3 (#16).
- The DMN document itself was not read; see risk 1 in the plan.
- For feature 4 (#17): a mapping must decide how it stores values with a zone name, which are not ISO 8601 (risk 3).
- For M4: the last two days of year 9999 do not fit into `jiff::Timestamp` (risk 4).

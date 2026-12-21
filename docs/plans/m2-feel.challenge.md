# M2 FEEL: challenge

**Round 1, 2026-12-21.** At the owner's request the main session did the whole run itself. This is a **self-review**, not an independent review by devils-advocate and bpmn-expert.

| # | Finding | Severity | Resolution |
|---|---|---|---|
| 1 | `1+1+1+…` overflows the stack in evaluation although nothing is nested | blocker | Flat operator chains (ADR-0037) |
| 2 | `partial[-1]` used twice doubles a value per round; steps stay low | blocker | Depth and weight stored per value (ADR-0037) |
| 3 | The parser cannot know variable names with spaces at deployment | major | Known names plus backquotes (ADR-0038) |
| 4 | JUEL `+` on two strings adds; FEEL joins them | major | Translated only if one side is clearly numeric (ADR-0039) |
| 5 | JUEL `%` and FEEL `modulo` differ in sign for negative numbers | major | Not translated |
| 6 | JUEL `typo != "x"` would be `true` instead of an error | major | Unknown variables are errors for JUEL |
| 7 | The weight limit rejected large input variables | major | Counts only values built by the expression |
| 8 | A ternary with a null condition took the else branch without notice | major | Translated with both cases spelled out; otherwise `null` |
| 9 | The TCK license is unclear (README: CC share-alike, file: Apache 2.0) | major | Download a pinned commit, copy nothing (ADR-0038) |
| 10 | `jiff-sqlx` needs `sqlx` 0.9; the workspace has 0.8 | minor | Left to M4 (ADR-0035) |
| 11 | Years beyond 9999 are not supported by jiff | minor | `null` with a warning, TCK exception |
| 12 | JUEL behavior not checked against Camunda 7 | minor | Plan risk 3 |

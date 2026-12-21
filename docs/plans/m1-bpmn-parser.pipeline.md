# Pipeline state: m1-bpmn-parser

- Request: M1 – agata-model: BPMN parser + validation for the MVP subset incl. camunda:/operaton: namespaces
- Branch: feat/m1-bpmn-parser (base: main @ 0c44870)
- Pipeline: /feature (switched from /development-pipeline, same stages)
- Flags: none (run started with the owner's go-ahead "continue as you want")

| Stage | Status | Notes |
|---|---|---|
| 0 Prepare | done | |
| 1 Plan | done | 17 steps, 126 tests, ADR 0021–0025 (Proposed). Note: >8 steps → split question at APPROVE |
| 2 Challenge | done – round 1: REWORK (DA: 2 blockers, 3 major, 7 minor; BX: 11 semantic corrections) → findings in m1-bpmn-parser.challenge.md; round 2: plan revised (M1a 8 steps, 94 tests; pre-scan; M1b §8, codec → M4); DA round 2: PROCEED WITH CHANGES (1 major: text limit bypass via entity/CDATA split; 2 minor); round 3: planner fixed R2-1..3; round 3: DA = PROCEED (1 minor → plan risk 6) |
| 3 Approval | done | approved; ADR 0021–0025 Accepted; Q1 yes (M1a); send/message external → M1b; default limits |
| 4 Implement | done – step 1 ✓; step 2 ✓ (34 tests, ADR-0021 measurements); step 3 ✓ (47 tests); step 4 ✓ (61 tests); step 5 ✓ (79 tests); step 6 ✓ (97 tests); mutation check: 17/17 red ✓; step 7 ✓ (106 tests); step 8 ✓ (122 tests, rustdoc clean; fixture corrected by bpmn-expert: DI layout, Modeler 5.40/7.24, flow order) – all 8 steps done |
| 5 Review | done – round 1: CR = APPROVE WITH NITS (5 minor); SEC = medium (HIGH-1 ns-URI CPU DoS 17 s, 2 LOW) → fix list review-r1.md; fix round 1 ✓ (131 tests; HIGH-1 rejected in 0.6 ms, worst accepted 209 ms); review round 2: CR = APPROVE WITH NITS (2 minor, 1 nit); SEC = medium (MEDIUM-1: unbounded diagnostic sink, 2.9 MB → 192 MB; LOW-1 invisible chars) → review-r2.md; fix round 2 ✓ (135 tests; diag exploit 192 MB → 18 MB); review round 3: CR = APPROVE (1 nit: ZWNJ/ZWJ rejected → docs); SEC = low (residual LOW: more Default_Ignorable chars → M1b) |
| 6 QA | done – READY (coverage complete, all 94 planned tests present, 25 exploratory files; 3 minor) | |
| 7 Docs | done | |
| 8 Final | done | report: m1-bpmn-parser.report.md |

## Open items
- ADR-0024: record the severity of the `too-many-diagnostics` marker (warning, or error if any dropped diagnostic was an error) → docs stage.
- Step 3: `id-too-long` checks only process and flow-element IDs (not messages, errors or DI) → check in review against plan §2.8.
- Step 4: integration tests 42–44 were not run red first (TDD deviation) → reviewer to check they would fail without the code.
- Step 6: tests 63–67 not run red first (2nd TDD deviation) → mutation check: 17/17 mutations red, no test changes needed. Offsets approximate for XML-escaped values; duplicate max_expressions check (merge in step 7).
- Step 7: MAX_MAPPING_DEPTH=32 hard-coded (not in Limits) → review. extensionElements children (listeners, connector) on non-task elements unchecked → step 8.
- SEC residual LOW (round 3): `is_unsafe_char` misses part of Default_Ignorable_Code_Point/Cf (U+00AD, U+034F, U+FE00–FE0F, U+FFA0, U+E0100–E01EF, …) → generate from DerivedCoreProperties; required before IDs/topics reach UI or worker API. Added to m1-deferred.md.
- CR nit: ZWNJ/ZWJ deliberately rejected in IDs → document in ADR-0024/README (docs stage).
- QA minor 1: unknown vendor attribute on `sequenceFlow` not warned (`unknown-extension`) → /fix.
- QA minor 2: Zeebe (C8) models get only `service-task-without-implementation`; add a C8 hint / warn on `zeebe:` elements → /fix or M1b.
- QA minor 3: staged error collection (e.g. `unresolved-reference` hidden behind `duplicate-id`); vague `xml-malformed` text → document.

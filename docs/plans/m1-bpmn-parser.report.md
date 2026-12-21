# M1a report: BPMN parser (`agata-model`)

- **Pipeline:** `/feature` (started as `/development-pipeline`)
- **Branch:** `feat/m1-bpmn-parser`, 27 commits ahead of `main`
- **Result:** all stages passed. Ready to merge after the owner says yes.

## Delivered

A hardened BPMN 2.0 parser and validator for the M1a element subset:
- none start event; none and terminate end events; none intermediate throw event;
- exclusive and parallel gateways;
- external service task, including migrated Java delegates; user, business rule, manual and none tasks;
- conditions, default flows, I/O mappings, properties, async flags and retry cycles;
- `camunda:`/`operaton:`/`agata:` treated as equivalent.

Requirements: DEP-3, DEP-5 (parser part), NFR-14 (M1 part), ENG-12 (expression tagging), ENG-10/ENG-13/UT-1 (model), NFR-15 (new).

## Numbers

| | Before | After |
|---|---|---|
| Tests (workspace) | 6 | 138 |
| Diff vs `main` | | 75 files, +9,948 / −222 |
| Implementation steps | | 8 of 8 |

Final checks on a clean tree: fmt, clippy `-D warnings`, `cargo test --workspace`, rustdoc `-D warnings`, `web` build.

## ADRs

- **0021–0025:** proposed in this run and accepted by the owner at the approval stage.
- **0026** (split pipelines) and **0027** (agent models and token budgets): process decisions made during the run, both Accepted.

## Loop rounds and verdicts

| Stage | Rounds | Verdicts |
|---|---|---|
| Challenge | 3 | REWORK → PROCEED WITH CHANGES → PROCEED |
| Implement | 8 steps | one mutation check (17/17 red) for tests that skipped the red phase |
| Review | 3 | code review: APPROVE WITH NITS → APPROVE WITH NITS → **APPROVE**. Security: medium (HIGH-1) → medium (MEDIUM-1, a regression from fix round 1) → **low** |
| QA | 1 | **READY** |

Security findings that were fixed, with measurements:
- attribute/xmlns DoS (planning stage);
- text-run limit bypass;
- namespace-URI CPU DoS, 17.4 s → rejected in 0.6 ms;
- diagnostic memory amplification, 192 MB → 18 MB;
- encoding confusion;
- control and bidi characters.

Fuzzing found 0 bypasses (7M differential documents) and 0 panics (6.6M mutations).

## Open items (minor, none blocking)

1. **Security, residual LOW:** some Default_Ignorable characters are not yet rejected in IDs and topics, so two IDs can look identical. This must be fixed before IDs and topics reach the UI or the worker API. Tracked in `m1-deferred.md`.
2. **QA:** an unknown vendor attribute on a `sequenceFlow` is not warned. → `/fix`
3. **QA:** a Zeebe (C8) model gets a misleading `service-task-without-implementation` error. → `/fix` or M1b
4. **QA:** error collection is staged, and `xml-malformed` messages are vague. Documented as known limitations.
5. **Tooling:** `cargo audit`, `cargo deny` and `gitleaks` are not installed. The dependencies were checked manually against RustSec.

## Next

- M1b: events, timers, boundary events, subprocess and call activity, multi-instance. See `m1-deferred.md`; plan it together with M5.
- Or M2: FEEL. Its hand-over notes are in `m1-deferred.md` §9a.

---
name: fix
description: Agata pipeline for bugs and small changes. Runs reproduce with a failing test → fix → review including test gaps → targeted QA only for risky changes. No planner. Use when the user types /fix or reports wrong behavior or a small change.
argument-hint: "<bug description or issue> [--no-security]"
disable-model-invocation: true
---

# /fix

Read `.claude/pipeline/stages.md` first and follow its ground rules. A fix runs in `solo` mode: you do the work yourself, and only REVIEW uses fresh agents.

**Request:** $ARGUMENTS

## Sequence

| # | Stage | Parameters |
|---|---|---|
| 1 | PREP | branch `fix/<slug>`; the state file is optional for one-step fixes |
| 2 | Reproduce | Grep `docs/learnings.md` for the symptom first. Write a test that reproduces the bug and confirm it fails for the reported reason. Commit nothing yet. If the bug cannot be reproduced, stop and report to the user what was tried. |
| 3 | IMPLEMENT | Find out why it happens, not only where. Write the minimal fix that makes the reproducing test green, with no unrelated refactoring. Commit `fix(<area>): <title>`. |
| 4 | REVIEW | `fix = yes`, `tests = yes`, max 2 rounds. security-scanner only for the change types stages.md requires. |
| 5 | QA | `scope = targeted`, max 1 round. Run it only if the fix touches concurrency, transactions, SQL, the HTTP API or the UI, if REVIEW needed a second round, or if code-reviewer asks for it. Otherwise skip it and say so in FINAL. |
| 6 | DOCS | only if user-visible behavior or an API changed |
| 7 | FINAL | short. A report file is only needed if the fix took more than one round. |

Escalate: if the fix needs a design decision, or more than about 3 files of non-trivial change, stop and suggest `/design` or `/feature`.

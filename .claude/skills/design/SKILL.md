---
name: design
description: Agata pipeline for decisions before code. Covers architecture, library choice, API or schema design, and splitting a milestone into features. Runs plan ⇄ devils-advocate and the experts → ADRs → approval. No production code. Use when the user types /design or wants a decision made or a milestone broken down.
argument-hint: "<question, design topic or milestone> [--auto]"
disable-model-invocation: true
---

# /design

Read `.claude/pipeline/stages.md` first and follow its ground rules. You are the orchestrator.

**Request:** $ARGUMENTS

## Sequence

| # | Stage | Parameters |
|---|---|---|
| 1 | PREP | branch `design/<slug>` |
| 2 | PLAN | For a milestone, or anything too big for one `/feature`, use `split`: the plan lists features in order, each with its scope, requirement IDs and dependencies. For a single decision, the plan is a decision document: options, criteria, recommendation, consequences. |
| 3 | CHALLENGE | max 3 rounds. Always ask the experts that fit the topic. |
| 4 | APPROVE | skipped with `--auto`. The user accepts or rejects each ADR. |
| 5 | DOCS | only ADR index, architecture doc and requirements, where the decision changes them |
| 6 | FINAL | After a `split`, create one issue per feature. The report lists them with the next commands, e.g. `/feature docs/plans/<slug>.md#feature-1` |

No IMPLEMENT, REVIEW or QA stages. Prototype code from experiments may be written only under `spikes/<slug>/` and never merges into `crates/`.

---
name: feature
description: Agata pipeline for building a feature or part of a milestone. Runs plan ⇄ challenge → approval → TDD implementation → review + security → QA → docs → final report. Use when the user types /feature or asks to build new behavior.
argument-hint: "<feature or docs/plans/<slug>.md> [--auto] [--from plan|implement|review|qa|docs] [--solo|--agents] [--no-security]"
disable-model-invocation: true
---

# /feature

Read `.claude/pipeline/stages.md` first and follow its ground rules. The mode (`solo` or `agents`) decides whether you do the work or orchestrate it.

**Request:** $ARGUMENTS

Flags:
- `--solo` / `--agents`: set the mode instead of deriving it from the plan.
- `--auto`: skip APPROVE. Must-fix findings still stop the run.
- `--from <stage>`: resume from the state file.
- `--no-security`: skip the security-scanner. This is not allowed for the change types that stages.md lists as requiring it.

## Sequence

| # | Stage | Parameters |
|---|---|---|
| 1 | PREP | branch `feat/<slug>` |
| 2 | PLAN | Skip it if the request is an approved plan path from `/design`. Then go straight to IMPLEMENT using that plan. |
| 3 | CHALLENGE | max 3 rounds |
| 4 | APPROVE | skipped with `--auto` |
| 5 | IMPLEMENT | all plan steps |
| 6 | REVIEW | `fix = yes` |
| 7 | QA | `scope = full` |
| 8 | DOCS | |
| 9 | FINAL | |

If the plan has more than about 8 steps, or touches more than one milestone, it is too big. Stop after CHALLENGE and suggest running `/design <request>` with a split instead.

# ADR-0045: One pipeline with five fixed stages

- **Status:** Accepted
- **Date:** 2026-12-22
- **Source:** Project owner, 2026-12-22, issue #21: `/pipeline` works as in the owner's other projects. Supersedes ADR-0026, the modes and token rules for pipelines in ADR-0029 and ADR-0043 (points 1, 2, the yes for pull requests in point 7, and the rejected changelog entry per pull request).

## Context

ADR-0026 created `/design`, `/feature`, `/fix`, `/review` and `/release` with shared stage definitions. `/pipeline` was added on top to pick between them. That is a lot of process and many commands to know. The owner's other projects use one command with fixed stages, and it works well there.

## Decision

1. `/pipeline <issue>` runs every issue through five stages: Planner/Architect → Developer (TDD) → QA → Reviewer → Documentation. The main session does them itself.
2. Each stage posts exactly one short comment to the issue.
3. The pipeline pushes its branch and opens the pull request into `dev` without asking. It never merges.
4. Every run adds an entry to `CHANGELOG.md`.
5. `/design`, `/feature`, `/fix`, `/review`, `/release` and `.claude/pipeline/` are removed. `/autorun` follows `/pipeline`, but its review stays with fresh agents (ADR-0044).

The reading limits, scoped tests and `docs/learnings.md` from ADR-0043 stay. Older ADRs and reports keep the old command names.

## Consequences

- One command and one file to understand. The issue shows how the work was done.
- The review is less independent, because the session that wrote the code also reviews it. `/code-review` can add a second pass.
- There is no approval step after the plan, no state file to resume from and no challenge by a second agent. Large work has to be split into issues first.
- Open branches will often conflict in `CHANGELOG.md`; both entries are kept.
- Releases have no command; `CONTRIBUTING.md` describes the steps.

## Alternatives considered

- **Keep the five pipelines behind `/pipeline`**: fewer commands, but the same amount of process.
- **Keep the review in fresh agents**: more independent, but not how the other projects work, and it costs more tokens.

# ADR-0026: Split the development pipeline into five commands with shared stages

- **Status:** Accepted. The QA stage of `/fix` is superseded by ADR-0029; running every stage in an agent is partly superseded by ADR-0043
- **Date:** 2026-12-21
- **Source:** Project owner, 2026-12-21. Supersedes ADR-0020.

## Context

ADR-0020 introduced a single `/development-pipeline`. One pipeline for every kind of work is too heavy for small fixes and does not fit design-only work or releases. Gates that cost too much end up skipped.

## Decision

There are five pipeline skills, and all of them use the shared rules and stage definitions in `.claude/pipeline/stages.md`:

| Command | Stages |
|---|---|
| `/design` | PLAN (optionally a split into features) ⇄ CHALLENGE → APPROVE → DOCS → FINAL. No production code. |
| `/feature` | PLAN ⇄ CHALLENGE → APPROVE → IMPLEMENT → REVIEW → QA (full) → DOCS → FINAL. It can start from an approved `/design` plan. |
| `/fix` | reproduce with a failing test → IMPLEMENT (one step) → REVIEW → QA (targeted) → optional DOCS |
| `/review` | REVIEW without fixes; nothing changes |
| `/release` | full-repository security scan → QA (release, incl. E2E) → DOCS + changelog → version bump |

The ground rules from ADR-0020 still apply to every command: the orchestrator verifies results itself, loops are bounded, it never pushes or merges, and there is one ADR per decision. The rules for escalating between commands are defined in each skill.

## Consequences

- Small changes get proportionate gates; big work is planned and split first.
- A rule change is made once, in `stages.md`.
- The old `/development-pipeline` command is gone; `/feature` replaces it.

## Alternatives considered

- **Keep one pipeline with flags**: complicated flag combinations, and the gates are easy to misuse.
- **Fully separate skills without shared stages**: the rules would be duplicated and drift apart.

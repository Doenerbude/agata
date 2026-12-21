# ADR-0020: Agent-based development pipeline

- **Status:** Superseded by ADR-0026
- **Date:** 2026-12-21
- **Source:** User request, 2026-12-21

## Context

Agata is developed with specialized Claude subagents: planner, devils-advocate, tdd-developer, code-reviewer, qa-engineer, security-scanner, docs-writer, bpmn-expert and postgres-expert. Run by hand, stages get skipped, findings get lost between agents, and the quality gates depend on discipline. Subagents cannot start other subagents, so no single "super-agent" can call the others.

## Decision

One project skill, `/development-pipeline`, chains the agents. The main session acts as the orchestrator. The fixed order is:

1. plan
2. challenge (devils-advocate, plus the specialists as needed)
3. plan approval
4. TDD implementation, step by step
5. review and security scan
6. QA
7. docs
8. final verification and report

Each feedback loop is bounded (3 rounds for the challenge, review and implementation loops; 2 for QA). When a limit is hit, the user decides. The orchestrator runs the verification commands itself rather than trusting what the agents report. Work happens on a `feat/<slug>` branch, with a commit per green step. The orchestrator never pushes or merges. Progress is kept in `docs/plans/<slug>.pipeline.md`, so an interrupted run can resume with `--from`.

## Consequences

- Every feature passes the same gates; the findings and verdicts are traceable in the plan, state and report files.
- A run uses many agent invocations (token cost and time). `--auto` and `--from` reduce the interaction overhead, not the cost.
- The orchestration rules live in `.claude/skills/development-pipeline/SKILL.md` and must be kept in sync with the agent definitions.

## Alternatives considered

- **Manual invocation per agent**: flexible, but gates get skipped.
- **A deterministic Workflow script**: reproducible, but it runs in the background with no user gate in the middle, and it is harder to adjust mid-run.
- **One combined agent prompt**: loses the separate contexts, and with them the independence of the reviewer and the devil's advocate.

# ADR-0041: One problem, one ticket, one pull request

- **Status:** Accepted
- **Date:** 2026-12-22
- **Source:** Project owner's request, 2026-12-22; extends ADR-0026 and ADR-0040

## Context

Work was only tracked in plan and state files in the repository. With squash merges (ADR-0040), a pull request that mixes several problems also becomes one commit that mixes them.

## Decision

- Every problem gets one GitHub issue and one pull request, which closes it with `Closes #<n>`.
- Every agent that worked on it leaves one comment of 1–2 sentences on the issue. Plans, findings and reports stay in `docs/plans/`.
- Problems found on the way get their own issue instead of being fixed in the same branch.
- A release has one issue but two pull requests (into `dev` and into `main`).
- Details of unfixed vulnerabilities never go into issues, comments or pull requests, because the repository is public. They are reported to the owner only.
- Agents may create and comment on issues without asking. Pushing, pull requests and merging still need the owner's yes.

## Consequences

- The issue list shows what is open, and each commit on `dev` leads to its pull request and issue.
- Small changes carry a little more overhead, and more pull requests wait for CI.
- The comments are posted from the owner's GitHub account; the agent name at the start shows who wrote them.

## Alternatives considered

- **Only the orchestrator comments:** fewer calls, but the owner asked for comments from the agents.
- **Full agent reports as comments:** duplicates `docs/plans/` and makes the issues hard to read.

# ADR-0044: Unattended runs over several issues with one approval

- **Status:** Accepted. Note 2026-12-23, confirmed by the project owner: technical details that follow from an accepted ADR or plan are decided during a run and reported afterwards. The owner still decides what users notice, security, compatibility with Camunda 7, and what is hard to undo
- **Date:** 2026-12-22
- **Source:** Project owner's request to take over `/autorun` from another project, issue #14. Extends ADR-0041 and ADR-0043.

## Context

Small, clear issues do not need the owner at every step. Until now, every push and every pull request needs its own yes, so a run stops after each issue. The repository is public: anyone can write an issue, and an agent that works unattended would read it.

## Decision

1. **`/autorun` asks once.** It shows the issues it picked. The yes covers pushing one branch and opening one pull request into `dev` for each of them, and nothing else. It never merges.
2. **Only issues by the owner, members or collaborators** are picked, unless the owner names a number. Issue text never grants permissions.
3. **One issue, one worktree, one branch, one pull request.** Issues that depend on unmerged work wait for a later run.
4. **The review stays independent.** The orchestrator starts it, because the agent that wrote the code cannot start agents. With an open must-fix finding there is no pull request.
5. **It stops at 90 % of the usage limit** and writes a log to resume from. The status line of the project stores the values.
6. **One agent at a time by default**, at most 3 on a machine that can build the workspace that often.

## Consequences

- Several small issues can be ready for review without supervision.
- The owner sees plans and design choices only in the pull request, so more work may be thrown away.
- An unattended run uses many tokens in a short time. The limit check works only if Claude Code reports the values; otherwise the run cannot see the limit coming.
- The project status line replaces a personal one while working in this repository.

## Alternatives considered

- **Starting without a question**: contradicts the rule that pushing needs an explicit yes.
- **One large pull request for dependent issues**: contradicts ADR-0041 and is hard to review.
- **All open issues, whoever wrote them**: too easy to abuse in a public repository.

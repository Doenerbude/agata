# ADR-0031: Pull requests into a protected main branch

- **Status:** Superseded by 0040
- **Date:** 2026-12-21
- **Source:** Project owner's request for a git workflow and branch rules, 2026-12-21; builds on ADR-0030

## Context

Branches were merged into `main` locally, so nothing enforced the checks. Local and cloud sessions now work in parallel, and three branches used the ADR number 0029 at the same time. The repository is public and has one maintainer.

## Decision

- Short-lived branches start from `main` and return through a pull request. The steps are in `CONTRIBUTING.md`.
- A GitHub ruleset protects `main`: pull requests only, all four CI checks green on an up-to-date branch, review threads resolved, no force push, no deletion, no bypass for administrators.
- No approval is required, because a single maintainer cannot approve their own pull request.
- Only merge commits are allowed. The pipelines commit one green step at a time, and squashing would lose that.
- The ruleset is versioned in `.github/rulesets/main.json` and applied with `gh api`.

## Consequences

- Nothing reaches `main` without passing CI on Linux and Windows.
- Every change waits for CI, including docs-only ones.
- A new advisory can block unrelated pull requests until it is fixed or ignored with a reason (ADR-0028).
- In an emergency, an administrator has to disable the ruleset, which is a visible, deliberate step.
- With a second maintainer, raise the required approvals to 1.

## Alternatives considered

- **Local merges with checks by convention:** the previous practice; easy to skip.
- **Squash merges:** a shorter history, but the TDD steps are lost.
- **Git Flow with a `develop` branch:** extra merges without a benefit for one maintainer.
- **Path filters to skip CI for docs:** a skipped workflow never reports its required checks, which blocks the pull request.

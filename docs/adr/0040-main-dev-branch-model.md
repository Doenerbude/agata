# ADR-0040: Main for releases, dev for integration, feature and fix branches

- **Status:** Accepted
- **Date:** 2026-12-22
- **Source:** Project owner's request for a main/dev/feat/fix branch structure with a protected `main`, 2026-12-22; supersedes ADR-0031

## Context

Under ADR-0031 every feature and fix went straight into `main`. The owner wants `main` to hold only released states, and a separate branch where work is integrated first.

## Decision

- `main` holds releases. It only receives pull requests from `dev`.
- `dev` is the integration branch and the default branch on GitHub. Clones, cloud sessions and new pull requests therefore start from the right place.
- `feat/…` and `fix/…` branches start from `dev` and return to it through a pull request. The prefixes `design/`, `chore/` and `release/` work the same way.
- Urgent fixes also go through `dev`. There is no separate hotfix path.
- Rulesets protect both branches: pull requests only, all four CI checks green, review threads resolved, merge commits only, no force push, no deletion, no bypass for administrators. No approval is required while there is one maintainer.
- A pull request into `dev` must be up to date with `dev`. `main` does not require this: each release leaves a merge commit on `main` that `dev` lacks, so the rule would force a back-merge before every release.
- The rulesets are versioned in `.github/rulesets/` and name their branch explicitly. `~DEFAULT_BRANCH` would move the protection from `main` to `dev`.

## Consequences

- `main` always shows the last release; unfinished milestones stay on `dev`.
- A release needs an additional pull request and CI run.
- An urgent fix ships together with everything already on `dev`, so `dev` must stay releasable.
- GitHub rulesets cannot restrict the source branch, so "only `dev` into `main`" is a convention. A required CI check could enforce it later.
- The weekly CI run checks the default branch, now `dev`.
- With a second maintainer, raise the required approvals to 1.

## Alternatives considered

- **Pull requests straight into `main` (ADR-0031):** fewer merges, but `main` mixes released and unreleased work.
- **Leaving `dev` unprotected:** faster, but failures would only show up at release time, and `dev` could be deleted when its pull request is merged.
- **Hotfix branches from `main`:** ship a fix without the rest of `dev`, but need a back-merge into `dev`. Reconsider once released versions are in production use.

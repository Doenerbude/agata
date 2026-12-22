---
name: release
description: Agata pipeline for preparing a release. Runs a full security scan → full QA including PostgreSQL and E2E tests → docs and changelog → version bump. Never tags, pushes or merges without the user's yes. Use when the user types /release.
argument-hint: "<version, e.g. 0.2.0> [--from security|qa|docs|bump]"
disable-model-invocation: true
---

# /release

Read `.claude/pipeline/stages.md` first and follow its ground rules. You are the orchestrator.

**Version:** $ARGUMENTS

## Sequence

| # | Stage | Parameters |
|---|---|---|
| 1 | PREP | Branch `release/<version>` from `dev`. Check that the version is greater than the current one in `Cargo.toml`. Collect the commits since the last tag (or since the start, for the first release). |
| 2 | Security | Run **security-scanner** on the whole repository, not a diff: all automated scans (cargo audit, cargo deny, npm audit, secrets search, and trivy on the built image if available) plus the manual threat-model review. Fix must-fix findings via **tdd-developer** with VERIFY and commit, max 2 rounds. Otherwise stop and ask. |
| 3 | QA | `scope = release`, max 2 rounds. Build the Docker image and run E2E against it (`docker compose -f deploy/docker-compose.yml --profile full up -d --build`). |
| 4 | DOCS | plus `CHANGELOG.md` (Keep a Changelog format, grouped by Added/Changed/Fixed/Security, with requirement IDs). Check that the README quickstart works on the released image. |
| 5 | Bump | Set the version in `Cargo.toml` (workspace) and `web/package.json`, update `Cargo.lock`, run VERIFY, commit `release: v<version>`. |
| 6 | FINAL | The report lists the security and QA verdicts and the release notes draft. Ask the user to approve each step: the pull request into `dev` and its merge, then the release pull request into `main` (built from `main` with the content of `dev`, see `CONTRIBUTING.md`) and its merge, each once CI is green, and then the tag `v<version>` on the new commit in `main`. Do none of them without an explicit yes. |

One issue covers the whole release. It is the only kind with two pull requests: the one into `dev` says `Refs #<n>`, the one into `main` is followed by closing the issue by hand.

The release is blocked while any must-fix finding is open.

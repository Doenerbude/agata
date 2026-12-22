---
name: merge-queue
description: Check the open pull requests into dev for CI and review state, and squash-merge the ready ones in order after the user's yes. Use when the user types /merge-queue or asks to merge the open pull requests.
argument-hint: "[pull request numbers; default = all open ones into dev]"
disable-model-invocation: true
---

# /merge-queue

**Pull requests:** $ARGUMENTS

Only pull requests into `dev`. Never touch one into `main`; that is a release (`CONTRIBUTING.md`, ADR-0040).

1. **List**, oldest first, without drafts:
   `gh pr list --base dev --state open --json number,title,isDraft,mergeable,mergeStateStatus,reviewDecision,statusCheckRollup`
2. **Judge.** Ready means: every check succeeded, `reviewDecision` is empty or `APPROVED`, and there is no conflict. An empty check list is **not** ready, because `dev` requires green CI. For a failed check, name it; do not read its full log.
3. **Ask.** Show a table (number, title, CI, review, ready or the reason why not) and ask which ones to merge. Merge nothing without an explicit yes.
4. **Merge one at a time.** Fetch the state again right before each merge, because the previous one may have changed it. Then run `gh pr merge <n> --squash`. Never use `--admin`, and never bypass a branch rule.
5. **If a branch is behind or conflicts**, stop and report the files. With the user's yes, merge `origin/dev` into it in a separate worktree. Resolve only conflicts in lists where both sides added lines (ADR index, `CHANGELOG.md`, `docs/learnings.md`) by keeping both. If two branches used the same ADR number, the later one renumbers. Leave conflicts in code to the user. Run format check, lint and all tests from `CLAUDE.md`, push after the user's yes, and wait for CI.
6. **Report** what was merged, what is still open and why. Check that the issue of each merged pull request is closed (`Closes #<n>` does it, because `dev` is the default branch).

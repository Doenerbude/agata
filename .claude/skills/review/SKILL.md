---
name: review
description: Agata pipeline for an on-demand review of a diff, branch or path. Runs code-reviewer and security-scanner in parallel and reports the findings. Changes nothing. Use when the user types /review.
argument-hint: "[diff target: branch, commit range or path; default = uncommitted changes, else current branch vs dev] [--no-security]"
disable-model-invocation: true
---

# /review

Read `.claude/pipeline/stages.md` first (ground rules: concise output, severity mapping). This pipeline does not branch, commit, keep a state file or create issues. The agents comment only if the target belongs to an issue.

**Target:** $ARGUMENTS

1. Work out the diff:
   - the given target, if one is given
   - otherwise uncommitted changes (`git diff HEAD` plus untracked files)
   - otherwise `git diff origin/dev...HEAD`

   If the diff is empty, say so and stop.
2. Run REVIEW with `fix = no`. code-reviewer always; security-scanner unless `--no-security` is given or the diff is docs-only.
3. Give the user one merged list, ranked must-fix first. Each finding has `file:line`, the problem and the fix. End with both verdicts. Then offer to create one issue per must-fix item and to run `/fix` on them.

# ADR-0043: Small work runs in one session, and reading has a budget

- **Status:** Accepted. Points 1 and 2, the yes for pull requests in point 7 and the rejected changelog entry are superseded by ADR-0045
- **Date:** 2026-12-22
- **Source:** Project owner's request to cut the tokens spent on research, issue #12. Partly supersedes ADR-0029 (point 2: one agent per step) and ADR-0026 (every stage runs in an agent).

## Context

The 21 session and agent transcripts on the development machine show where the tokens go:

- Input dominates: about 21.7M tokens read from the cache and 1.9M written to it, against 0.4M of output.
- Agents read in bulk. One code review reached 180k tokens of context, a security review 119k, a planner 179k. The largest single results, up to 29k characters, are mostly source files and plans printed with `cat` or `sed`. The reading limits in `CLAUDE.md` were understood as rules for the Read tool only.
- Every agent starts cold and reads the plan and the code again. The nine implementation agents alone read about 6.4M tokens from the cache.

Another project of the owner runs all stages in one session, tests only the changed files during development, and keeps a file of learnings.

## Decision

1. **Two modes.** `solo` is the default for up to 3 plan steps and for `/fix`: the main session plans, implements, tests and documents. Only the review uses fresh agents. `agents` stays for larger or riskier work.
2. **Small consecutive steps on the same files may share one tdd-developer**, up to the existing context cap.
3. **The reading limits apply to every way of reading**, including `cat`, `sed` and `git diff` in Bash. A hook blocks Read, `cat` and `sed` calls that print more than 400 lines, with a documented way around it.
4. **Research needs a written question.** Experts run only if the plan leaves one open.
5. **Scoped tests during a step**, the whole workspace once in VERIFY.
6. **`docs/learnings.md`** collects facts that cost time, so nobody researches them twice.
7. **New commands:** `/pipeline`, `/decide`, `/create-ticket`, `/improve` and `/merge-queue`. They load only when typed. The rules of ADR-0040 and ADR-0041 stay: no push, pull request or merge without the owner's yes.

## Consequences

- Fewer cold starts and smaller contexts. The saving is not measured yet; compare the next `/feature` and `/fix` with the numbers above.
- In `solo` mode the main session grows faster, so the session breaks of ADR-0029 matter more.
- Risk: planning and QA by the author are less independent. The review stays independent, and risky work uses `agents`.
- The hook needs Node.js, which the web UI needs anyway. Without it, the hook reports an error and the call goes through.
- Risk: a narrow reading range can hide a problem. Reviewers may still widen it for a concrete question.

## Alternatives considered

- **All work in one session, as in the other project**: cheap for small work, but a feature with nine steps would outgrow one context.
- **Cheaper models for all agents**: does not reduce what they read, and ADR-0029 already rejected it for security and challenge.
- **A mandatory changelog entry per pull request**: every pair of open branches would conflict in the same place. `/release` writes the changelog from the merged issues.
- **A `.claudeignore` file**: not a documented Claude Code feature. Deny rules in `.claude/settings.json` are.

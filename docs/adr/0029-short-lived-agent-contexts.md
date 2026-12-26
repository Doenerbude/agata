# ADR-0029: Short-lived agent contexts and session breaks

- **Status:** Accepted. Point 2 (one agent per step) is partly superseded by ADR-0043; the rules for pipelines are superseded by ADR-0045
- **Date:** 2026-12-21
- **Source:** Token analysis of the M1a and `/fix` session transcripts, requested by the project owner. Partly supersedes ADR-0027 (point 4: resume and `/clear` rules) and ADR-0026 (QA stage of `/fix`).

## Context

The transcripts show what a run costs. Units are input-token equivalents: cache read 0.1, 5-minute cache write 1.25, 1-hour cache write 2, output 5. Price differences between models are ignored.

- The M1a run cost 15.0M. Cache reads, meaning contexts re-read on every turn, were 47% of that.
- The main session took 32%. It grew from 44k to 364k tokens over 149 turns.
- Subagent prompt caches last 5 minutes. Four agents resumed after about 9 minutes each re-wrote 97–124k tokens. ADR-0027 told the orchestrator to resume them.
- A security agent resumed for a second round cost 1,088k for both rounds. A fresh one did round 3 for 255k.
- tdd-developer agents reached 113–186k tokens and up to 72 turns.
- In two small fixes, review, security and QA together cost twice as much as the implementation. QA was about 10% of the total.

## Decision

1. **Resume rule.** An agent is resumed only within 5 minutes, below about 60k tokens of context, and for the same task. Otherwise a fresh agent gets the findings, their resolutions and the commit range of the fixes.
2. **One tdd-developer per plan step**, with a cap of about 100k tokens and a hand-over note when it is reached. Agents batch reads, edits and checks to save turns.
3. **Session breaks.** For plans with more than 3 steps, the orchestrator recommends `/clear` after APPROVE and after IMPLEMENT, and gives the command to continue. It still does so after every FINAL. `--auto` runs do not stop.
4. **Diff-first review.** Reviewers and QA start from `git diff -U15` and the list of changed functions. Follow-up rounds check only the fixes and the listed findings.
5. **QA in `/fix` depends on risk.** code-reviewer also checks for test gaps. A separate QA run happens only for concurrency, transactions, SQL, the HTTP API or the UI, after a second review round, or when the reviewer asks for it.

Models, effort levels and the other budgets of ADR-0027 stay as they are.

## Consequences

- Estimated savings for a run like M1a: about 10% from session breaks, 4–7% from the resume rule and 3–5% from step-sized agents. The estimates overlap and come from a single large run. Measure again after the next `/feature`.
- State, findings and hand-over notes must be complete, because the next session or agent sees nothing else.
- Risk: a fresh reviewer may raise settled points again. Mitigation: the brief lists the resolved findings.
- Risk: small fixes lose an independent QA pass, which did add tests in the `unsafe-literals` fix. If bugs slip through, make QA mandatory in `/fix` again.
- Risk: a diff-first review can miss problems outside the diff. Reviewers still follow callers and untrusted input, and `/release` scans the whole repository.

## Alternatives considered

- **Keep resuming agents**: keeps their reasoning, but costs a full cache write after most pauses.
- **Shorten `CLAUDE.md`, agent prompts and ADRs**: they are about 1k tokens or less per file in most cases, so the gain is negligible.
- **Cheaper models for security and challenge**: these roles found the most serious problems in M1a.
- **Drop QA from `/fix` completely**: too risky for changes that only fail in a running system.

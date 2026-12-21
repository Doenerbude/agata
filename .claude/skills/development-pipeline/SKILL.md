---
name: development-pipeline
description: Runs Agata's full development pipeline for a milestone or feature. It chains the project subagents with feedback loops and gates in this order — planner ⇄ devils-advocate (plus bpmn-expert/postgres-expert as needed) → plan approval → tdd-developer per step → code-reviewer + security-scanner ⇄ fixes → qa-engineer ⇄ fixes → docs-writer → final verification and report. Use when the user types /development-pipeline or asks to run the pipeline for a milestone or feature.
argument-hint: "<milestone or feature, e.g. M1 BPMN parser> [--auto] [--from plan|implement|review|qa|docs] [--no-security]"
disable-model-invocation: true
---

# Agata development pipeline

You are the **orchestrator**. Subagents cannot start other subagents, so you run every stage yourself with the Agent tool (`subagent_type` = the agent's name). You pass each agent the artifacts it needs and enforce the gates. You do not write production code yourself. If you find a problem, send it back to the responsible agent.

**Request:** $ARGUMENTS

Flags:
- `--auto`: skip the plan-approval gate (stage 3). Blockers still stop the run.
- `--from <stage>`: resume at `plan`, `implement`, `review`, `qa` or `docs`. Use the existing plan and the state file.
- `--no-security`: skip the security-scanner in stage 5. Not allowed if the change touches auth, parsing, scripting, connectors or the API.

## Ground rules

- **Verify, don't trust.** After every stage that claims "tests pass", run the commands yourself: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, plus `cd web && npm run build && npm run lint` if `web/` changed. In Git Bash on Windows, prefix with `export PATH="$HOME/.cargo/bin:$PATH"`. A failing check sends the work back; it never moves forward.
- **State file.** Keep `docs/plans/<slug>.pipeline.md` up to date: the current stage, loop counters, agent verdicts, the commits made and open items. `--from` resumes from it.
- **Loop limits.** Each feedback loop has a maximum number of rounds (given below). When the limit is hit, stop and ask the user, showing the unresolved findings. Do not loop forever and do not quietly accept.
- **Progress.** After each stage, tell the user in one or two lines what happened (verdict, counts). Keep the details in the state file.
- **Git.** Work on a branch `feat/<slug>` (create it from the current branch at the start; the working tree must be clean, otherwise ask). Commit after each green implementation step and after each fix round, using the project's commit attribution. Never push, merge or rewrite history.
- **Concise output.** Every agent follows its "Output budget" section: as much as needed, as little as possible. Brief agents the same way: give them paths and the facts they need, not a re-telling. Your own progress notes to the user are 1–2 lines per stage. The final report is short and points to the files.
- **ADRs.** Every significant decision gets its own ADR (ADR-0001). New ADRs start as `Proposed`. Only the user sets them to `Accepted` (at the gate in stage 3 or at the end).

## Stage 0: Prepare

1. Derive a short `<slug>` from the request (e.g. `m1-bpmn-parser`).
2. Check `git status`, then create and switch to `feat/<slug>`.
3. Read `CLAUDE.md`, `docs/03-architecture.md` §12 (milestones) and `docs/adr/README.md`, so you can brief the agents precisely.
4. Create the state file.

## Stage 1: Plan

Run **planner** with the request, the milestone row from the architecture doc, and the instruction to write `docs/plans/<slug>.md` including its ADR drafts.

## Stage 2: Challenge (loop, max 3 rounds)

Run the following **in parallel**:
- **devils-advocate** on the plan and its ADR drafts. Always.
- **bpmn-expert**: only if the plan touches execution semantics, BPMN/DMN/FEEL or Camunda compatibility. Ask it to check the semantics and propose conformance fixtures.
- **postgres-expert**: only if the plan adds migrations, hot queries or locking. Ask it to check the schema and locking, with expected query plans.

Then:
- Verdict `REWORK`, or any `blocker`/`major` finding from any of them: send **all** findings to **planner** (use SendMessage to the same planner agent if it is still addressable, otherwise start a new run with the plan path and the findings). The planner revises the plan and the ADRs, and records in the plan how it resolved each finding. Then run devils-advocate again.
- Verdict `PROCEED` or `PROCEED WITH CHANGES` with only minor items: continue. Minor items go into the plan's "Risks" section.

## Stage 3: Gate — plan approval (skipped with `--auto`)

Show the user a summary:
- the goal and the requirement IDs covered
- the number of steps
- the new ADRs, by title
- the devils-advocate verdict and any remaining minor risks

Then ask with AskUserQuestion:
- **Approve** (optionally also accept the new ADRs)
- **Change** (the user's notes go back to the planner, then return to stage 2)
- **Stop**

## Stage 4: Implement (one loop per plan step)

For each step in the plan's "Steps" section, in order:
1. Run **tdd-developer** with the plan path, the step number, and the tests for that step from the plan's test list.
2. Run the verification commands yourself.
   - Red: send the output back to the same tdd-developer. If the step is still red after 3 attempts, stop and ask the user.
   - Green: commit `<slug>: step N – <title>`.
3. Update the state file.

If a step reveals that the plan is wrong, pause. Send the problem to **planner**, which amends the plan and writes an ADR if a decision changes. Then continue.

## Stage 5: Review (loop, max 3 rounds)

Run **in parallel**, both on the branch diff against its base (`git diff <base>...HEAD`):
- **code-reviewer**
- **security-scanner**. Always run it on changes to auth, XML/BPMN/DMN parsing, scripting, connectors, the API, SQL or dependencies. Skip it with `--no-security` or for docs-only changes.

Collect the findings:
- Findings rated `blocker`/`major` (reviewer) or `critical`/`high`/`medium` (security): send them all to **tdd-developer** as one fix list. Fixes need a test that reproduces the issue first, where one is possible. Verify, commit `<slug>: review fixes (round N)`, and run the review again on the new diff.
- Only minor findings, nits or low-severity issues: fix the cheap ones with the same fix round, list the rest in the final report and continue.

## Stage 6: QA (loop, max 2 rounds)

Run **qa-engineer** with the plan path, the requirement IDs and the branch diff. Tell it that a PostgreSQL instance can be started with `docker compose -f deploy/docker-compose.yml up -d postgres`.
- `NOT READY`: send the bugs to **tdd-developer**, which fixes them test-first. Verify, commit, and run QA again.
- `READY`: commit any tests that QA added, then continue.

## Stage 7: Docs

Run **docs-writer** with the plan, the diff and the list of ADRs. It updates the requirement status in `docs/02-requirements.md`, the ADR index, the README and guide where affected, the architecture doc where the code deviates, and rustdoc. The `cargo doc --no-deps` build must not warn. Verify and commit `<slug>: docs`.

## Stage 8: Final verification and report

1. Run all verification commands once more on a clean tree.
2. Write `docs/plans/<slug>.report.md`, covering:
   - the requirement IDs delivered
   - the commits made
   - the test counts before and after
   - the ADRs, with their status
   - the review, security and QA verdicts, with any open minor items
   - the time spent in the loops (number of rounds)
3. Commit the report and the state file.
4. Tell the user:
   - what was delivered
   - the branch name and its commits
   - the open items
   - the ADRs still `Proposed`

   Then ask whether to accept the proposed ADRs and whether to merge the branch. Never merge without an explicit yes.

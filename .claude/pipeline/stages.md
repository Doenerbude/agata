# Agata pipelines: shared rules and stages

Every pipeline skill (`/design`, `/feature`, `/fix`, `/review`, `/release`) reads this file first. The skill picks the stages and parameters; this file defines how each stage works. Change a rule here, and it changes for every pipeline.

## Ground rules (all pipelines)

- **Orchestrator.** The main session runs every stage with the Agent tool (`subagent_type` = agent name). Subagents cannot start other subagents. The orchestrator does not write production code; problems go back to the responsible agent.
- **Verify, don't trust** (the `VERIFY` step). The orchestrator runs these itself after every stage that changes code: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`; plus `cd web && npm run build && npm run lint` if `web/` changed. In Git Bash on Windows, run `export PATH="$HOME/.cargo/bin:$PATH"` first. A failing check sends the work back and never moves forward.
- **State file.** Keep `docs/plans/<slug>.pipeline.md` up to date: pipeline, stage, loop counters, verdicts, commits, open items. `--from <stage>` resumes from it. (`/review` keeps no state file.)
- **Loop limits.** Every loop has a maximum. When it is reached, stop and ask the user, showing the unresolved findings. Never loop forever and never quietly accept.
- **Concise output.** Agents follow their "Output budget" section: as much as needed, as little as possible. Brief them with paths and the facts they need, not a re-telling. Progress notes to the user are 1–2 lines per stage.
- **Token economy.**
  - Brief agents with exact references (plan step, section numbers, test numbers, file paths), never with "read the docs".
  - Resume the same agent with SendMessage for follow-up rounds of the same task, because its context is already loaded. Start a fresh agent when its context has grown beyond about 150k tokens, or when the task changes.
  - Call experts only with concrete questions. Do not ask them to re-check corrections that were already adopted.
  - Challenge findings go to `docs/plans/<slug>.challenge.md`, not into the plan.
  - After FINAL, recommend `/clear` to the user. A new run resumes from the state file with `--from`.
  - Filter command output to the essentials (counts, errors), e.g. `grep -E "test result|FAILED|^error"`.
- **Git.** Work on a branch (`feat/<slug>`, `fix/<slug>`, `design/<slug>` or `release/<version>`) created from the current branch; the working tree must be clean, otherwise ask. Commit after each green step, using the project's commit attribution. Never push, merge, tag or rewrite history without the user's explicit yes.
- **ADRs.** Every significant decision gets its own ADR (ADR-0001). New ADRs start as `Proposed`; only the user sets them to `Accepted`. Pick the next free number from `docs/adr/README.md` at the time of writing.
- **Severity mapping.** "Must fix" means: reviewer `blocker`/`major`, security `critical`/`high`/`medium`, QA `critical`/`major`, devils-advocate `blocker`/`major`. Everything else is "minor".

## Stages

### PREP
1. Derive a short `<slug>` from the request.
2. Check `git status`, then create the branch.
3. Read `CLAUDE.md`, `docs/adr/README.md`, and for milestones `docs/03-architecture.md` §12.
4. Create the state file.

### PLAN
Run **planner** with the request and the context (milestone row, related requirement IDs). Output: `docs/plans/<slug>.md` with a TDD test list, steps and ADR drafts. Parameter `split`: for work too big for one feature run, the plan instead splits it into features, each with its own scope, requirement IDs and order (the input for later `/feature` runs).

### CHALLENGE (loop, max 3 rounds)
Run these in parallel:
- **devils-advocate** on the plan and its ADR drafts. Always.
- **bpmn-expert**, if the plan touches execution semantics, BPMN/DMN/FEEL or Camunda compatibility.
- **postgres-expert**, if it adds migrations, hot queries or locking.

If there is any must-fix finding, or the verdict is `REWORK`, send **all** the findings to **planner**, preferably via SendMessage to the same planner agent. The planner revises the plan and ADRs and notes how it resolved each finding. Then repeat. When only minor findings remain, they go into the plan's "Risks" section.

### APPROVE (gate; skipped with `--auto`)
Show:
- the goal
- the requirement IDs
- the number of steps or features
- the new ADRs
- the remaining risks

Then ask with AskUserQuestion: **Approve** (optionally also accept the ADRs) / **Change** (the notes go to the planner, then back to CHALLENGE) / **Stop**.

### IMPLEMENT (one loop per plan step, max 3 attempts per step)
For each step in the plan:
1. Run **tdd-developer** with the plan path, the step number and that step's tests.
2. Run VERIFY. If it is red, send the output back to the same agent. If it is green, commit `<slug>: step N – <title>`.

If the plan turns out to be wrong: pause, let **planner** amend it (with an ADR if a decision changes), then continue.

### REVIEW (loop, max 3 rounds)
Run these in parallel, on `git diff <base>...HEAD`:
- **code-reviewer**
- **security-scanner**: required on changes to auth, XML/BPMN/DMN parsing, scripting, connectors, the API, SQL or dependencies. Skipped for docs-only changes or with `--no-security` where that is allowed.

Parameter `fix`:
- **yes**: send all must-fix findings to **tdd-developer** as one list (reproduce with a test first, where possible). Fix cheap minor items in the same round. Run VERIFY, commit `<slug>: review fixes (round N)`, and review again.
- **no**: report only.

### QA (loop, max 2 rounds)
Run **qa-engineer** with the plan path (if there is one), the requirement IDs and the diff. Parameters:
- `scope = full`: the whole feature, the coverage table and integration tests.
- `scope = targeted`: only the changed behavior and its neighbors.
- `scope = release`: everything, including tests that need PostgreSQL (`docker compose -f deploy/docker-compose.yml up -d postgres`, `--include-ignored`) and E2E against the Docker image.

`NOT READY`: send the bugs to **tdd-developer**, run VERIFY, commit, and repeat. `READY`: commit the tests QA added.

### DOCS
Run **docs-writer** with the plan, the diff and the ADR list. It updates:
- the requirement status
- the ADR index
- the README and guide
- the architecture doc, where it deviates from the code
- rustdoc (`cargo doc --no-deps` must not warn)

Run VERIFY and commit `<slug>: docs`.

### FINAL
1. Run VERIFY on a clean tree.
2. Write `docs/plans/<slug>.report.md` with:
   - what was delivered (requirement IDs)
   - the commits
   - the test counts before and after
   - the ADRs and their status
   - the verdicts
   - the open minor items
   - the loop rounds per loop
3. Commit the report.
4. Tell the user what was delivered, the branch, the open items and the `Proposed` ADRs. Ask whether to accept the ADRs and whether to merge.

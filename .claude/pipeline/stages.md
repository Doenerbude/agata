# Agata pipelines: shared rules and stages

Every pipeline skill (`/design`, `/feature`, `/fix`, `/review`, `/release`) reads this file first. The skill picks the stages and parameters; this file defines how each stage works. Change a rule here, and it changes for every pipeline.

## Ground rules (all pipelines)

- **Mode** (ADR-0043). Decide it in PREP, or right after PLAN once the steps are known, and write it to the state file.
  - **`solo`** (default): at most 3 plan steps, or a `/fix`. The main session does PLAN, IMPLEMENT, QA and DOCS itself, following the rules in the matching `.claude/agents/<name>.md` (open only the ones you need, once). Only REVIEW uses fresh agents, because the author should not review their own work. Where a stage below says "run" or "send to" an agent, do that work yourself.
  - **`agents`**: more than 3 steps, or work on concurrency, migrations or the public API. The main session orchestrates with the Agent tool (`subagent_type` = agent name), writes no production code and sends problems back to the responsible agent. Subagents cannot start other subagents.
- **Verify, don't trust** (the `VERIFY` step). The orchestrator runs these itself after every stage that changes code: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`; plus `cd web && npm run build && npm run lint` if `web/` changed. In Git Bash on Windows, run `export PATH="$HOME/.cargo/bin:$PATH"` first. A failing check sends the work back and never moves forward.
- **State file.** Keep `docs/plans/<slug>.pipeline.md` up to date: pipeline, stage, loop counters, verdicts, commits, open items. `--from <stage>` resumes from it. (`/review` keeps no state file.)
- **Loop limits.** Every loop has a maximum. When it is reached, stop and ask the user, showing the unresolved findings. Never loop forever and never quietly accept.
- **Concise output.** Agents follow their "Output budget" section: as much as needed, as little as possible. Brief them with paths and the facts they need, not a re-telling. Progress notes to the user are 1–2 lines per stage.
- **Token economy.**
  - **Reading budget** (all agents and the main session). The limits of `CLAUDE.md` ("Reading and searching") also apply to `cat`, `sed -n` and `git diff` in Bash. Locate first, then read the range. Read a diff per file, not in one piece. Never read the same range twice.
  - **Check `docs/learnings.md` before researching** a tool, library or test-runner problem (`grep -n -i <keyword>`). Add an entry when something non-obvious cost time.
  - **Research needs a question.** Start an expert, a web search or a broad code search only for a question written down first, whose answer changes the plan or the code. Stop when it is answered.
  - Brief agents with exact references (plan step, section numbers, test numbers, file paths), never with "read the docs".
  - **Only necessary inputs.** A brief separates "read first" (the few sections and files the task cannot be done without) from "look up on demand" (pointers for a concrete question). Do not list a file just because it is related. This applies to every agent, including the planner.
  - **Resume or start fresh** (ADR-0029). Resume an agent with SendMessage only if it finished less than 5 minutes ago (its prompt cache is still warm), its context is below about 60k tokens, and the task is the same. Otherwise start a fresh agent and brief it with the findings file, how each finding was resolved, and the commit range of the fixes. If you cannot tell the context size, start fresh.
  - Brief reviewers and QA with the commit range and the list of changed functions (`file: function`), so they do not search for them.
  - Call experts only with concrete questions. Do not ask them to re-check corrections that were already adopted.
  - Challenge findings go to `docs/plans/<slug>.challenge.md`, not into the plan.
  - **Session breaks** (ADR-0029). After APPROVE and after IMPLEMENT, if the plan has more than 3 steps, and always after FINAL: commit the state file and recommend `/clear` to the user. After APPROVE and IMPLEMENT, also give the exact command to continue, e.g. `/feature docs/plans/<slug>.md --from review`, and end the turn. If the user prefers to continue in the same session, do so. With `--auto`, do not stop; mention the break in the progress note.
  - Filter command output to the essentials (counts, errors), e.g. `grep -E "test result|FAILED|^error"`.
- **Git.** Work on a branch (`feat/<slug>`, `fix/<slug>`, `design/<slug>` or `release/<version>`) created from an up-to-date `dev` (`git fetch`, then `origin/dev`); build on another branch only if the work depends on it. The working tree must be clean, otherwise ask. Commit after each green step, using the project's commit attribution. Pull requests go into `dev`; only a release goes from `dev` into `main`. Both change only through squash-merged pull requests with green CI (ADR-0040, `CONTRIBUTING.md`); never merge into them locally. Never push, open or merge a pull request, tag or rewrite history without the user's explicit yes. In `/autorun`, the yes at the start covers the push and the pull request of the listed issues (ADR-0044).
- **Tickets** (ADR-0041). One problem = one GitHub issue = one pull request.
  - Every pipeline run that changes files has exactly one issue. Pass its number to every agent in the brief.
  - Every agent ends its run with one comment on the issue: what it did, 1–2 sentences, e.g. `gh issue comment <n> --body "**code-reviewer:** Reviewed the parser change, 1 major finding."`. The orchestrator does the same for work it did itself. No findings lists, logs or reports in comments.
  - A separate problem found on the way (an existing bug, an open minor item) gets its own issue and is not fixed in the current branch. Must-fix findings about the current change belong to the current issue. Search the open issues first to avoid duplicates.
  - The repository is public. Never write details of an unfixed vulnerability, secrets or personal data into an issue, comment or pull request. Report a vulnerability in released or merged code to the user only.
  - Creating issues and commenting on them needs no extra yes. Pushing, pull requests and merging still do.
- **ADRs.** Every significant decision gets its own ADR (ADR-0001). New ADRs start as `Proposed`; only the user sets them to `Accepted`. Pick the next free number from `docs/adr/README.md` at the time of writing, and check the open pull requests too. If two branches use the same number, the one merged later renumbers.
- **Severity mapping.** "Must fix" means: reviewer `blocker`/`major`, security `critical`/`high`/`medium`, QA `critical`/`major`, devils-advocate `blocker`/`major`. Everything else is "minor".

## Stages

### PREP
With `--from`: read the state file, check out its branch, and go straight to the named stage. Skip the steps below.

1. Derive a short `<slug>` from the request.
2. Check `git status`, then create the branch.
3. Use the issue named in the request. Otherwise search the open issues for the problem, and create one if there is none: `gh issue create --title "<problem>" --body "<1–3 sentences>"`. If the request contains several independent problems, create one issue for each and ask which to start with.
4. Read `CLAUDE.md`, `docs/adr/README.md`, and for milestones `docs/03-architecture.md` §12.
5. Create the state file, with the issue number.

### PLAN
Run **planner** with the request and the context (milestone row, related requirement IDs). Output: `docs/plans/<slug>.md` with a TDD test list, steps and ADR drafts. Parameter `split`: for work too big for one feature run, the plan instead splits it into features, each with its own scope, requirement IDs and order (the input for later `/feature` runs).

### CHALLENGE (loop, max 3 rounds)
In `solo` mode, argue against the plan yourself in 3–5 lines (is it needed, is there a simpler way, what breaks) and skip the agents, unless the plan contains an ADR draft.

Otherwise run these in parallel:
- **devils-advocate** on the plan and its ADR drafts. Always.
- **bpmn-expert**, if the plan leaves a concrete question open about execution semantics, BPMN/DMN/FEEL or Camunda compatibility. Put the questions in the brief.
- **postgres-expert**, if it adds migrations, hot queries or locking. Name the statements to check.

If there is any must-fix finding, or the verdict is `REWORK`, send **all** the findings to **planner**, resumed or fresh according to the resume rule. The planner revises the plan and ADRs and notes how it resolved each finding. Then repeat. When only minor findings remain, they go into the plan's "Risks" section.

### APPROVE (gate; skipped with `--auto`)
Show:
- the goal
- the requirement IDs
- the number of steps or features
- the new ADRs
- the remaining risks

Then ask with AskUserQuestion: **Approve** (optionally also accept the ADRs) / **Change** (the notes go to the planner, then back to CHALLENGE) / **Stop**.

### IMPLEMENT (one loop per plan step, max 3 attempts per step)
While working on a step, test only what it touches: `cargo test -p <crate> <filter>`. The whole workspace is tested in VERIFY.

For each step in the plan (in `solo` mode, do step 1 yourself):
1. Run a **fresh tdd-developer** with the plan path, the step number, that step's tests, and the files and functions it builds on. Give one agent 2–3 consecutive steps if they are small and change the same files; it reports after each step and waits for VERIFY and the commit. This hand-over counts as the same task for the resume rule.
2. Run VERIFY. If it is red, send the filtered output back, resumed or fresh according to the resume rule. If it is green, commit `<slug>: step N – <title>`.
3. If an agent stops at its context cap with the step unfinished, start a fresh one with its hand-over note. This does not count as a failed attempt.

If the plan turns out to be wrong: pause, let **planner** amend it (with an ADR if a decision changes), then continue.

### REVIEW (loop, max 3 rounds)
Run these in parallel, on `git diff <base>...HEAD`:
- **code-reviewer**
- **security-scanner**: required on changes to auth, XML/BPMN/DMN parsing, scripting, connectors, the API, SQL or dependencies. Skipped for docs-only changes or with `--no-security` where that is allowed.

For a further round, write the findings and their resolutions to `docs/plans/<slug>.review-rN.md` (in `/fix`, the brief is enough). The next round checks only the fix commits and those findings, not the whole diff again.

Parameter `tests = yes` (used by `/fix`): code-reviewer also checks for test gaps, which replaces a separate QA run.

Parameter `fix`:
- **yes**: send all must-fix findings to **tdd-developer** as one list (reproduce with a test first, where possible). Fix cheap minor items in the same round. Run VERIFY, commit `<slug>: review fixes (round N)`, and review again.
- **no**: report only.

### QA (loop, max 2 rounds)
In `solo` mode, do this yourself with the rules of `qa-engineer.md`: try to break the feature, do not trust your own green tests.

Run **qa-engineer** with the plan path (if there is one), the requirement IDs and the diff. Parameters:
- `scope = full`: the whole feature, the coverage table and integration tests.
- `scope = targeted`: only the changed behavior and its neighbors.
- `scope = release`: everything, including tests that need PostgreSQL (`docker compose -f deploy/docker-compose.yml up -d postgres`, `--include-ignored`) and E2E against the Docker image.

`NOT READY`: send the bugs to **tdd-developer**, run VERIFY, commit, and repeat. `READY`: commit the tests QA added.

### DOCS
Run **docs-writer** with the plan, the list of changed files and the ADR list. Update only what the change made wrong or incomplete:
- the requirement status
- the ADR index
- the README and guide
- the architecture doc, where it deviates from the code
- rustdoc (`cargo doc --no-deps` must not warn)
- `docs/learnings.md`, if something non-obvious cost time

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
3. Commit the report. Create an issue for each open minor item worth fixing.
4. Tell the user what was delivered, the branch, the open items and the `Proposed` ADRs. Ask whether to accept the ADRs, and whether to push the branch and open a pull request into `dev` with `Closes #<n>` in its body. Merge it only after a further yes and green CI.

# Agata – project guide for Claude

Agata is a BPMN 2.0 / DMN 1.3 workflow engine written in Rust, with PostgreSQL as its only database and a React UI. It is an alternative to Camunda 7 / Operaton.
Read `docs/02-requirements.md` (requirement IDs), `docs/03-architecture.md` and `docs/adr/` before larger changes.

## Commands

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
scripts/fetch-dmn-tck.sh && cargo test -p agata-feel --test tck -- --ignored  # FEEL conformance (ADR-0038)
cargo deny check                                               # advisories, licenses, bans, sources (ADR-0028)
cargo audit                                                    # lockfile advisories
docker compose -f deploy/docker-compose.yml up -d postgres     # PostgreSQL on :5432 (agata/agata)
cargo run --bin agata                                          # engine on :8080
cd web && npm run dev | npm run build | npm run lint           # UI on :5173
```

On Windows, if `cargo` is not on PATH in Git Bash, use `export PATH="$HOME/.cargo/bin:$PATH"`.

## Invariants (do not break without a new ADR)

- The engine core is pure: no I/O in execution logic; time comes from `Clock`, IDs from `id::new_id()` (ADR-0012).
- One transaction mutates one process instance. Cross-instance effects go through jobs (ADR-0013).
- PostgreSQL only. SQL binds its parameters; `format!` is used only for validated identifiers (ADR-0003).
- Migrations live in `migrations/`, are timestamped and forward-only. Never edit an applied migration (ADR-0017).
- Crate dependencies point one way: `server → engine → {model, feel, dmn, script, store-pg}`. `agata-model` and `agata-feel` do no I/O.
- Portable dependencies only: `rustls`, not OpenSSL (ADR-0018).
- No `unwrap`/`expect` outside tests and startup code.

## Decisions → ADRs

**Every significant decision gets its own ADR** in `docs/adr/` (template `docs/adr/template.md`, index `docs/adr/README.md`; see ADR-0001). Write it in the same change as the code. A decision the owner has not confirmed has status `Proposed`. A changed decision supersedes the old ADR; old ADRs are never deleted.

## Development workflow with subagents (`.claude/agents/`)

Pipelines (shared rules and stages in `.claude/pipeline/stages.md`). Work with up to 3 steps and every `/fix` runs in `solo` mode: the main session does it, and only the review uses fresh agents. Larger or riskier work uses the agents below (ADR-0043). Subagents cannot call each other.

- **`/design <topic|milestone>`**: plan ⇄ challenge → ADRs → approval. No code. Splits milestones into features.
- **`/feature <feature|plan path>`**: plan ⇄ challenge → approval → TDD → review + security → QA → docs → report.
- **`/fix <bug>`**: failing test → minimal fix → review incl. test gaps → targeted QA for risky changes.
- **`/review [target]`**: code-reviewer + security-scanner, findings only.
- **`/release <version>`**: full security scan → full QA incl. E2E → docs + changelog → version bump.

Also: **`/pipeline <issue>`** (picks `/fix`, `/feature` or `/design` for an issue and runs it), **`/autorun [issues]`** (works through small open issues unattended, one pull request each, never merges; ADR-0044), **`/decide <decision>`** (records one decision as an ADR), **`/create-ticket <idea>`** (scope check and devil's advocate before an issue), **`/improve [area]`** (ranked proposals, no code), **`/merge-queue`** (merges ready pull requests into `dev` after your yes).

Which command: new behavior → `/feature`; wrong behavior → `/fix`; an open decision → `/design`; shipping → `/release`.

The agents, by stage:

1. **planner**: writes `docs/plans/<milestone>-<slug>.md` with a TDD test list and ADR drafts.
2. **devils-advocate**: attacks the plan; the planner revises until the verdict is `PROCEED` or `PROCEED WITH CHANGES`.
3. **tdd-developer**: implements step by step, red → green → refactor.
4. **code-reviewer**: reviews the diff (includes the ADR check).
5. **qa-engineer**: requirement coverage, edge cases, integration/E2E runs.
6. **security-scanner**: on changes to auth, parsing, scripting, connectors or the API, and before releases.
7. **docs-writer**: README, guide, requirement status, ADR index, rustdoc.

Specialists on demand: **bpmn-expert** (BPMN/DMN/FEEL semantics, Camunda behavior, conformance fixtures) and **postgres-expert** (migrations, query plans, locking, partitioning).

## Reading and searching (token budget)

- These limits also apply to `cat`, `sed -n` and `git diff` in Bash. A hook (`.claude/hooks/read-guard.mjs`) blocks reads of more than 400 lines at once; if you really need the whole file, pass a `limit` or add `# full-read` to the command. Read a diff per file, and never read the same range twice.
- Files over 200 lines: always read with an explicit offset and limit. Find the symbol first (`grep -n`), read about 30 lines around it, and widen only if what you need is not in range.
- Cap every search: `grep -n PATTERN … | head -50`, or `head_limit: 50` in the Grep tool. Narrow the path or file type before raising the cap.
- 50 lines back means the result is probably cut off. Never conclude "no other uses" from it: narrow the pattern, or list the files with `grep -l`. When every match matters (callers, renames, security checks), work through the complete file list.

## Research

- Check `docs/learnings.md` before researching a tool or library problem. Add an entry when something non-obvious cost time.
- Write down the question before a broad search, a web search or an expert agent. Stop when it is answered.
- While developing, run only the affected tests (`cargo test -p <crate> <filter>`); run the whole workspace once before a commit.

## Conventions

- Git: `feat/…` and `fix/…` branches start from `dev` and return to `dev` by pull request; `main` only receives releases from `dev`. Green CI, squash merges only; `main` and `dev` are protected (ADR-0040, `CONTRIBUTING.md`).
- Tickets: one problem = one GitHub issue = one pull request (`Closes #<n>`), also for work outside the pipelines. Whoever did the work leaves a comment of 1–2 sentences on the issue. Never put details of an unfixed vulnerability there (ADR-0041).
- Docs and code comments are in English. Requirement IDs (e.g. `ENG-9`) are cited in plans, tests and ADRs.
- Commit messages: imperative mood; reference the milestone or requirement IDs where useful.

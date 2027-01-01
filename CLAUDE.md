# CLAUDE.md

Guide for Claude Code in this repository.

## Project

Agata is a BPMN 2.0 / DMN 1.3 workflow engine written in Rust, with PostgreSQL as its only database and a React UI. It is an alternative to Camunda 7 / Operaton: existing Camunda 7 models and external-task workers should keep working.

`docs/02-requirements.md` (requirement IDs) and `docs/03-architecture.md` are the source of truth for scope, data model and roadmap (§12). If an implementation deviates on purpose, change the document in the same pull request.

**Status:** M0 (skeleton), M1a (BPMN parser), M2 (FEEL expressions and the translation of JUEL), M3 (engine core) and M4 (store, jobs and REST API) are done. The engine core runs processes with tasks, parallel paths and async boundaries. The REST API deploys models, starts, reads and cancels process instances, completes user tasks, lets workers do external tasks, and lists definitions, instances, tasks and jobs, all in PostgreSQL. Jobs run async boundaries with retries. The UI has the areas Operate and Tasks. Requests can have idempotency keys, and a crash test kills real nodes. Jobs run by priority. The terminal commands of `agata` deploy, start and query processes on a server. M5 is in progress (`docs/plans/m5-events-and-scopes.md`): timers start processes, let them wait, and set deadlines and reminders on tasks; processes send messages as external tasks and wait for messages.

## Language

Code, identifiers, docs, issues and commit messages are in English. Cite requirement IDs (e.g. `ENG-9`) in plans, tests and ADRs.

## Tech stack

| Area | Choice |
|---|---|
| Engine | Rust (edition 2024), pure core behind `Clock` and `id::new_id()` (ADR-0012) |
| Server | Tokio, axum |
| Data | PostgreSQL only, `sqlx` with embedded migrations (ADR-0003, ADR-0017) |
| Expressions | FEEL, own implementation in `agata-feel` (ADR-0033); JUEL is translated to FEEL (ADR-0039) |
| Dates | `jiff`, never `chrono` (ADR-0035); semantics in ADR-0042 |
| TLS | `rustls`, never OpenSSL (ADR-0018) |
| UI | React, TypeScript, Vite, Tailwind, TanStack Router and Query, bpmn-js |

Settle open stack decisions with the user (`/decide`) instead of silently picking one.

## Structure

```
crates/agata-model     BPMN model and parser (no I/O)
crates/agata-feel      FEEL parser and evaluator (no I/O)
crates/agata-engine    engine library (embeddable)
crates/agata-store-pg  PostgreSQL connection and migrations
crates/agata-server    `agata` binary: REST API, UI hosting
migrations/            SQL schema
web/                   React UI
deploy/                Dockerfile, Docker Compose
docs/                  requirements, architecture, ADRs, plans, learnings
```

`agata-dmn` and `agata-script` are planned.

## Commands

`/pipeline` and `/autorun` use these commands. Do not invent others.

| Purpose | Rust (repository root) | UI (`web/`) |
|---|---|---|
| Start locally | `docker compose -f deploy/docker-compose.yml up -d postgres`, then `cargo run --bin agata` (:8080) | `npm install`, then `npm run dev` (:5173) |
| Scoped tests | `cargo test -p <crate> <filter>` | – |
| All tests | `cargo test --workspace --locked` | `npm test` |
| Database tests (`pg_*.rs`) | `scripts/test-pg.sh` with `AGATA_TEST_DATABASE_URL` set to a database only for tests (CONTRIBUTING.md) | – |
| Format | `cargo fmt --all` (check: `--check`) | – |
| Lint | `cargo clippy --workspace --all-targets --locked -- -D warnings` | `npm run lint` |
| Build | `cargo build --workspace` | `npm run build` |
| API types of the UI, after a change of `docs/openapi.json` | – | `npm run types` |
| Dependencies (ADR-0028) | `cargo deny check && cargo audit` | – |
| FEEL conformance (ADR-0038) | `scripts/fetch-dmn-tck.sh && cargo test -p agata-feel --test tck -- --ignored` | – |

PostgreSQL runs on :5432 (`agata`/`agata`). On Windows, if `cargo` is not on PATH in Git Bash: `export PATH="$HOME/.cargo/bin:$PATH"`.

## Architecture rules (not negotiable without a new ADR)

1. **Pure core:** no I/O in execution logic. Time comes from `Clock`, IDs from `id::new_id()` (ADR-0012).
2. **One transaction mutates one process instance.** Effects on other instances go through jobs (ADR-0013).
3. **PostgreSQL only.** SQL binds its parameters; `format!` is used only for validated identifiers (ADR-0003).
4. **Migrations** live in `migrations/`, are timestamped and forward-only. Never edit an applied one (ADR-0017).
5. **Crate dependencies point one way:** `server → engine → {model, feel, dmn, script, store-pg}`. `agata-model` and `agata-feel` do no I/O.
6. **Portable dependencies only:** `rustls`, not OpenSSL (ADR-0018).
7. **No `unwrap`/`expect`** outside tests and startup code.

## TDD is required

Write the test first: red → green → refactor. While developing, run only the affected tests; run the whole workspace once before the pull request. Unit tests do not prove SQL, locking or migrations: check those against a real PostgreSQL.

## Skills

Work is tracked as GitHub issues. Use these skills instead of editing ad hoc:

| Skill | Purpose |
|---|---|
| `/create-ticket <idea>` | Check an idea (scope, questions, devil's advocate) and file it as an issue |
| `/pipeline <issue>` | Run an issue through Planner/Architect → Developer (TDD) → QA → Reviewer → Documentation, one comment per stage (ADR-0045) |
| `/autorun [issues]` | Work through small open issues unattended with `/pipeline`; stops at 90% of the usage limit (ADR-0044) |
| `/improve [area]` | Find and rank improvements, no code |
| `/decide <decision>` | Record one decision as an ADR |
| `/merge-queue` | Merge ready pull requests into `dev` after the user's yes |

Agents in `.claude/agents/` run only when the user asks for one, or for the review in `/autorun`. Experts: **bpmn-expert** (BPMN, DMN, FEEL, Camunda behavior) and **postgres-expert** (migrations, query plans, locking).

## Git workflow

Details and the release steps are in `CONTRIBUTING.md` (ADR-0040, ADR-0041).

- `main` only receives releases from `dev`. `dev` is the integration branch. Never work on either directly.
- One problem = one issue = one branch from `dev` = one pull request into `dev` (`Closes #<n>`). Branches: `feat/issue-<n>-<slug>`, `fix/issue-<n>-<slug>`, `doc/issue-<n>-<slug>`.
- `/pipeline` and `/autorun` push and open the pull request, but never merge. Only `/merge-queue` merges, after the user's yes: green CI, squash only.
- Every change gets an entry in `CHANGELOG.md` under `## [Unreleased]`.
- Commit messages use the imperative mood.
- The repository is public. Never put secrets, personal data or details of an unfixed vulnerability into issues, comments or pull requests.

## Docs

- `CHANGELOG.md`: every change, mandatory.
- `docs/adr/`: **every significant decision gets its own ADR**, in the same change as the code (`template.md`, index in `README.md`). `Proposed` until the owner confirms it; in `/autorun`, technical details of an accepted ADR are decided during the work and reported (ADR-0044). A changed decision supersedes the old ADR; none is ever deleted.
- `docs/learnings.md`: what cost time and is not obvious. Check it before researching a tool or library problem, and add to it.
- `docs/plans/`: plans and reports of larger work.

## Reading and searching (token budget)

- A hook (`.claude/hooks/read-guard.mjs`) blocks reads of more than 400 lines, also with `cat` and `sed -n`. If you really need the whole file, pass a `limit` or add `# full-read` to the command.
- In files over 200 lines, find the symbol first (`grep -n`) and read about 30 lines around it. Read diffs per file, and never the same range twice.
- Cap searches at 50 lines. 50 lines back means the result is probably cut off, so never conclude "no other uses" from it. When every match matters (callers, renames, security), work through the full list from `grep -l`.
- Write down the question before a broad search, a web search or an expert agent. Stop when it is answered.

## Ways of working

- **Better than Camunda 7, not a copy of it** (P8): keep the behavior that existing models and external-task workers depend on. Everywhere else, choose the better solution and say why.
- Follow the order of the roadmap. Do not pull work from later milestones forward without asking.
- Justify new dependencies briefly.
- Untrusted input (BPMN, DMN, expressions) always has limits, with tests for them.

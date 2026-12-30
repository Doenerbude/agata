# Contributing to Agata

Thank you for your interest in Agata.

## New here?

1. **Find an issue** or open one. Issues labeled [`good first issue`](https://github.com/Doenerbude/agata/labels/good%20first%20issue) are a good start.
2. **Comment on it and wait for an answer** before you write code. Someone may already be working on it, even if nobody is assigned.
3. **Fork** the repository, branch from `dev` and follow the steps in [Git workflow](#git-workflow). Your pull request goes into `dev`.

A pull request needs:

- one issue it solves, with `Closes #<n>` in the description
- tests that fail without the change. We write the test first
- an entry in `CHANGELOG.md`
- green checks. For your first pull request, a maintainer has to start them
- an ADR with the status `Proposed` if it changes a significant decision. Do not rewrite an accepted one (see [docs/adr](docs/adr/README.md))

Small corrections, such as typos, need no issue.

**AI tools** are welcome; we use them too. You are responsible for the result: run the checks yourself, read every line, and be able to explain the change. Pull requests that nobody has run may be closed without a review.

**Vulnerabilities** do not belong into an issue or a pull request. See [SECURITY.md](SECURITY.md).

**License:** Agata is licensed under the [AGPL 3.0](LICENSE.md) (`AGPL-3.0-only`), with the additional permission in the [README](README.md#license). By contributing, you agree that your contribution is under the same terms, and you confirm that you have the right to submit it.

## Git workflow

| Branch | Purpose | Changes through |
|---|---|---|
| `main` | released state, protected | release pull requests with the content of `dev` only |
| `dev` | integration, default branch, protected | pull requests from short-lived branches |
| `feat/…`, `fix/…`, … | one change each, deleted after the merge | direct commits |

### A change: `feat/…` or `fix/…` → `dev`

One problem = one issue = one pull request. Create the issue first, unless it exists. Another problem you find on the way gets its own issue. A release is the exception: one issue, two pull requests.

1. **Branch** from an up-to-date `dev`: `git fetch && git switch -c feat/issue-<n>-<slug> --no-track origin/dev`.

   | Prefix | Use |
   |---|---|
   | `feat/` | new behavior |
   | `fix/` | bugs and small changes |
   | `doc/` | documentation, decisions and ADRs, no production code |
   | `chore/` | tooling, CI, dependencies |
   | `release/` | release preparation |

2. **Commit** in small, green steps. Use the imperative mood, and cite requirement IDs or ADRs where useful. Add an entry to `CHANGELOG.md` under `## [Unreleased]`.
3. **Check locally** before pushing:

   ```sh
   cargo fmt --all --check
   cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo test --workspace --locked
   scripts/test-pg.sh                       # if SQL, migrations or locking changed, see below
   cargo deny check && cargo audit          # if dependencies changed
   cd web && npm run lint && npm test && npm run build  # if web/ changed
   ```

   The server embeds the UI of `web/dist` when it is built (ADR-0008). To try it, run `npm ci && npm run build` in `web/` before `cargo build`. Rust builds and tests need neither Node.js nor the UI. In development, `npm run dev` is faster; the policy of the server (`Content-Security-Policy`) does not apply there, so try changes to styles and libraries also with the built UI.

4. **Open a pull request**: `git push -u origin HEAD && gh pr create --base dev`, with `Closes #<n>` in the body. GitHub then closes the issue on merge.
5. **Merge** when CI is green: `gh pr merge --squash --delete-branch`. Only squash merges are allowed: one pull request becomes one commit, so its title must describe the whole change.

**Tests with PostgreSQL** are in files `pg_*.rs` and marked `#[ignore]`, so `cargo test` needs no database. `scripts/test-pg.sh` runs them in the database that `AGATA_TEST_DATABASE_URL` names. There is no default, and the name of the database must contain the word `test`. Use a database that is only for tests: each test creates a schema of its own and drops it, and one test changes defaults of the database (`ALTER DATABASE … SET`). It resets them at the end but does not restore them, so values of your own are lost. CI uses PostgreSQL 15 and 17.

```sh
docker compose -f deploy/docker-compose.yml up -d --wait postgres
docker compose -f deploy/docker-compose.yml exec postgres createdb -U agata agata_test   # once
export AGATA_TEST_DATABASE_URL=postgres://agata:agata@localhost:5432/agata_test
scripts/test-pg.sh             # all of them
scripts/test-pg.sh migration   # only tests with this in their name
```

**Crash test:** `crates/agata-server/tests/pg_crash.rs` kills and freezes real servers at random moments, with 20 seconds of load. `AGATA_CRASH_SECONDS=600` makes it longer, and `AGATA_CRASH_SEED` repeats the random numbers that a run has printed. The plan is then the same, but not the step at which each server is hit.

**New migrations** are newer than every migration that is already in `dev` and in the last release. If another branch was merged first, give your migration a new timestamp before the merge. Otherwise a node of the version before cannot start next to a newer one ([ADR-0017](docs/adr/0017-dedicated-schema-auto-migrations.md)).

**Comparison with Camunda 7:** `scripts/compare-camunda.sh` runs the cases in `crates/agata-server/tests/compare/cases.rs` in both engines, see [the migration guide](docs/migration-from-camunda-7.md#how-the-list-is-checked). It is not part of CI. A deliberate difference needs an entry in `expected.rs` and a section in the guide. A failure that a case is about needs an entry in `MEANT` there, and a start that only one engine refuses needs a `PINS` entry with what the other one does. Without Camunda 7, this runs all cases in Agata and shows the results:

```sh
AGATA_COMPARE_SHOW=1 cargo test -p agata-server --test compare_camunda -- --ignored --nocapture agata_alone
```

If `dev` moved in the meantime, run `git fetch && git merge origin/dev` on your branch and push again.

### A release: `dev` → `main`

1. Prepare it on `release/<version>`: security scan, all tests including PostgreSQL, move the `Unreleased` entries in `CHANGELOG.md` to the version, set the version in `Cargo.toml` and `web/package.json`. Merge that into `dev` like any other change.
2. Create a branch from `main` that has exactly the content of `dev`, and open the pull request:

   ```sh
   git fetch && git switch -c release/<version>-main --no-track origin/main
   git read-tree -u --reset origin/dev
   git commit -m "release: v<version>"
   git diff --exit-code origin/dev HEAD   # must print nothing
   git push -u origin HEAD && gh pr create --base main --title "release: v<version>"
   ```

3. Merge when CI is green: `gh pr merge --squash --delete-branch`.
4. Tag `v<version>` on the new commit in `main`.

Do not open a pull request from `dev` itself. A squash leaves no shared history between `dev` and `main`, so later releases would run into conflicts.

Urgent fixes take the same path: `fix/…` → `dev` → `main`. Nothing else is merged into `main`, so `main` never has to be merged back into `dev`.

**ADR numbers:** if two branches use the same number, the one merged later renumbers its ADR.

## Branch rules for `main` and `dev`

- Changes only through pull requests, for administrators too. No approval is required, but review threads must be resolved.
- These checks must pass: `Rust (ubuntu-latest)`, `Rust (windows-latest)`, `PostgreSQL`, `Supply chain`, `Web`. The branch must be up to date with its target.
- Squash merges only.
- No force pushes and no deletion.
- GitHub cannot restrict the source branch of a pull request. That `main` only receives the content of `dev` is a convention.

The rules are defined in `.github/rulesets/main.json` and `.github/rulesets/dev.json`. GitHub does not read these files by itself. After changing one, an administrator applies it:

```sh
branch=main  # or dev
id=$(gh api repos/{owner}/{repo}/rulesets --jq ".[] | select(.name == \"$branch\") | .id")
gh api -X PUT "repos/{owner}/{repo}/rulesets/$id" --input ".github/rulesets/$branch.json"
```

If a CI job is renamed, update both rulesets too. Otherwise pull requests wait forever for the old name.

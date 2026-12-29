# ADR-0030: GitHub Actions as the CI gate

- **Status:** Accepted. Note 2026-12-23, confirmed by the project owner with the M4 plan: the job `Rust (ubuntu-latest)` also runs the tests with PostgreSQL 15 and 17 (`scripts/test-pg.sh`). Note 2026-12-29 (#168, decided during the implementation): these tests have jobs of their own, for each version one with the engine and one with everything else, because they took 15 of 19 minutes. The job `PostgreSQL` fails if one of them does
- **Date:** 2026-12-21
- **Source:** Repository published on GitHub by the project owner; NFR-7, ADR-0018, ADR-0028

## Context

NFR-7 requires `cargo audit` and `cargo deny` in CI, and ADR-0018 asks for multi-platform CI. Until now, all checks ran only when someone started them.

## Decision

Agata uses GitHub Actions (`.github/workflows/ci.yml`) on pushes to `main`, on pull requests and weekly:

- **Rust** on Linux and Windows: format, clippy with `-D warnings`, tests, all with the locked dependencies.
- **Supply chain:** `cargo deny check` and `cargo audit`. The weekly run finds new advisories without a code change.
- **Web:** `npm ci`, lint, build.
- Third-party actions are pinned by commit SHA. The token is read-only.

## Consequences

- Every pull request gets the same checks as a local run.
- Rust uses the current stable toolchain, so a new clippy release can fail CI without a code change.
- Pinned actions get their updates from Dependabot (#174). The PostgreSQL images in `ci.yml` still need manual ones.
- Follow-up: macOS and ARM builds, a check of the declared `rust-version`, and a PostgreSQL service once store tests need one (M4). Branch rules: ADR-0040.

## Alternatives considered

- **Local checks only:** easy to forget, and they cover one platform.
- **Full platform matrix now:** slower, with little benefit before there are release binaries.

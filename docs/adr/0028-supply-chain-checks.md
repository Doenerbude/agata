# ADR-0028: Supply-chain checks with cargo-audit and cargo-deny

- **Status:** Accepted. Note 2026-12-23, confirmed by the project owner with the M4 plan: there are no exceptions any more. With `sqlx` 0.9, `rsa` (RUSTSEC-2023-0071) is gone from the lock file; `libsqlite3-sys` (RUSTSEC-2026-0459) is still in it and still not built, but in a version without the advisory; the one for `chrono` went with ADR-0035. Note 2026-12-29 (#174), confirmed by the project owner: Dependabot reports known vulnerabilities, also in npm packages, and opens pull requests for them and once a month for new versions (`.github/dependabot.yml`). It adds to the checks above and replaces none; its pull requests are reviewed like all others
- **Date:** 2026-12-21
- **Source:** Project owner, 2026-12-21 (install the tools); the M1a security review found that they were missing

## Context

NFR-7 requires dependency vulnerability checks, and ADR-0009 requires licenses compatible with Apache-2.0. Until now, advisories were only checked by hand. The first run found:
- two advisories in crates that sit in `Cargo.lock` but are never built (`rsa` and `libsqlite3-sys`, both optional sqlx drivers);
- one "unmaintained" notice for chrono;
- one license that was not on the allow-list (CDLA-Permissive-2.0, the CA data in webpki-roots).

## Decision

- **`cargo deny check`** (`deny.toml`) is the main gate. It checks the real dependency graph: advisories, licenses (an explicit permissive allow-list), bans (no wildcard versions; duplicate versions only warn) and sources (crates.io only). The workspace crates are `publish = false`, so internal path dependencies are allowed.
- **`cargo audit`** (`.cargo/audit.toml`) is a second check on the whole lockfile.
- **Every exception** has a written reason in the configuration file and is re-checked on every `/release`. Current exceptions:
  - RUSTSEC-2023-0071 and RUSTSEC-2026-0459: these crates are not built for any target. Re-check when sqlx is upgraded.
  - RUSTSEC-2026-0543 (chrono unmaintained): not a vulnerability. Replacing chrono with `time` or `jiff` is a separate `/design` decision.
- `/release` and the security-scanner run both tools. CI will run them once it exists.

## Consequences

- Vulnerable or wrongly licensed dependencies fail the gate before a release.
- The exceptions are visible and reviewed, not silently ignored.
- Adding a new license needs an edit to `deny.toml`, which makes the change visible in review.

## Alternatives considered

- **Only `cargo audit`:** has no license or source checks, and reports lockfile-only crates.
- **Dependabot/Renovate only:** reacts to new advisories after the fact; it is not a gate before a release.

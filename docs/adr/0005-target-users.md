# ADR-0005: Target users: migrating Camunda 7 users and new projects

- **Status:** Accepted
- **Date:** 2026-12-21
- **Source:** User decision D2, 2026-12-21

## Context

Camunda 7 CE reached end of life, so many teams must move. At the same time, Agata's design (Rust, PostgreSQL, modern UI) appeals to new projects.

## Decision

Agata serves both groups as first-class users. Migration features (namespace mapping, JUEL→FEEL, `/engine-rest`, `agata migrate check`) and a clean native API (`/api/v1`, SDKs) are both on the MVP path.

## Consequences

- The two API surfaces must both be maintained.
- Prioritization weighs migration blockers as heavily as new-user developer experience.

## Alternatives considered

Migration-first (would bias the design toward Camunda's quirks). Greenfield-only (gives up the largest group of potential users).

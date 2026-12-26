# ADR-0009: Apache 2.0 license

- **Status:** Superseded by ADR-0071
- **Date:** 2026-12-21
- **Source:** User decision D6, 2026-12-21

## Context

Operaton is Apache 2.0. Many enterprises reject copyleft licenses for infrastructure. Agata wants broad adoption (P7).

## Decision

All Agata code is licensed under Apache-2.0. Dependencies must be compatible; this is checked with `cargo deny` and `npm audit`/license checks.

## Consequences

- Permissive use, including commercial use.
- No protection against proprietary forks. This is accepted.

## Alternatives considered

AGPL or BSL (they protect against hosted competitors, but hurt adoption).

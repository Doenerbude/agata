# ADR-0012: Pure execution core with a transactional shell

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Architecture §3.1

## Context

Execution semantics are the hardest part of the engine and must be thoroughly testable. The library and server modes must behave identically.

## Decision

The engine core is a deterministic function `execute(state, command, ctx) -> (state, effects)` with no I/O. A runtime shell loads the instance, calls the core, and applies the new state and effects in one PostgreSQL transaction. Time and IDs are injected (`Clock`, ID generator).

## Consequences

- Semantics are testable without a database, deterministically.
- Commands can be replayed for debugging.
- Effects need an explicit representation, which is more upfront design than direct DB writes.

## Alternatives considered

Direct DB access from activity behaviors (as in Camunda 7; harder to test). Event sourcing (strong audit trail, but complex queries and snapshots).

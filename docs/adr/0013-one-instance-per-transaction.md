# ADR-0013: One transaction mutates one process instance

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Architecture §3.2

## Context

Concurrent commands on related instances (parent/child, signal fan-out) can deadlock or create long lock chains.

## Decision

Every command locks exactly one `process_instance` row (`FOR UPDATE`) and mutates only that instance. Effects on other instances (call activity start/completion, signal delivery) are written as jobs in the same transaction and executed separately. API paths without a lock use optimistic locking on `revision` and return HTTP 409 on conflict.

## Consequences

- No deadlocks between instances; small lock scopes; good parallelism.
- Cross-instance effects are asynchronous, so a call activity's parent continues slightly after the child completes.

## Alternatives considered

Locking whole instance trees (simpler semantics, but contention and deadlock risk).

# ADR-0014: Job acquisition with SKIP LOCKED and LISTEN/NOTIFY

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Architecture §4, requirements JOB-2, JOB-3

## Context

Camunda's job executor polls with backoff. That adds latency and database load, and it uses optimistic locking that fails under contention.

## Decision

Jobs are acquired with `UPDATE … WHERE id IN (SELECT … FOR UPDATE SKIP LOCKED LIMIT n)` and a lease (`lock_owner`, `lock_expires_at`). Nodes are woken via `pg_notify('agata_job')` when a job is due now, with a timer for the next due job and a polling fallback (max 5 s). Expired leases are taken over by other nodes, which gives at-least-once delivery; handlers must be idempotent.

## Consequences

- Latency in milliseconds, no lock contention, and automatic failover.
- NOTIFY is not durable, which is why the polling fallback is needed.

## Alternatives considered

Pure polling (latency, load). An external queue such as Kafka or RabbitMQ (extra infrastructure; contradicts ADR-0003).

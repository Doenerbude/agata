# ADR-0015: History tables partitioned by removal time

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Architecture §7, requirement HIS-4

## Context

History cleanup in Camunda deletes rows in large batches, which causes load spikes and table bloat. Retention is a constant operational pain.

## Decision

History tables are range-partitioned by `removal_time`, one partition per month. Rows of running instances have `removal_time = NULL` and sit in a DEFAULT partition that has a `CHECK (removal_time IS NULL)` constraint, so attaching new partitions needs no scan. When a root instance ends, a job sets `removal_time` on all rows of its tree, which moves them into the monthly partition. Retention means dropping old partitions. Verified on PostgreSQL 17.

## Consequences

- Retention is nearly free, with no DELETE storms or bloat.
- Each finished instance has its rows moved once.
- History tables cannot have a primary key (the partition key is nullable); they rely on engine-generated UUIDv7 and plain indexes.

## Alternatives considered

DELETE-based cleanup (Camunda's approach). Partitioning by start time (long-running instances block partition drops).

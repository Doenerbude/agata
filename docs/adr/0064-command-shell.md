# ADR-0064: A command runs in one transaction and never waits for a lock

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); ENG-1, JOB-7, NFR-3, NFR-15; refines ADR-0012 and ADR-0013; ADR-0059

## Context

ADR-0013 locks the instance for each command. A command can take seconds in the worst case (ADR-0059). Requests that wait for a lock hold a connection, so a single busy instance could use up the pool.

## Decision

1. One transaction locks the instance, loads it, runs the core, writes the changes and commits.
2. The lock is taken with `FOR UPDATE NOWAIT`. If it is taken, the command gives back its connection and tries again after a short random pause, for up to 5 s; then the client gets `503 instance-busy`. A job is put back without counting an attempt.
3. The core runs on a blocking thread. The number of commands at the same time is limited (12 of 20 connections, of these 8 for jobs). The rest of the pool serves reads and fetching.
4. Order of locks: the instance, then its tasks and jobs. Nothing that holds a task or job waits for an instance.
5. Only errors that surely changed nothing are repeated: a taken lock, serialization errors and deadlocks. If the result of `COMMIT` is unknown, the client is told so.
6. A client that hangs up does not stop its command. Time limits of the database end the transaction of a node that has disappeared.
7. Only the engine creates IDs of instances.

## Consequences

- Slow commands and busy instances do not block other instances as long as slots are free.
- Waiting is not fair: with many requests for one instance, one can fail although others that came later succeed.
- Every command loads the whole instance, which ADR-0065 limits.

## Alternatives considered

- **Wait in the database (`FOR UPDATE`):** fair and simple, but every waiting request holds a connection.
- **Compute without a lock and check `revision` when writing:** no long transaction, but parallel paths of one instance would often compute for nothing, and long commands might never win.
- **One worker per instance in memory:** needs a cluster that knows which node owns an instance, against NFR-2.

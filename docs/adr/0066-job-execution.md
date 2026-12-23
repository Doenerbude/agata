# ADR-0066: Jobs: clock, attempts and waking up

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); JOB-1 to JOB-7, ENG-10; refines ADR-0014. Checked against the source of Camunda 7.24.0

## Context

ADR-0014 fixes how jobs are acquired. Open are the clock, the meaning of an expired lease, the retry cycle, what happens after the last attempt, and when `NOTIFY` is sent. PostgreSQL lets transactions with a `NOTIFY` commit only one after the other, across the whole server.

## Decision

1. **Clock:** due times and leases are set and compared with the clock of the database. The time of steps comes from `Clock` (ADR-0012).
2. **Once:** the job is deleted in the transaction of its command, after checking that this node still holds it. A repeated delivery has no effect.
3. **Attempts:** a failed command, a panic and an **expired lease** each take one attempt. A locked instance, a definition that is too new and a shutdown take none.
4. **Retry cycle:** `R<n>/<duration>` means `n` attempts, and `<d1>,<d2>` means one attempt more than durations, as in Camunda 7 (`ParseUtil`, `DefaultJobRetryCmd`). It is evaluated when the job is created. If it is `null`, the default applies; a mistake is an error (ADR-0061). A pause is at least 1 s.
5. **Default:** `PT10S,PT1M`, so 3 attempts. It is configurable in the same format.
6. **After the last attempt** the job stays, with `retries = 0` and its error, and can be started again by setting its retries. It becomes an incident in M6.
7. **`NOTIFY` is sent after the commit**, by one task per node that bundles what is new. The payload has the name of the schema, because channels belong to the whole database, and for external tasks a short hash of the topic. The 5 s poll of ADR-0014 finds what is lost if a node dies in between.
8. A node acquires only as many jobs as it can start at once, and only kinds that it knows.

## Consequences

- Clocks of nodes that differ do not lead to jobs that run twice or late.
- A job that crashes its node stops after its last attempt instead of taking down one node after another.
- After a crash, a job can be up to 5 s late, plus the lease if it was running.
- `exclusive="false"` has no effect: ADR-0013 runs all commands of an instance one after another.
- Architecture §4 and §5 change: they send `NOTIFY` with the insert.

## Alternatives considered

- **`NOTIFY` inside the transaction:** nothing can be lost. But in a small measurement, the database committed 30 to 50 % fewer transactions (plan, section 6), and it would limit all nodes together.
- **Only polling:** simple, but slow or expensive.
- **Retry without a pause, as Camunda 7 does by default:** a short outage uses up all attempts.
- **Evaluate the cycle after the failure, as Camunda 7 does:** it would have to load the instance again just after a command on it has failed, and hides mistakes until then.

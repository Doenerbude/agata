# ADR-0066: Jobs: attempts, lost leases and waking up

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); JOB-1 to JOB-7, ENG-10; refines ADR-0014. Checked against the source of Camunda 7.24.0

## Context

ADR-0014 fixes how jobs are acquired. Open are the clock, the meaning of an expired lease, the retry cycle, what happens after the last attempt, and when `NOTIFY` is sent. If a node dies, it loses the leases of all its jobs, although at most one of them is to blame. PostgreSQL lets transactions with a `NOTIFY` commit only one after the other, across the whole server.

## Decision

1. **Clock:** due times and leases are set and compared with the clock of the database. The time of steps comes from `Clock` (ADR-0012).
2. **Once:** the job is deleted in the transaction of its command, after a check with a row lock that this node still holds the same lease (ADR-0064). The transaction after a failure makes the same check.
3. **Attempts** (`retries`): a failed command and a panic each take one. A lost lease, a busy instance, a definition that is too new, a shutdown and a database outage take none.
4. **Lost leases** (`lost_leases`) are counted by the statement that acquires a job with an expired lease. Such a job is suspect and runs alone: at its next poll, the node lets its running jobs finish, then runs this one without others. If it loses its lease three times that way, the same statement sets `retries = 0` with the error `lease-lost` and does not hand it out. A normal failure sets `lost_leases` back to 0.
5. **Retry cycle:** `R<n>/<duration>` means `n` attempts, and `<d1>,<d2>` means one attempt more than durations, as in Camunda 7 (`ParseUtil.parseRetryIntervals`, `DefaultJobRetryCmd`). It is evaluated when the job is created. If it is `null`, the default applies; a mistake is an error (ADR-0061). A pause is at least 1 s. The default is `PT10S,PT1M` and can be configured.
6. **After the last attempt** the job stays, with `retries = 0` and its error, and can be started again by setting its retries. It becomes an incident in M6.
7. **One instance at a time:** a node acquires only as many jobs as it has free slots, only kinds and formats that it knows, and none of instances that it is working on. Acquired jobs of one instance run one after another; one with less than 30 s left of its lease is put back. If another node has the instance, the job is put back for 50 to 250 ms.
8. **`NOTIFY` is sent after the commit**, by one task per node that bundles what is new. The payload has the name of the schema, because channels belong to the whole database, and for external tasks a short hash of the topic. The 5 s poll of ADR-0014 finds what is lost, and a node polls at once after `LISTEN` has reconnected.

   **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24):** all nodes use the channel `agata`. The payload is a JSON object with `schema`, `node` and `topics`; nodes ignore fields that they do not know, so jobs can add theirs. The hash of a topic is FNV-1a with 64 bits and must stay the same. A node compares the names of its own topics. For a hash from another node, it wakes one request for each name with this hash, so two topics with the same one cost at most a fetch without a result. A command wakes one request for each topic, however many tasks it has created; whoever has got one of them has the node look for the next. A node that has heard nothing for 60 s asks whether its connection still works, and otherwise listens again and looks for all tasks.

**Notes (2026-12-25, #116; decided during the implementation, reported to the owner on 2026-12-25):**

- **To 2 and 3, what takes an attempt:** an error of the process, an instance that has become too large, damaged rows, a panic, and a statement that PostgreSQL has ended because it took too long. A lost connection, a deadlock, a full queue and a commit without an answer take none: the job comes back after 1 to 3 s. If the commit has worked after all, the job is gone and nothing else happens.
- **To 3, a job that no node can run** (its definition is too new, too large for this node, or has an expression that this version does not know): it pauses for up to 1 min, longer each time, and keeps the reason as its error. After a day without a node that can run it, it stops with `retries = 0`.
- **To 4, who counts a lost lease:** a statement of its own at each poll and at the start of a node, not the one that acquires. So acquiring reads only jobs that are free, through an index for them, and never reads leased, failed or future jobs again and again. A second index has the suspects, a third one the leases.
- **To 4, running alone:** between two suspects, the node takes one round of other jobs, so many suspects do not stop the rest.
- **To 5, limits of a cycle:** a text of at most 1,024 bytes, 1 to 10,000 attempts, and pauses from 1 s to 365 days. Months and years count from a fixed date. A repetition without a number (`R/PT5M`) and dates are mistakes. The cycle is stored with the job as it was evaluated. A mistake in a cycle that is no expression is found at the deployment and by `agata check`; without an async boundary it has no effect and is only a warning.
- **To 6:** the error has a stable code and a text of at most 1 KiB, without values of variables. Setting the retries (0 to 10,000) also makes the job due at once, and keeps the last error until the next attempt.
- **To 7, no local queue:** a node leases a job only when it can start it at once, and at most one of each instance. So no lease gets old while a job waits, and the rule with 30 s is not needed. If a local command has the instance, the job waits for one turn there; if another node has it, it goes back.
- **To 7, fairness:** a round takes one job of each process definition in turns. A window that moves on looks at 200 jobs at a time, so many jobs of one instance do not hide those behind them.
- **To 8:** a node wakes itself for its own jobs. It tells the others, with `"jobs": true` in the message, only if it has left some, because it is full or runs none itself.

## Consequences

- A job that kills its node is stopped after at most four losses: the first one next to others, three alone. The other jobs keep all their attempts.
- While a suspect job runs, its node runs no other jobs. After an outage, this slows down the few jobs that were running.
- Three outages in a row that hit the same job stop it, too. It can be started again.
- Clocks of nodes that differ do not lead to jobs that run twice or late.
- `exclusive="false"` has no effect: ADR-0013 runs all commands of an instance one after another.
- Architecture §4 and §5 change: they send `NOTIFY` with the insert.

## Alternatives considered

- **A lost lease takes an attempt:** simpler, but one bad job uses up the attempts of its neighbors.
- **Never stop a job that loses its lease:** it would take down one node after another, forever.
- **`NOTIFY` inside the transaction:** nothing can be lost, but it cost 30 to 50 % of the commits in a small measurement (plan, section 6), and it would limit all nodes together.
- **Retry without a pause, as Camunda 7 does by default:** a short problem uses up all attempts.
- **Evaluate the cycle after the failure, as Camunda 7 does:** it would have to load the instance again just after a command on it has failed, and hides mistakes until then.

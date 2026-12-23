# ADR-0067: External tasks follow the lock rules of Camunda 7

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); EXT-1 to EXT-4, ADR-0004, ADR-0010. Checked against the source of Camunda 7.24.0

## Context

Workers of Camunda 7 should keep working, through `/engine-rest` from M7 on. The native API comes first, and both use the same service. So its rules have to fit both.

## Decision

1. **ID:** an external task has the ID of its element instance. The same holds for user tasks.
2. **Fetch and lock** takes tasks that are not locked, or whose lock has expired, and that have retries left (`ExternalTask.xml`). Order: priority, then age. Each topic has its own lock duration. The clock is that of the database.
3. **Complete and failure** need the worker ID that holds the lock. An expired lock is accepted until another worker has fetched the task (`HandleExternalTaskCmd`). The row is locked while this is checked (ADR-0064).
4. **Extend lock** also needs a lock that has not expired (`ExtendLockOnExternalTaskCmd`). **Unlock** needs no worker ID (`UnlockExternalTaskCmd`).
5. **Failure** sets the number of retries that the worker sends, and the task can be fetched again after the time it sends. At 0 it waits until somebody sets its retries; an incident comes with M6. An expired lock does not change the retries.
6. **Long polling** holds no connection of the database while it waits, for up to 60 s. Only one waiting request per node wakes up for a topic, and wakes the next one if its fetch left tasks. If too many requests wait, further ones get `503` with `Retry-After`, so that they do not come back at once.
7. **Local variables** of a worker are accepted when it completes a task, and only conditions and outputs of the task see them (ADR-0058).
8. An answer is limited in size. What does not fit is not locked.

## Consequences

- A task can be worked on twice if a worker takes longer than its lock, so workers must be able to handle a repeated task. Its result counts once.
- `/engine-rest` can return the same ID as task and activity instance.
- Two programs with the same worker ID cannot be told apart, as in Camunda 7.
- BPMN errors (M5) and variables sent with a failure need commands of the core and are not part of this.

## Alternatives considered

- **Refuse a result after the lock has expired:** stricter, but throws away finished work, and existing workers do not expect it.
- **A secret token per lock:** tells apart programs with one worker ID, but Camunda 7 clients do not send it.
- **An ID of its own for each task:** one more ID to map, for no use.

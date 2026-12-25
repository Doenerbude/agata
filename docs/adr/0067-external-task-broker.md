# ADR-0067: External tasks follow the lock rules of Camunda 7

- **Status:** Accepted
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

   **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24):** as in Camunda 7, the task keeps the ID of its worker after a failure. So the same worker can repeat the request, and also give a task with 0 retries new ones. The number of retries is required, and must not be negative.

   **Note (2026-12-25, #117; decided during the implementation, reported to the owner on 2026-12-25):** `PUT /external-tasks/{id}/retries` sets the retries without a worker ID, from 0 to 10,000 as for jobs. As in Camunda 7, a lock stays, because the worker may still be working. A pause after a failure is the same as a lock, so it stays, too; `unlock` ends both. If retries are left and no lock or pause goes on, a waiting request looks for the task at once.
6. **Long polling** holds no connection of the database while it waits, for up to 60 s. Only one waiting request per node wakes up for a topic, and wakes the next one if its fetch left tasks. If too many requests wait, further ones get `503` with `Retry-After`, so that they do not come back at once.

   **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24):** the server speaks HTTP/1.1, so a waiting request takes a connection. At most 256 wait on a node and 128 for one client, half of the connections, so that completing, `Cancel` and health checks always have some. Whoever finds a task at once is served without a place. A waiting request holds no memory for requests or answers and no place for fetching. When a node shuts down, all of them end at once with `503 shutting-down`.

   **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24):** a node also looks for tasks when a fetch may have left some: if it has found as many as it wanted or more than fit, if it has failed, or if its client was gone. Only the node of that fetch looks: a request on another node that has skipped these tasks meanwhile gets them with the next regular look of its node, after up to 5 s. One query looks for all waiting requests together. Waiting ends with one time for the whole request: after `waitTimeout`, no new look for tasks begins, and the last one can take up to 10 s more, or 20 s if the database does not answer the commit.

   **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24):** if a client is gone before its fetch has committed, everything is rolled back. After that, the locks stay until they expire, as in Camunda 7: the server cannot know whether the worker has read the answer.
7. **Local variables** of a worker are accepted when it completes a task, and only conditions and outputs of the task see them (ADR-0058).
8. An answer is limited in size. What does not fit is not locked.

   **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24):** room for the answer is found before tasks are locked, and the variables are read and written as JSON in the same transaction. So an error, or no room, leaves no task locked. The first task always comes, if need be without values that are too large (`omitted`).

9. **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24), locks:** fetching, failure, extending and unlocking lock only rows of tasks, with `SKIP LOCKED`, and wait for none while they hold one. Commands lock more: completing takes the instance and then the task (ADR-0064), without waiting for the task either, and every command that ends tasks, such as `Cancel`, has the instance first and then waits for their rows. Whoever holds such a row waits for no other one, so there is no deadlock, and a worker can extend its lock while another command works on the instance. A row that is locked at that moment is tried again for up to 10 s.

10. **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24), order of expired locks:** there is one index for tasks without a lock and one for locks with their end, so a fetch does not read tasks that are locked or paused. Of the expired ones, it reads the 1,000 of each topic that expired first, or more if it needs more. The order by priority and age holds among those and all tasks without a lock. Only if more than 1,000 locks or pauses of a topic have expired and not been fetched yet, a more important one among the others waits until those before it are fetched, also while newer tasks without a lock are handed out.

11. **Note (2026-12-24, #115; decided during the implementation, reported to the owner on 2026-12-24), tasks without a lock:** a failure without a pause ends the lock at once, so `lockExpiresAt` is `null` then, but the task keeps its worker (point 5). Unlocking a task that has neither a lock nor a worker changes nothing. The time of a lock counts from the choice of the task, before its variables are read.

## Consequences

- A task can be worked on twice if a worker takes longer than its lock, so workers must be able to handle a repeated task. Its result counts once.
- `/engine-rest` can return the same ID as task and activity instance.
- Two programs with the same worker ID cannot be told apart, as in Camunda 7.
- BPMN errors (M5) and variables sent with a failure need commands of the core and are not part of this.

## Alternatives considered

- **Refuse a result after the lock has expired:** stricter, but throws away finished work, and existing workers do not expect it.
- **A secret token per lock:** tells apart programs with one worker ID, but Camunda 7 clients do not send it.
- **An ID of its own for each task:** one more ID to map, for no use.

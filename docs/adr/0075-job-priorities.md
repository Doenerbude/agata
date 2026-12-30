# ADR-0075: Jobs run in the order of their priority

- **Status:** Accepted
- **Date:** 2026-12-30
- **Source:** Issue #121; JOB-6; decided by the project owner on 2026-12-30. Changes ADR-0024 point 4 for `jobPriority` and extends ADR-0066 (notes "To 7"). The rules for expressions are those of ADR-0061 and ADR-0062

## Context

In Camunda 7, `camunda:jobPriority` on an activity or a process gives its jobs a priority. The job executor observes it only with the setting `jobExecutorAcquireByPriority`, and then low priorities can starve. Agata has ignored the attribute with a warning, and its nodes let the process definitions take turns (ADR-0066).

An index on priority and due time does not solve this alone. Jobs of the future, such as those that pause after a failure, would be in front of all due jobs of a lower priority.

## Decision

1. **`camunda:jobPriority`** on flow nodes and on the process is executed and no longer gives `ignored-extension`. A higher number runs first, across all process definitions.
2. **Among jobs of equal priority**, the definitions take turns as before (ADR-0066), and then the job that has been due longest comes first.
3. **About every tenth job** that a node takes is the one that has waited longest, whatever its priority. So low priorities never starve.
4. **It is always on.** There is no setting.
5. **Expressions** follow ADR-0061 and ADR-0062. The priority of the element comes before that of the process. If it is `null`, that of the process applies, and if that is `null` too, 0. An unknown variable, a failed calculation or a value that is no whole number from -2147483648 to 2147483647 is an error that names the element.

**Technical details** (decided during the implementation, reported to the owner on 2026-12-30):

- **When it is evaluated:** once, when the job is created, before and after the element. It sees the variables of the process instance, not the inputs of the element, like the retry cycle. It counts for the limits of the command (ADR-0059). A mistake ends the command that would create the job. As for `taskPriority`, a literal that is no number is found then and not at the deployment. The history names the fields `job_priority` and `process_job_priority`.
- **Definitions** with a job priority have format 4 (ADR-0063), also without an async boundary: a node of an earlier version would run their jobs without it. Such a node leaves them alone. Definitions that are stored already keep priority 0 until they are deployed again.
- **Reading:** the new index `job_priority` begins with the priority. A look goes from one priority to the next and reads the due jobs of each until it has 200, so it passes over jobs of the future by index. It reads two such windows, and each goes through at most 100 priorities.
- **Where a look begins:** the first window begins with the first job. It moves on only when none of its jobs can run, for example because they belong to a busy instance, or because the priorities have only jobs of the future. So lower priorities do not overtake jobs that a look had no place for. The second window comes behind the first one. Among more jobs of the same priority, it goes further with each look, to find other definitions for their turns. When the first window has moved on, every other look uses the second one for what is in front of it, so new jobs there are found after some looks. The windows of the oldest jobs work in the same way, without the turns.
- **At the end:** when no job behind the first window can run, the next look begins with the first job. If a job can have appeared behind the back of a look meanwhile (the node has heard of new jobs, one has become due, or an instance is free again), the node goes through all of them once more, and otherwise it waits.
- **If no window has a job that can run,** the same look reads the oldest jobs, too, and fills the free places from them. It takes them by priority, but only among those that it has read. So behind many priorities of the future, a low priority can come before a higher one. If fewer than 200 jobs are due, it has read all of them, and their order is right. In a look with the tenth turn, the oldest jobs also fill places that the two windows leave free, in the same way.
- **The tenth job:** each node counts for itself, over all its looks, also with one free place. It is the longest-waiting job of the instances that can run, found through the index `job_due`. If another node is faster, the next job takes its turn. It does not look at definitions: this also holds among equal priorities, so there every tenth job does not wait for the turn of its definition. The more jobs are due, the longer a job of a low priority waits for this turn.
- **Turns:** a node remembers the last start for 1,000 definitions instead of 500, because one look can read up to 800 jobs.
- **One instance** still runs one job at a time. It goes on with its job of the highest priority, and in the tenth turn with its oldest one.
- **Suspects** (ADR-0066 point 4) run alone as before, by priority among the 200 oldest. A node counts them apart from the others: every tenth suspect is the oldest one, and suspects do not use up the tenth turn of the other jobs.
- **Rolling upgrade:** nodes of the last version work with the new index and create jobs with priority 0. As long as they run, they take jobs by age.
- **REST API:** jobs in lists and in process instances have the field `priority`. Everybody who may list jobs sees it.

## Consequences

- Models that use `jobPriority` do so without a setting. If Camunda 7 ran without `jobExecutorAcquireByPriority`, their order changes.
- A mistake in a priority, which was ignored before, now ends the command. That includes JUEL without a translation, which is only a warning at the deployment (ADR-0054).
- **Deviation:** in Camunda 7, a priority that is `null` is an error.
- An expression for the priority decides about the order of all processes. So it should use values that the process controls.
- A node starts a job that it can start and never stops a running one for a more important one.
- Each job has one more index entry, and a look reads more. The numbers are in the plan `docs/plans/m4-store-and-api.md`, Feature 15.

## Alternatives considered

- **A setting as in Camunda 7:** a model would silently run in another order, depending on the server.
- **Strict priorities:** a steady load of important jobs would stop all others for good.
- **Raise the priority with the age:** the order depends on two scales that have to fit together, and no index has it.
- **Choose the longest-waiting job by chance:** with one free place, it could take very long.
- **A column that says whether a job is due:** the index could leave out jobs of the future, but every pause and later every timer would need one more write, and nodes of the last version would not maintain it.

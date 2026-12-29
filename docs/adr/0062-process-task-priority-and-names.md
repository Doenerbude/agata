# ADR-0062: The task priority of a process is used, and names of tasks stay text

- **Status:** Accepted (confirmed by the project owner 2026-12-23)
- **Date:** 2026-12-23
- **Source:** Issue #96; ENG-5, DEP-5. Changes ADR-0024 point 4 for `taskPriority` of a process. Checked against the source of Camunda 7.24.0

## Context

In Camunda 7, `camunda:taskPriority` on a process is the priority of its external tasks that have none (`DefaultPriorityProvider.determinePriority`). Agata ignored it with a warning. Camunda 7 also evaluates expressions in the `name` and `documentation` of a user task (`TaskDecorator`), such as `Approve ${orderId}`. Agata keeps the name as text and does not read the documentation.

## Decision

1. **`camunda:taskPriority` of a process** is a value field (ADR-0023) and no longer gives `ignored-extension`. An external task uses it if it has no priority of its own or if that one is `null` (ADR-0061). It is evaluated for each such task, in the scope of the task, so it sees its inputs. If it is `null` too, the priority is 0. An error names the element and "the priority of the process". User tasks do not use it.
2. *(Note, 2026-12-29: replaced for names by [ADR-0073](0073-expressions-in-task-names.md), decided by the project owner on 2026-12-25, #99. It still holds for the documentation.)* **Names and documentation are not evaluated** for now. Evaluating them needs decisions of its own:
   - They are no value fields, so a leading `=` has no meaning in them yet.
   - They are free text, for which there is no typed target and no limit.
   - An expression without a translation from JUEL does no harm in a name today. It would then stop the process.

## Consequences

- Models that set the priority once for the process keep their order of work.
- A mistake in the priority of the process, which was ignored before, is now reported at deployment or ends the command that creates the task. That includes JUEL without a translation, which is only a warning at deployment (ADR-0054).
- Camunda 7 rejects a priority that is no number at deployment. Agata finds it when a task is created, as for the priority of a task.
- **Deviation:** in Camunda 7, a priority of the task that is `null` is an error and does not fall back to the process.
- **Deviation:** a priority of the process that is `null` is an error there too, and not 0.
- **Deviation:** a user task shows `Approve ${orderId}` as it is written in the model.

## Alternatives considered

- **Keep ignoring the priority with a warning:** external tasks silently run in another order.
- **Copy the priority into each task when parsing:** the origin of a mistake is lost, and a priority that is `null` cannot fall back.
- **Evaluate names now:** see point 2.

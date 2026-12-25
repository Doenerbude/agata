# ADR-0070: M4 stores the history of instances, their final variables, elements and warnings

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); HIS-1, HIS-2; ADR-0015, ADR-0056, ADR-0061

## Context

The runtime tables only have what waits. Without any history, an ended instance would be gone, together with its result. The full history with levels, retention and user log is M6.

## Decision

1. M4 writes, in the transaction of the command:
   - `hist_process_instance`: start, end and result
   - `hist_variable` (new): the variables of the instance scope as they are at its end, completed or canceled
   - `hist_element_instance`: every element with start, end and `completed` or `canceled`
   - `hist_warning` (new): warnings of conditions, mappings and task fields, with element and expression, and task fields that got no value (ADR-0061)
2. An instance that is canceled through the API has the state `terminated`; every other one, also after a terminate end event, `completed`.
3. The core returns the final variables with the end of an instance (`Outcome`), because an instance that starts and ends in one command has no row to copy them from. They do not count towards the limit for one instance, and `Cancel` ignores all limits, so it always works.
4. Not stored before M6: older values of variables, finished tasks with their fields, attempts of jobs and workers, who did what.
   **Note (2026-12-24, #113; decided during the implementation, reported to the owner on 2026-12-24):**
   - The core returns all final variables and says which of them the command has set. Only those are sent. PostgreSQL copies the others from their rows, in the statement that deletes the instance. So `Cancel` neither loads nor sends a variable, and its history does not depend on the definition or on what is wrong with the instance.
   - Final variables do not count towards the limit for loading one instance. They do count towards the memory that a command may use for writing, also those that it has not changed, because they are in memory until the command is done. A command above that limit fails. `Cancel` loads no variables, so none of them count, and it works.
   - The history also has the last element that an instance has reached (`end_element_id`). It is empty after a `Cancel`.
   **Note on point 1 (2026-12-24, #113; decided during the implementation, reported to the owner on 2026-12-24):**
   - An async boundary is not an element and has no entry, also when it is canceled. Its element has ended before it, or has not started.
   - A row of the history that is missing is not an error. Otherwise, an instance whose history has a gap could neither go on nor be canceled. While the instance goes on, the log has a warning with the number of missing elements. At its end, only a missing row of the instance itself gives a warning.
   - If the row of a waiting element is gone, nothing knows that it was waiting. Its entry stays `active` after the end of the instance.
   - A warning keeps the first 1,024 bytes of its expression, and none if a field has several.
   - One command stores at most 1,000 warnings, and fields without a value count, too. If there are more, one more row has the source `more` and names the element of the first one that was dropped.
   **Note on point 1 (2026-12-25, #125; decided during the implementation, reported to the owner on 2026-12-25):** a parallel join has one entry for each time that it continues, and one more for each path that waits for the next round. Camunda 7 writes one for each path that arrives.
5. `removal_time` stays `NULL`, and updates name `removal_time IS NULL`, so that they touch only the open partition. M6 computes it from the end of the instance, also for instances that ended before.

## Consequences

- The API can show ended instances, their result, and where an instance has been.
- Instances that run before M6 have gaps in their history for good.
- History grows without limit until M6 brings retention. It contains the data of processes, which can be personal.
- Every element costs a row, which counts towards NFR-1.

## Alternatives considered

- **No history before M6:** the fastest, but an ended instance is the same as one that never existed, and its result and all warnings are lost.
- **Only write results through an external task:** possible for new models, but nothing tells users that they have to.
- **Everything the core returns:** no gaps, but large, and levels and retention would have to come first.

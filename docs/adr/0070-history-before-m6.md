# ADR-0070: M4 stores the history of instances, elements and warnings

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); HIS-1, HIS-2; ADR-0015, ADR-0056, ADR-0061

## Context

The runtime tables only have what waits. Without any history, an ended instance would be gone, and nobody could see whether it has finished. The full history with levels, retention and user log is M6.

## Decision

1. M4 writes, in the transaction of the command:
   - `hist_process_instance`: start, end and result
   - `hist_element_instance`: every element with start, end and `completed` or `canceled`
   - `hist_warning` (new): warnings of conditions, mappings and task fields, with element and expression
2. An instance that is canceled through the API has the state `terminated`; every other one, also after a terminate end event, `completed`.
3. Fields that the model has but that got no value are in the row of the task (`not_set`).
4. Not stored before M6: old values of variables, finished tasks with their fields, attempts of jobs and workers, who did what. The core returns the first two already.
5. `removal_time` stays `NULL`. M6 computes it from the end of the instance, also for instances that ended before.

## Consequences

- The API can show ended instances and where an instance has been.
- Instances that run before M6 have gaps in their history for good.
- History grows without limit until M6 brings retention.
- Every element costs a row, which counts towards NFR-1.

## Alternatives considered

- **No history before M6:** the fastest, but an ended instance is the same as one that never existed, and warnings, often the only sign of a mistake in a model, are lost.
- **Everything the core returns:** no gaps, but large, and levels and retention would have to come first.

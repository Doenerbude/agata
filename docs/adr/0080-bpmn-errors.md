# ADR-0080: BPMN errors: who catches them, and what happens if nobody does

- **Status:** Proposed
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-3, ENG-7, EXT-3, #145; ADR-0024, ADR-0067. Checked against the source of Camunda 7.24.0

## Context

A BPMN error is an expected result, such as "card refused", and not a technical failure. Workers report it, `camunda:errorEventDefinition` derives it, and error end events throw it. If nobody catches it, Camunda 7 writes a line to its log and ends the path (`BpmnExceptionHandler.propagateError`); an exception instead is a setting. The process can then look completed although its work is not done.

## Decision

1. **Search:** from the activity outwards, through its boundary events, then those of each scope around it. In each place, an event with exactly this code comes before one without a code. If a called process has no such event, its caller is asked (ADR-0082).
2. **Caught:** everything in the scope of the event is canceled (ADR-0079), `errorCodeVariable` and `errorMessageVariable` are set outside of it, and the path goes on from the event.
3. **Workers** report an error with `POST /external-tasks/{id}/bpmn-error`: worker, code, message, variables. The lock rules are those of completing. The variables are set first, starting at the task (`ExternalTaskEntity.bpmnError`).
4. **`camunda:errorEventDefinition`** on external tasks is evaluated when a worker completes the task or reports a failure; the first true one throws. Expressions see `externalTask` with its message, details, retries and worker. When a failure is reported, an expression that fails counts as false (`errorEventDefinitionMatches`). The error of #145 goes.
5. **Nobody catches an error end event:** the path ends, as in Camunda 7. The history has a warning `uncaught-error` with the code, and the instance shows it.
6. **Nobody catches the error of a worker, or of an `errorEventDefinition`:** the task stays, with 0 retries and the error `uncaught-error`, and is listed like other failed tasks. The request is accepted and says `"caught": false`. Nothing else changes, and the variables are not set. New retries give the task to the workers again.
7. **Codes** are literals of the model. An error end event needs one. Technical failures never become BPMN errors.

## Consequences

- Existing models that use an error end event as a plain end keep working.
- **Deviation from Camunda 7:** point 6. There, the path ends without a sign. Here somebody has to decide, and M6 makes an incident of it.
- Workers of Camunda 7 need no change, because the request is still accepted.

## Alternatives considered

- **End the path in both cases,** as Camunda 7: an order could end as completed although it was never paid.
- **Stop in both cases:** many models have error end events at the top level that nobody catches, and would no longer run.
- **Refuse the request of the worker:** the lock would expire, the next worker would report the same error, and so on without an end.

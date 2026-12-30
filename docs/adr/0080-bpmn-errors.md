# ADR-0080: BPMN errors: who catches them, and what happens if nobody does

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-3, ENG-7, EXT-3, #145; ADR-0024, ADR-0067. Checked against the source of Camunda 7.24.0

## Context

A BPMN error is an expected result, such as "card refused", and not a technical failure. Workers report it, `camunda:errorEventDefinition` derives it, and error end events throw it. If nobody catches it, Camunda 7 writes a line to its log and ends the path (`BpmnExceptionHandler.propagateError`); an exception instead is a setting. The process can then look completed although its work is not done.

## Decision

1. **Search:** from the activity outwards. Its own boundary events come first. Then, for each scope around it, the event subprocesses inside this scope come before the boundary events at it. In each of these places, an event with exactly this code comes before one without a code. So an event subprocess without a code comes before a boundary event with the code, as in Camunda 7 and BPMN 2.0.2. If a called process has no such event, its caller is asked (ADR-0082).
2. **Caught:** everything in the scope of the event is canceled (ADR-0079), `errorCodeVariable` and `errorMessageVariable` are set outside of it, and the path goes on from the event.
3. **Workers** report an error with `POST /external-tasks/{id}/bpmn-error`: worker, code, message, variables. The lock rules are those of completing. The variables are set first, by rule 3 of ADR-0058, but starting in the scope from which the path goes on. So neither an input of the task nor a canceled subprocess takes them away.
4. **`camunda:errorEventDefinition`** on external tasks is evaluated when a worker completes the task or reports a failure; the first true one throws. Expressions see `externalTask` with the new message and details, the worker, and the retries from before the report (`ExternalTaskEntity.failed`). When a failure is reported, an expression that fails counts as false (`errorEventDefinitionMatches`). What can be written there is decided in ADR-0085. The error of #145 goes.
5. **Nobody catches an error end event:** the path ends, as in Camunda 7. The history has a warning `uncaught-error` with the code, and the instance shows it.
6. **Nobody catches the error of a worker, or of an `errorEventDefinition`:** the task stays, with 0 retries and the error `uncaught-error`, and is listed like other failed tasks. The request is accepted and says `"caught": false`, also when the worker has completed the task.
   - The variables of the request are not set. They are kept with the task and shown there.
   - If the worker has completed the task, the API and the UI say that the work was reported as done. New retries give the task to the workers again, so the work is done a second time; the UI says so before.
7. **Codes** are literals of the model. An error end event needs one. Technical failures never become BPMN errors. The deployment warns if nothing in the process catches the code of an `errorEventDefinition`; a caller still can.
8. **`camunda:errorMessage`** on `<bpmn:error>`, a text or an expression, is the message of an error end event and of an `errorEventDefinition` without another message (`BpmnParse.parseErrors`).

## Consequences

- Existing models that use an error end event as a plain end keep working.
- **Deviation from Camunda 7:** point 6. There, the path ends without a sign. Here somebody has to decide, and M6 makes an incident of it.
- **Deviation from Camunda 7:** variables sent with an error survive an input with the same name; there they are lost with the task.
- Workers of Camunda 7 need no change, because the request is still accepted.

## Alternatives considered

- **End the path in both cases,** as Camunda 7: an order could end as completed although it was never paid.
- **Stop in both cases:** many models have error end events at the top level that nobody catches, and would no longer run.
- **Refuse the request of the worker:** the lock would expire, the next worker would report the same error, and so on without an end.

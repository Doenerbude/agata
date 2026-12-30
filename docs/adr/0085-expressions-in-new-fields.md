# ADR-0085: Expressions in the new fields of M5 are translated or refused at the deployment

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-21, DEP-5, P8; extends ADR-0039 and ADR-0054. Checked against the source of Camunda 7.24.0 and the Camunda Modeler

## Context

JUEL that cannot be translated is a warning at the deployment, and an error when it is evaluated (ADR-0054). In timers, calls and error definitions this is found late: a deadline does not start, or a failure takes the normal way of retries. Some of the usual texts there call methods. The Camunda Modeler itself inserts `#{execution.processBusinessKey}` for the business key of a called process.

## Decision

1. **New fields are strict.** An expression without a translation is an error at the deployment in: timers, message names, `calledElement` with its version and tag, `camunda:in` and `camunda:out`, the business key, multi-instance collection, number and completion condition, `camunda:errorEventDefinition` and `camunda:errorMessage`. No model with these fields could be deployed before, so none breaks.
2. **Translated everywhere:** `execution.processBusinessKey` and `execution.getProcessBusinessKey()`.
3. **Translated in `camunda:errorEventDefinition` only:** `externalTask` with `errorMessage`, `errorDetails`, `retries` and `workerId`, as properties or as `getErrorMessage()` and so on, and on texts `contains('…')` and `startsWith('…')` with a literal. A text that is `null` gives false.
4. **Not translated:** all other methods, such as `${dateTime().plusDays(1).toDate()}` in a timer or `${list.elements()}` as a collection. The error names the place and proposes what to write: a duration such as `P1D` or a FEEL expression for the first one, the variable itself for the second one.
5. **As contexts:** `execution` exists only for translated expressions. `externalTask` exists in `camunda:errorEventDefinition`, for JUEL and FEEL.

**Decided during the implementation, reported to the owner on 2026-12-30** (#196):

- **Timers are strict whatever `strict_expressions` says,** also in `agata check`. A definition that is already stored is loaded without this check, so a later version that translates less cannot stop it.
- **Point 2 comes with call activities,** the first field that needs it.

## Consequences

- Call activities from the Camunda Modeler and the error definitions from its manual work without a change.
- What does not work is known before the first process starts, also through `agata check`.
- Fields from before M5 keep their warning, because models with them are deployed already.

## Alternatives considered

- **A warning as everywhere else:** a deadline that never starts is noticed too late.
- **Translate dates and more methods:** each one needs the exact rules of a Java class. More can be added without a new decision, because only errors go away.
- **Interpret JUEL directly:** rejected in ADR-0011.

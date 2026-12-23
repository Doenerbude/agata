# ADR-0061: A task field that is `null` is not set

- **Status:** Accepted. The project owner confirmed on 2026-12-23: `null` in the assignee, priority, due date, follow-up date and form means "not set", an unknown variable is an error, and the topic stays required. The points marked below are not yet confirmed
- **Date:** 2026-12-23
- **Source:** Issue #96; ENG-5, ENG-12. Amends ADR-0036 point 5 and ADR-0047 point 6. Checked against the source of Camunda 7.24.0

## Context

Typed targets convert their result or fail (ADR-0036 point 5), so an assignee that evaluates to `null` ended the command. Camunda 7 creates the user task without the field, and existing models can rely on it, for example for an optional due date. In FEEL, `null` is also the result of a typo or a failed calculation.

## Decision

1. If the **assignee**, **priority**, **due date**, **follow-up date**, **form key** or **form reference** evaluates to `null`, the field is not set. A priority then has its default.
2. If such a `null` comes from an expression that reads an **unknown variable** (ADR-0060), it is an error that names the field. A variable that exists with the value `null` is not unknown.
3. *(Not yet confirmed by the project owner.)* If such a `null` comes with **any other warning**, such as a type error, a division by zero, a failed conversion or a missing key, it stays an error. A failed calculation is not "not set".
4. The topic of an external task must not be `null`.
5. *(Not yet confirmed by the project owner.)* The candidates and the version of a form must not be `null` either, and an empty or blank text is an error in every field. If a form reference is not set, its version is not evaluated.
6. *(Not yet confirmed by the project owner.)* A field that the model has, but that is not set, leaves a trace: `HistoryEvent::FieldNotSet` and `not_set` in the row of the task name it. This includes a literal `null`, candidates that are an empty list, and a priority that falls back to that of the process or to the default.

This holds for FEEL and JUEL.

| Field | `null` in Camunda 7.24.0 | Blank text in Camunda 7.24.0 | Source |
|---|---|---|---|
| assignee | not set | kept as it is | `TaskDecorator` |
| due date, follow-up date | not set | error | `TaskDecorator`, `DueDateBusinessCalendar` |
| priority of a user task | not set (50) | error | `TaskDecorator` |
| priority of an external task | **error** | error | `DefaultPriorityProvider` |
| form key, form reference | not set | kept as it is | `TaskEntity.initializeFormKey` |
| candidates | error | kept as it is | `TaskDecorator` |
| topic | task without a topic | kept as it is | `ExternalTaskActivityBehavior` |

## Consequences

- Models with optional fields work as in Camunda 7. An optional variable has to exist, if need be as `null`.
- `= order.assignee` is an error if `order` has no such key, and "not set" if the key is `null`. In Camunda 7, a missing key of a Java map is `null`, so the field is not set there. A list element that does not exist, as in `${list[0]}`, is an error too.
- FEEL and JUEL differ if `order` itself is `null`: `= order.assignee` is an error, because FEEL warns, and `${order.assignee}` is "not set" (ADR-0053).
- A failed calculation in an input parameter in FEEL is `null` with a warning (ADR-0036 point 4). A field that reads the parameter is then "not set". The warning of the mapping and `FieldNotSet` are the only signs.
- Inside a filter over an empty list, an unknown variable gives no warning (ADR-0060 point 3). `= if count(items[typo = 1]) = 0 then null else "ann"` is "not set" if `items` is empty.
- An external task with a priority that is `null` gets a default instead of an error. This is deliberately more lenient than Camunda 7, so that both kinds of tasks follow one rule.
- Apart from that, the rule relies on the evaluator: every operation without a result has to leave a warning.

## Alternatives considered

- **Keep the error:** safe, but breaks working models.
- **Accept every `null`:** a typo in the assignee would create a task that nobody sees.
- **Treat blank text as "not set":** Camunda 7 does so for no field.

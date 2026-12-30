# ADR-0078: A message goes to exactly one receiver

- **Status:** Proposed
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); MSG-1, MSG-5, ENG-16, API-4; ADR-0013, ADR-0064, ADR-0068. Checked against the source of Camunda 7.24.0

## Context

A message names its receiver by business key, variables or ID. Between looking for the receiver and changing it, another command can be faster. ADR-0013 allows one instance per transaction.

## Decision

1. **Subscriptions:** whatever waits for a message has a row in `event_subscription` with the ID of its element instance. The name can be an expression; it is evaluated once, after the inputs of the element. A message start event has a row for the latest version of its process only.
2. **Who receives it,** as in Camunda 7 (`DefaultCorrelationHandler`): first the waiting instances with this name that fit **all** of what the message gives: business key, instance ID, and equal variables of the process instance. Exactly one gets it. If there is none, and no instance ID is given, the process with a start event of this name starts.
3. **None or several:** nothing changes. None is `404 no-receiver`, several are `409 several-receivers`. The answer names no instances.
4. **Two steps:** the receivers are read without a lock. Then a normal command locks the instance and checks again that it waits and still fits. If not, the search begins again, until the deadline of the request. So two messages at the same time never take the same event, and one of them can end with `404`.
5. **Variables** of the message follow rule 3 of ADR-0058 from the element that waits. Local ones stay in this element.
6. **One name, one process:** a deployment is refused if another process already has a start event for the same message, as in Camunda 7 (`BpmnDeployer`).
7. **Idempotency keys** work as for other commands. They are also the answer to MSG-5.
8. **To all receivers** (`all`): one transaction finds them and writes one job for each. The answer has their number. A job whose receiver no longer waits ends without effect.
9. **Limits:** a search without a business key or instance ID reads at most 10,000 waiting instances. More is `422 too-many-candidates`, never a guess. The same number limits `all`.

## Consequences

- `/engine-rest/message` (M7) can use the same service.
- Searching by business key reads a few rows. By variables, it reads each instance that waits for the name: 10,000 took about 70 ms in a trial on a small machine. Clients should send the business key.
- **Deviation from Camunda 7:** `all` is not one transaction. An instance can receive the message a moment later than another one, and one that fails does not stop the others.
- A message that comes before its receiver waits is refused, and the sender tries again. Buffering (MSG-2) can be added with a new field of the request without changing this.

## Alternatives considered

- **Take the oldest of several:** hides a wrong key, and the message changes the wrong instance.
- **An index on the values of all variables:** makes every write of a variable more expensive, for a search that the business key does better.
- **A correlation key in the model, as in Camunda 8:** existing models do not have it. The column for it stays, so it can come later.
- **Lock all candidates:** against ADR-0013.

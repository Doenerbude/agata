# ADR-0078: A message goes to exactly one receiver

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); MSG-1, MSG-5, ENG-16, API-4; ADR-0013, ADR-0064, ADR-0068. Checked against the source of Camunda 7.24.0

## Context

A message names its receiver by business key, variables or ID. Between looking for the receiver and changing it, another command can be faster. ADR-0013 allows one instance per transaction.

## Decision

1. **Subscriptions:** whatever waits for a message has a row in `event_subscription` with the ID of its element instance. The name can be an expression; it is evaluated once, after the inputs of the element. A message start event has a row for the latest version of its process only.
2. **Who receives it,** as in Camunda 7 (`DefaultCorrelationHandler`): first whatever waits for this name and fits **all** of what the message gives:
   - the business key and the instance ID
   - `correlationVariables`: equal to variables of the process instance
   - `localCorrelationVariables`: equal to what the waiting element sees in its own scope and the scopes around it, without the process instance. So a message can name one repetition of a multi-instance activity by its element variable.

   Exactly one gets it. If there is none, and neither an instance ID nor local variables are given, the process with a start event of this name starts.
3. **None or several:** nothing changes. None is `404 no-receiver`, several are `409 several-receivers`. The answer names no instances.
4. **Two steps:** the receivers are read without a lock. Then a normal command locks the instance and checks again that it waits and still fits. If not, the search begins again, until the deadline of the request. So two messages at the same time never take the same event, and one of them can end with `404`. If nobody waits and a process has a start event, each of the two starts an instance.
5. **Start:** the transaction checks that the version is still the latest one; if not, the search begins again. A deployment replaces the start events of its processes by `definition_key`, first the old names and then the new ones.
6. **Variables** of the message follow rule 3 of ADR-0058 from the element that waits. `localVariables` stay in the element and are visible to its outputs. At a boundary event they are gone when the event has ended, and at a start they become variables of the process.
7. **One name, one process:** a deployment is refused if another process already has a start event for the same message, as in Camunda 7 (`BpmnDeployer`).
8. **Idempotency keys** work as for other commands. They are also the answer to MSG-5.
9. **To all receivers** (`all`): one transaction finds them, stores the message once, and writes one job for each that refers to it. The answer has their number. A job whose receiver no longer waits ends without effect. A periodic task deletes stored messages that no job refers to any more, like expired idempotency keys, with an index on `job.message_id`. The last job cannot do it: two that end at the same time do not see each other, and a job can also go with its instance.
10. **Searching by variables uses an index** on name and hash of the value, for variables of the process instance with at most 256 bytes; then the value itself is compared. A search begins with whatever is smallest: the instance ID if it is given, else the name, the business key or one of these variables. Each of them is read by index up to the limit of point 11 plus one, and the rest is checked for what the smallest one has found. Longer values and local variables only narrow down what something else has found.
11. **Limits:** a search begins with at most `max_message_candidates` rows (10,000); rows of variables count like waiting events. Only if everything that it could begin with has more, it is `422 too-many-candidates`, never a guess. The same number limits `all`. The API shows how many wait for a name. Names have at most 256 bytes, at the deployment and at run time.

## Consequences

- `/engine-rest/message` (M7) can use the same service.
- Searching by a business key or a variable that few instances share always finds its receiver, however many wait and however common the other values are. A search meets the limit only if the name and all indexed values that it gives are shared by very many.
- The index of point 10 makes writing small variables of the process more expensive. The feature measures it.
- It uses `jsonb_hash_extended`, which PostgreSQL has but does not document. Hash partitioning depends on it, so a change is unlikely. After a new major version of PostgreSQL, the index should be built again; the release notes say so.
- **Deviation from Camunda 7:** `all` is not one transaction. An instance can receive the message a moment later than another one, and one that fails does not stop the others.
- **Deviation from Camunda 7:** an instance ID that fits nothing never starts a process. There it does, unless `executionsOnly` is set.
- `processVariablesToTriggeredScope` of Camunda 7 is an error until event subprocesses exist.
- A message that comes before its receiver waits is refused, and the sender tries again. Buffering (MSG-2) can be added with a new field of the request without changing this.

## Alternatives considered

- **Take the oldest of several:** hides a wrong key, and the message changes the wrong instance.
- **Compare the variables of every instance that waits for the name:** no index, but the search stops at the limit as soon as many instances wait, and stays so until they are gone.
- **An index on a hash of the text** (`md5`): documented, but `1` and `1.0` are equal numbers with different texts.
- **A correlation key in the model, as in Camunda 8:** existing models do not have it. The column for it stays, so it can come later.
- **Lock all candidates:** against ADR-0013.

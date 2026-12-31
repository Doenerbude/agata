# ADR-0079: Boundary events wait beside their activity, and canceled activities set no outputs

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-7; answers what ADR-0058 leaves to M5; ADR-0056, ADR-0067. Checked against the source of Camunda 7.24.0

## Context

A boundary event waits as long as its activity does. An activity can have several, and its completion and a timer can happen at the same moment. In Camunda 7, the outputs of a canceled activity still run unless `skipOutputMappingOnCanceledActivities` is set (`PvmAtomicOperationDeleteCascadeFireActivityEnd`).

## Decision

1. **Every boundary event for a timer or a message is a waiting row of its own** in `element_instance`, with `attached_to` naming its activity. Its job or subscription has the same ID. `attached_to` is a foreign key with an index and without a cascade. Error events need no row, because nothing has to be found from outside.
2. **They begin to wait** when the activity has started, after its inputs, and not at its async boundary before. They go when the activity ends, before the async boundary after it.
3. **Interrupting:** the activity and everything inside it is canceled, and then the path goes on from the event, in one command.
4. **Not interrupting:** the activity goes on, and a new path begins beside it. A cycle writes the row of its next repetition, and every other timer fires once. A message event keeps waiting and can receive another message as long as the activity runs.
5. **The first command wins.** Commands of one instance run one after another. The later one finds its row gone: a timer ends without an attempt, a worker gets `404`, a message looks for another receiver (ADR-0078).
6. **A worker is not called back** when its task is canceled. It notices when it extends its lock or completes the task.
7. **Outputs of a canceled activity do not run,** whatever cancels it: a boundary event for a timer or message, a BPMN error of its worker, an error end event inside a subprocess that its boundary event catches, a terminate end event, a completion condition or `Cancel`. Its local variables are gone. An activity with outputs and an interrupting boundary event gives a warning at the deployment.
8. **History:** a boundary event has an entry only when it fires. A canceled activity has the state `canceled`.

**Decided during the implementation, reported to the owner on 2026-12-31** (#198):

- **`attached_to` refers to the column `outer_key`** of the activity and not to its ID, see ADR-0081.
- **An event is in the same scope as its activity,** and nothing is attached to an attached event. Loading refuses anything else.

**Decided during the implementation, reported to the owner on 2026-12-31** (#199):

- **An event that fires keeps the ID of its row** in the history. With an async boundary before the event, it fires first and then waits at the boundary as an element of its own; an interrupted activity is gone by then.
- **An error in the time of an event is an error of the command that reaches the activity,** and names the event. The activity does not begin.
- **An event at a `task` or `manualTask`** gives a warning at the deployment. These never wait, so it is not evaluated.
- **Input and output parameters at a boundary event** are refused, as in Camunda 7 (`ensureNoIoMappingDefined`).
- **`Cancel` with boundary events** takes about 1.6 times as long as with the same number of rows without them, because PostgreSQL checks the keys of the activities (10,000 tasks with one event each, against 20,000 tasks, PostgreSQL 17, in turns). It grows with the number of rows, and an instance has at most `max_waiting` of them.
- **The warning about outputs** comes once for each activity, not for each event.

**Decided during the implementation, reported to the owner on 2026-12-31** (#201):

- **A message that does not interrupt** leaves the waiting row as it is. Each path that it starts has an event with an ID of its own in the history. This differs from a repeating timer, whose next repetition is a new row.
- **Receive tasks can have boundary events,** also with a timer, as a deadline for the message.

## Consequences

- One rule for all canceled work, the same as the owner confirmed for tasks in #144.
- **Deviation from Camunda 7:** a model that needs an output of the interrupted activity finds the variable not set. The results that a worker sends together with a BPMN error are set outside of what is canceled, so they are kept (ADR-0080).
- Boundary events count towards `max_waiting`, because they are rows.
- An activity with a boundary event has a scope, so it can be found as the parent of what it contains.

## Alternatives considered

- **Keep the events inside the row of the activity:** jobs and subscriptions would need a second kind of key, and one event of several could not be deleted alone.
- **Run the outputs as in Camunda 7:** they work with half of the data, and a missing variable would stop the timer that should rescue the process.
- **Tell workers at once:** needs a channel to workers, which only gRPC (EXT-2) will have.

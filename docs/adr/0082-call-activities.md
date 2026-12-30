# ADR-0082: Call activities start, end and cancel the called process through jobs

- **Status:** Proposed
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-8, ENG-16, INC-1; applies ADR-0013. Checked against the source of Camunda 7.24.0

## Context

Caller and called process are two instances, and ADR-0013 allows one per transaction. So each step from one to the other is a job, and a cancel or a crash can come in between.

## Decision

1. **Start:** the command of the caller evaluates process, version, business key and `camunda:in`, chooses the ID of the new instance, and writes a `call_start` job with them. The call activity waits with this ID. The job finds the definition (`latest`, `deployment`, `version`, `versionTag`), starts the instance and deletes itself, in one transaction. It never touches the caller, so `parent_instance_id` stays without a foreign key.
2. **End:** when the called instance ends, its transaction evaluates `camunda:out` with its own variables and writes a `call_end` job for the caller with the results. The mapping comes from the definition of the caller, which never changes. A mistake in it is an error of the last step of the called process, as in Camunda 7 (`PvmAtomicOperationProcessEnd`).
3. **Cancel of a caller**, or of the call activity by a boundary event: the same transaction deletes the `call_start` job and writes a `call_cancel` job. If the start is just running, deleting its job waits for its end, so the cancel always comes after it. The `call_cancel` job belongs to the called instance, so it is not deleted with the caller, and canceling goes on to its own called instances. If the start has not run, it never will. No instance is left over.
4. **Lock order:** a start locks its job and creates an instance. Everything else locks its instance first. Nobody waits for a second instance.
5. **BPMN errors:** a called instance stores which codes its callers catch, given to it at the start, because that never changes. If one of them fits, the called instance ends with the error, `camunda:out` is evaluated as usual (`OutputVariablesPropagator`), and the `call_end` job throws the error at the call activity. If none does, ADR-0080 points 5 and 6 apply in the called process.
6. **A job for an instance or an element that is gone** ends without effect.
7. **Only the root can be canceled from outside.** Canceling a called instance is `409 called-instance` with the ID of its caller, unless the caller no longer exists.
8. **Limits:** at most 50 calls inside each other (`max_call_depth`). What goes over in a job counts as variables of the instance that writes it.
9. **Links:** both have `parent_instance_id` and `root_instance_id`, also in the history. The API shows them in both directions.

## Consequences

- If the called process does not exist or cannot start, the job fails and is tried again. The caller has already moved on to its call activity. **In Camunda 7**, the step of the caller would fail and be undone.
- The caller goes on some milliseconds after the called process has ended.
- Many calls of one instance start in parallel, but their ends change the caller one after another.
- **Open:** a process that calls itself several times can create very many instances within the depth. A limit for the whole tree would need a common counter.
- Migration to another version (ENG-19) has to update the stored codes of called instances.

## Alternatives considered

- **Both instances in one transaction:** contradicts ADR-0013.
- **The caller reads the results from the history:** then no history level could leave them out (HIS-1).
- **Cancel by looking for children later:** between two looks, a canceled order would go on.
- **Canceling a called instance also cancels the call activity,** as in Camunda 7 (`AbstractDeleteProcessInstanceCmd`): the caller then ends or loses a path without having decided it. It can be allowed later, with instance modification (ENG-17).

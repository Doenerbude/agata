# ADR-0082: Call activities start, end and cancel the called process through jobs

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-8, ENG-16, INC-1; applies ADR-0013. Checked against the source of Camunda 7.24.0

## Context

Caller and called process are two instances, and ADR-0013 allows one per transaction. So each step from one to the other is a job, and a cancel or a crash can come in between.

## Decision

1. **Start:** the command of the caller evaluates process, version, business key and `camunda:in`, chooses the ID of the new instance, and writes a `call_start` job with them. The job belongs to the new instance, has the ID of the waiting call activity, and names the caller in `caller_instance_id`. If it has failed for good, the caller counts as failed, and the job is shown among the jobs of the caller and at its waiting call activity. It finds the definition (`latest`, `deployment`, `version`, `versionTag`), starts the instance and deletes itself, in one transaction. It never changes or locks the caller, so `parent_instance_id` stays without a foreign key.
2. **Before it starts,** the job reads whether the call activity of the caller and the root still exist. If not, it only ends. So a tree whose root is canceled stops growing at once.
3. **End:** when the called instance ends, its transaction evaluates `camunda:out` with its own variables and writes a `call_end` job for the caller with the results. The job has an ID of its own from `id::new_id()`, given to the statement (ADR-0012), because the other two IDs belong to `call_start` and `call_cancel`. The mapping comes from the definition of the caller, which never changes. A mistake in it is an error of the last step of the called process, as in Camunda 7 (`PvmAtomicOperationProcessEnd`). If the caller or its call activity is gone, the called instance ends without evaluating `camunda:out` and without a `call_end` job: nobody needs the results, and a mistake in the mapping must not keep it open.
4. **Cancel of a caller**, or of the call activity by a boundary event: the same transaction writes a `call_cancel` job for each called instance, with the ID of that instance. This job
   1. deletes the `call_start` job if it is still there and free. If a start is just running, `call_cancel` is put back and tries again. A locked job and a missing one are told apart by a plain `SELECT`, as in ADR-0064 point 3.
   2. in a later statement, cancels the called instance, if there is one, and with it writes the jobs for its own called instances.

   The order matters: whoever looks for the instance first can miss one whose start commits in between.

   No transaction waits for another one, and no instance is left over: a start that has not finished finds its caller gone or is found by the next try.
5. **`call_cancel` comes before every other job:** it has the highest priority there is. It has the format of the instance that writes it (ADR-0084 point 2) and needs no definition. A node that does not know the format of the called instance puts it back.
6. **BPMN errors:** a called instance stores which codes its callers catch, given to it at the start, because that never changes. If one of them fits, the called instance ends with the error, `camunda:out` is evaluated as usual (`OutputVariablesPropagator`), and the `call_end` job throws the error at the call activity. If none does, ADR-0080 points 5 and 6 apply in the called process.
7. **A job for an instance or an element that is gone** ends without effect.
8. **Only the root can be canceled from outside.** Canceling a called instance is `409 called-instance` with the ID of its caller, as long as a call activity there waits for it. If none does, for example because a `call_cancel` job has failed for good, it can be canceled by hand.
9. **Limits:** at most 50 calls inside each other (`max_call_depth`), and at most 10,000 instances that run in one tree (`max_tree_instances`). `call_start` counts them by `root_instance_id`, reads no more than the limit, and fails above it; new retries go on when others have ended. Starts at the same moment can exceed it by a few. What goes over in a job counts as variables of the instance that writes it.
10. **Links:** both have `parent_instance_id` and `root_instance_id`, also in the history. The API shows them in both directions.
11. **Older nodes** never touch a called instance: its format is at least that of its caller (ADR-0084).

## Consequences

- If the called process does not exist or cannot start, the job fails and is tried again. The caller has already moved on to its call activity. **In Camunda 7**, the step of the caller would fail and be undone.
- The caller goes on some milliseconds after the called process has ended.
- Many calls of one instance start in parallel, but their ends change the caller one after another.
- Until instances can be modified (ENG-17), a called process that cannot go on can only be removed by canceling the whole tree.
- Migration to another version (ENG-19) has to update the stored codes of called instances.

## Alternatives considered

- **Both instances in one transaction:** contradicts ADR-0013.
- **The caller reads the results from the history:** then no history level could leave them out (HIS-1).
- **Delete the `call_start` jobs in the transaction of the cancel:** it would have to wait for starts that are running, or try again as long as one is.
- **A common counter for the tree:** every start and end of a call would change one row.
- **Cancel by looking for children later:** between two looks, a canceled order would go on.
- **Canceling a called instance also cancels the call activity,** as in Camunda 7 (`AbstractDeleteProcessInstanceCmd`): the caller then ends or loses a path without having decided it. It can be allowed later, with instance modification (ENG-17).

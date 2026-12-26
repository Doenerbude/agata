# ADR-0058: Variable scopes and mappings work as in Camunda 7

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m3-engine-core.md` (issue #19); ENG-13, VAR-2; ADR-0036, ADR-0048

## Context

Workers and models of Camunda 7 depend on where a variable ends up. Camunda 8 differs: with output mappings, only the mapped variables leave a task.

## Decision

The rules of Camunda 7.24.0 apply:

1. **Scopes.** Every user task and external task has a scope of its own. Other activities have one if they have input or output parameters.
2. **Inputs** are evaluated in the outer scope and set in the inner one. An input does not see the inputs before it (`InputParameter`). Topic, priority, assignee and the other fields of a task come after them and see the inner scope.
3. **Setting a variable** changes the nearest scope that already has it. If none has it, it is created in the process instance (`AbstractVariableScope.setVariable`).
4. **The result of a task** is set by rule 3, starting at the task. If an input has the same name, only the local copy changes. Local variables of a worker stay in the task. Task-local variables of a user task (from M4 on) live in a scope of their own below the inputs; its result, conditions and outputs start at the scope of the inputs, as in Camunda 7 (`TaskEntity`).
5. **Leaving an activity** has a fixed order: the result is set; the conditions of the outgoing flows are evaluated **in the inner scope**; the outputs run; the scope is removed; then the async boundary after the activity; then the chosen flows (`BpmnActivityBehavior`, `PvmAtomicOperationTransitionDestroyScope`).
6. **Outputs** are evaluated in the inner scope and set from the outer scope by rule 3, one after the other (`OutputParameter`).
7. An async boundary **before** an activity comes before its scope and its inputs. The one **after** it waits once for each chosen flow and keeps that flow, so no condition is evaluated twice.

## Consequences

- Existing workers and models keep working without changes.
- **A condition directly after a task does not see the outputs of that task**, only its result and local variables. This surprises, but another order would silently send migrated processes down another path. An exclusive gateway after the task sees the outputs. `agata check` can later warn about a condition that reads an output of its own activity.
- Results of a task spread into the process even when it has output parameters. The user guide has to say so.
- Parallel paths that write the same process variable overwrite each other; the last one wins.
- An activity without outgoing flows runs its outputs before the async boundary, too. Camunda 7 does it afterwards there (`PvmAtomicOperationActivityEnd`); only the moment differs.
- M3 does not run the outputs of canceled activities, for example after a terminate end event. Camunda 7 does. The difference shows in the history and, from M5 on, in what a call activity returns; it is decided with M5, together with boundary events. *(Note of 2026-12-25, confirmed by the project owner, #144: the outputs of canceled tasks stay not set. This is better than to run them with half of the data. What holds for subprocesses and boundary events is decided with M5.)*

## Alternatives considered

- **As in Camunda 8** (only mapped variables leave a task): cleaner for new models, but it silently loses variables of migrated ones.
- **Outputs before conditions:** easier to understand, but it silently changes the path of migrated processes.

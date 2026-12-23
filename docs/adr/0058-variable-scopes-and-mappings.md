# ADR-0058: Variable scopes and mappings work as in Camunda 7

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m3-engine-core.md` (issue #19); ENG-13, VAR-2; ADR-0036, ADR-0048

## Context

Workers and models of Camunda 7 depend on where a variable ends up. Camunda 8 differs: with output mappings, only the mapped variables leave a task.

## Decision

The rules of Camunda 7.24.0 apply (`InputParameter`, `OutputParameter`, `AbstractVariableScope.setVariable`):

1. An activity with input or output parameters has a scope of its own.
2. **Inputs** are evaluated in the outer scope and set in the inner one. An input does not see the inputs before it.
3. **Setting a variable** changes the nearest scope that already has it. If none has it, it is created in the process instance.
4. **The result of a task** is set by rule 3, starting at the task. If an input has the same name, only the local copy changes. Local variables of a worker stay in the task.
5. **Outputs** run after the result is set. They are evaluated in the inner scope and set from the outer scope by rule 3, one after the other.
6. The inner scope and its variables disappear when the activity ends.

## Consequences

- Existing workers keep working without changes.
- Results of a task spread into the process even when it has output parameters. The user guide has to say so.
- Parallel paths that write the same process variable overwrite each other; the last one wins.

## Alternatives considered

- **As in Camunda 8:** cleaner for new models, but it silently loses variables of migrated ones.
- **An error if two inputs depend on each other:** the parser cannot always tell; the unknown variable already gives a warning or an error.

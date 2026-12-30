# ADR-0081: Subprocesses are open scopes in the same instance

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-8, VAR-2; ADR-0056, ADR-0057, ADR-0058, ADR-0067. Checked against the source of Camunda 7.24.0

## Context

ADR-0056 has open scopes in the state, but nothing creates them yet. Joins, terminate end events and the search for a stuck instance look at the whole instance. A worker gets the variables of its task and of the instance, and nothing in between.

## Decision

1. **An embedded subprocess is one row** of the kind `scope` from its start to its end. What is inside has it as `parent_id`. It ends when nothing inside is left, and then leaves like any activity: conditions, outputs, async boundary, flows.
2. **Per scope:** joins count their paths, a terminate end event cancels what is in its scope and lets the scope end normally, and paths that have not started yet belong to a scope and go with it.
3. **Variables** follow ADR-0058: a subprocess always has a scope; its inputs live there; setting a variable without an existing one creates it in the process instance, not in the subprocess.
4. **Stuck** (ADR-0057): a scope in which only joins wait, or scopes that are stuck. It does not count if an interrupting boundary event waits at it or at a scope around it, or an interrupting event subprocess in it or in a scope around it, because that can still end it. A stuck scope is reported apart from a stuck instance: "a part cannot go on", with its ID. The instance is stuck only if nothing in it can go on.
5. **Tasks know their scopes:** a new external task stores the IDs of the scopes around it, from the inside to the outside. They never change, so a fetch finds all visible variables without walking up the tree.
6. **Canceling a part:** the statement of a command deletes the rows of the canceled elements by ID, with their tasks, jobs, subscriptions and variables. A row that is missing is an error, as today. The foreign keys between elements no longer cascade, so a forgotten child is an error, too, and not deleted without a sign.
7. **Depth:** the parser limits the depth of nesting (32), and loading refuses more.
8. **A subprocess needs exactly one start event, a none start event.** Several, or one with an event, are errors in Camunda 7, too (`parseScopeStartEvent`).

## Consequences

- Multi-instance bodies (ADR-0083) and event subprocesses are other uses of the same row.
- The API shows for each waiting element the scope that it is in.
- The largest cost of a command is still loading the instance. Scopes add one row each.
- **If event subprocesses come** (plan, O5): an interrupting one cancels what is in its scope, but the boundary events of this subprocess keep waiting, as BPMN says. Camunda 7 removes them (`ExecutionEntity.interrupt`).

## Alternatives considered

- **An instance of its own for each subprocess:** variables and boundary events would cross transactions for no gain.
- **Walk up the tree in the fetch:** a recursive query for each task, on the busiest path of workers.
- **No stuck scopes, only stuck instances:** one user task elsewhere would hide a subprocess that can never end.

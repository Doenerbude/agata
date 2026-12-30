# ADR-0083: Multi-instance: a body with one scope for each repetition

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-9; ADR-0022, ADR-0024, ADR-0058, ADR-0059. Checked against the source of Camunda 7.24.0

## Context

ADR-0022 leaves the identity of the body open. Models depend on the counters of Camunda 7. Its results of parallel repetitions overwrite each other, and it has no way to collect them, which ENG-9 asks for.

## Decision

1. **The body is a row** of the kind `multi_instance`, and each repetition that runs is a row below it with its number. Both have the BPMN ID of the activity; the history marks the body.
2. **Attributes:** boundary events, `asyncBefore`, `asyncAfter` and the flows of the activity belong to the body. The async attributes of `multiInstanceLoopCharacteristics` belong to each repetition (`parseAsynchronousContinuationForActivity`), and so do inputs.
3. **Variables** as in Camunda 7: `nrOfInstances`, `nrOfActiveInstances` and `nrOfCompletedInstances` in the body, `loopCounter` from 0 and the element variable in each repetition. `camunda:out variables="all"` of a repeated call activity leaves out the three counters (`CallableElementActivityBehavior.variablesFilter`).
4. **Number:** `loopCardinality`, else the length of the collection. 0 ends the activity at once. The number is fixed at the start. A sequential body evaluates the collection again for each repetition (`SequentialMultiInstanceActivityBehavior`); a missing entry is an error. A message reaches one repetition by its local variables (ADR-0078).
5. **Completion condition:** evaluated after each repetition, in its scope. If it is true, the others are canceled (ADR-0079) and the body ends. A sequential body evaluates it after the last repetition, too. It follows the rules of conditions, so an unknown variable is an error (ADR-0060).
6. **Results:** `agata:outputCollection` and `agata:outputElement` on `multiInstanceLoopCharacteristics` collect one value for each repetition, in the order of the collection. Entries of repetitions that did not complete are `null`. The result of a finished repetition is kept in a row of its own below the body, with its number, and the list is put together once, when the body ends. Until then, neither the completion condition nor workers see it. The list is set outside of the body. Without these attributes, results behave as in Camunda 7. Output parameters on the activity stay an error, as there.
7. **Limits:** those of ADR-0059. All parallel repetitions start in one command, so their number is limited by the elements of a command and by `max_waiting`. The rows of kept results count towards `max_waiting`, also for a sequential body. The error names both numbers.

## Consequences

- Existing models run unchanged, and new ones can collect results without a race.
- `agata:outputCollection` is a public name of the model format and cannot change later.
- A parallel body with thousands of repetitions makes every command of this instance slower, because all of them are loaded.

## Alternatives considered

- **Add each result to one list:** every repetition would write the whole list again.
- **Repetitions as instances of their own:** no limit in size, but variables and conditions would cross transactions.
- **Start parallel repetitions in portions:** allows more of them, but `nrOfActiveInstances` would have another meaning. It can come later.
- **Keep a copy of the collection:** safe against changes, but doubles large lists.
- **Collect results by a convention** such as a variable for each number: nobody would find it.

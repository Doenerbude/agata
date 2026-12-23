# ADR-0036: FEEL errors: rejected at deployment, null with a warning at run time, strict conditions

- **Status:** Accepted (confirmed by project owner 2026-12-22)
- **Changed** by ADR-0060: an unknown variable in a condition is an error
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m2-feel.md`; requirements ENG-12, ENG-13, DEP-3, INC-1; ADR-0022, ADR-0023, ADR-0024

## Context

FEEL evaluates most mistakes to `null` (`1 + "a"`, `1/0`, a missing variable). That suits decision tables, but in a process a `null` condition could silently take the wrong path. In Camunda 7, a condition that returns null or a non-boolean raises an error.

## Decision

1. **Deployment.** `agata-engine` compiles the expression table into a parallel table indexed by `ExprId` (ADR-0022 point 3). These are deployment errors, located by `Expression.offset` plus the position inside the source:
   - `feel-syntax`
   - `feel-unknown-function`: variables never hold functions, so an unknown function name is always a mistake
   - `feel-wrong-arguments`
   - `feel-unsupported`: valid FEEL that Agata does not support (yet)
   - `feel-limit`
2. **Run time.** Evaluation returns `Evaluated { value, warnings }`. Type errors, division by zero and unknown variables give `null` and a warning, as the specification asks. `Err` is returned only when a limit is exceeded (ADR-0037).
3. **Conditions are strict.** Only `true` and `false` are accepted. Anything else is an error that carries the warnings; from M3/M6 on it becomes an incident (INC-1). The default flow is **not** taken in that case.
4. **Mappings** may produce `null`. The warnings are kept for the history.
5. **Typed targets** (priority, due date, topic, assignee) convert the result explicitly or fail. The source text of a failed expression is never used as a value. *(Note of 2026-12-23, #96: ADR-0061 amends this. In some fields of tasks, `null` means "not set".)*
6. Compiled expressions are not persisted. They are rebuilt from the source, so the M4 format ADR is not affected.

## Consequences

- A typo in a variable name used with `>` leads to an incident, not to a wrong path. With `=` it does not: `typo = "x"` is `false`. The warning is then the only sign, so the UI must show warnings.
- The same holds for `!=`, `not(…)` and `if`: with an unknown variable, `typo != "x"` is `true`, and a condition built with `not(…)` or `if` can be `true` too, with only a warning.
- DMN uses the same evaluator without the strict rule.

## Alternatives considered

- **Treat null as false** in conditions: hides errors.
- **Raise an error on every type mismatch**: breaks conformance and DMN tables.
- **Compile in `agata-model`**: would make the model crate depend on `agata-feel`.

# ADR-0046: Limits for compiling FEEL

- **Status:** Accepted
- **Date:** 2026-12-22
- **Source:** Issue #24; requirement NFR-15; extends ADR-0037
- **Refined** by ADR-0054, points 5 and 6: the last two limits of the table also cover JUEL, its translations and warnings.

## Context

ADR-0037 limits one expression: its length, its nesting and its evaluation. A deployment compiles all expressions of a process and keeps the results, and known names (ADR-0038) add work to compiling. NFR-15 asks for defined limits here as well.

## Decision

Exceeding a limit is a `feel-limit` error.

| Limit | Default | Applies to |
|---|---|---|
| `Limits::max_name_work` | 4 MiB | compiling one expression: the bytes of known names (names with spaces or operator characters, from the caller or from context keys) that are looked at |
| `ExprOptions::max_total_source` | 1 MiB | the FEEL sources of one process. When it is reached, no further FEEL of that process is compiled |
| `ExprOptions::max_diagnostics` | 200 | errors reported per process, the first in document order; then `too-many-diagnostics` |

The `ExprOptions` caps apply to one process. A caller that compiles several processes must share them out.

## Consequences

- The limits are deterministic, like those of ADR-0037.
- A process with more than 1 MiB of FEEL cannot be deployed with the defaults.
- The DMN milestone, which fills the set of known names, has to check that the name limit suits large models.
- *(Note of 2026-12-23, #111; decided during the implementation, reported to the owner in the pull request of #111.)* A deployment is such a caller: all its files share the 1 MiB of source. They also share a new limit for the work to resolve names, `ExprOptions::max_total_name_work` (64 MiB), next to the one for each expression. Once one of the two is used up, there is one error and nothing more is compiled.

## Alternatives considered

- **A cap on the number of names**: it does not bound their length or how often they are looked up.
- **A limit on the number of expressions only**: it does not bound their size.

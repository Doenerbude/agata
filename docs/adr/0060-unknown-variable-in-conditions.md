# ADR-0060: An unknown variable in a condition is an error

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m3-engine-core.md` (issue #19); ENG-12, ENG-4; changes ADR-0036 points 2 and 3 for conditions

## Context

In FEEL, an unknown variable is `null` with a warning. A typo then decides a path: `not(aproved = true)` is `true`, so an approval can be skipped, and only a warning shows it. ADR-0036 accepted this as a consequence. In expressions from JUEL, an unknown variable is already an error, as in Camunda 7 (ADR-0053).

## Decision

1. If a condition on a sequence flow reads a variable that does not exist, evaluating it fails, whatever its result would be. The default flow is not taken.
2. A variable that exists with the value `null` is not unknown: `comment = null` keeps working.
3. Mappings and other fields keep the rules of ADR-0036.
4. Only names that are really read count: `if` and other expressions that skip a part do not fail because of it.

## Consequences

- A typo leads to an error, not to a wrong path, in FEEL and JUEL alike.
- An optional variable has to be set, if need be to `null`, before a condition reads it.
- The evaluator must report an unknown variable reliably, also when it no longer keeps every warning.
- DMN keeps the behavior of the standard.

## Alternatives considered

- **Keep `null` with a warning:** as in the FEEL standard and Camunda 8, but nobody reads warnings before the wrong path is taken.
- **An option:** the safe choice would then depend on the configuration.

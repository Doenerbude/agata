# ADR-0060: An unknown variable in a condition is an error

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m3-engine-core.md` (issue #19); ENG-12, ENG-4; changes ADR-0036 points 2 and 3 for conditions

## Context

In FEEL, an unknown variable is `null` with a warning. A typo then decides a path: `not(aproved = true)` is `true`, so an approval can be skipped, and only a warning shows it. ADR-0036 accepted this as a consequence. In expressions from JUEL, an unknown variable is already an error, as in Camunda 7 (ADR-0053).

## Decision

1. If a condition on a sequence flow reads an unknown variable, evaluating it fails, whatever its result would be. The default flow is not taken. A variable is unknown if no variable scope and no enclosing expression (`for`, `some`, `every`, `item`) defines the name, and point 3 does not apply.
2. A variable that exists with the value `null` is not unknown: `comment = null` keeps working.
3. **Filters over contexts stay as they are.** If at least one enclosing filter is looking at a context or at `null`, a name that nothing defines is a missing key and gives `null` with a warning. So an item without `discount` is fine in `items[discount > 0]`, because data often lacks optional keys. `[1, 2][item > limt]` is an error, and so is `some i in items satisfies discount > 0`.
4. Mappings and other fields keep the rules of ADR-0036.
5. Only names that are really read count: a part that `if`, `and` or `or` skips does not fail because of it.

## Consequences

- A typo in a variable name leads to an error, not to a wrong path, in FEEL and JUEL alike.
- An optional variable has to be set, if need be to `null`, before a condition reads it.
- **Not found:** a typo in a key inside a filter, a misspelled outer variable inside such a filter (`items[price > limt]`), in a path such as `order.totl`, or in a filter over an empty list. The warning stays the only sign, if there is one.
- The evaluator must report an unknown variable separately from the list of warnings, because that list is cut when it gets long, and must tell it apart from a missing key in a filter.
- DMN keeps the behavior of the standard.

## Alternatives considered

- **Keep `null` with a warning:** as in the FEEL standard and Camunda 8, but nobody reads warnings before the wrong path is taken.
- **An option:** the safe choice would then depend on the configuration.

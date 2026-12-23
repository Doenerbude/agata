# ADR-0059: Limits for one engine command

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m3-engine-core.md` (issue #19); NFR-15, ENG-1; ADR-0013, ADR-0037

## Context

A command runs until every path waits. A loop without a wait state never does, and it would hold the lock on its instance and a database connection. Expressions have a limit each, but a command evaluates many of them.

## Decision

One command has these limits. All are configurable, and exceeding one is an error under ADR-0056 point 3.

| Limit | Default |
|---|---|
| Elements entered | 10,000 |
| FEEL steps of all expressions together | 5,000,000 |
| Waiting elements in one instance | 10,000 |

The limit for a single expression (ADR-0037) still applies.

## Consequences

- An endless loop ends with an error that names the last element, instead of blocking a node.
- By the measurements for ADR-0037, 5,000,000 steps take up to about 4 seconds in the worst measured case. Usual commands need a tiny part of that.
- A process that has to repeat more than 10,000 elements in one go needs `asyncBefore` in its loop.
- Limits for the size of variables come with the API in M4.

## Alternatives considered

- **A time limit:** depends on the load of the machine, so the same command could fail or pass, against ADR-0056 point 5.
- **Only the limit per expression:** the total would grow with the number of expressions.

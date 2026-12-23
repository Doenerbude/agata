# ADR-0059: Limits for one engine command

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m3-engine-core.md` (issue #19); NFR-15, ENG-1; ADR-0013, ADR-0037

## Context

A command runs until every path waits. A loop without a wait state never does, and it would hold the lock on its instance and a database connection. Expressions have a limit each, but a command evaluates many of them and can copy large variables again and again.

## Decision

One command has these limits. All are configurable, and exceeding one is an error under ADR-0056 point 3.

| Limit | Default |
|---|---|
| Elements entered | 10,000 |
| FEEL steps of all expressions together | 5,000,000 |
| Bytes written to variables, fields of tasks and the history, warnings included, with at least 64 per entry | 64 MiB |
| Waiting elements in one instance | 10,000 |

Literal values in mappings count as writes, too. The limits for a single expression (ADR-0037) and a single value (ADR-0048) still apply.

**Note (2026-12-23, #84; confirmed by the project owner):** towards the bytes written, every value and every key inside a variable counts at least 64 bytes, too, not only the entry as a whole. The size limit of a single value (ADR-0048) does not change. One command can therefore write about 500,000 small values at most. What is left for the command also limits a value while it is built.

**Note (2026-12-23, #87; not yet confirmed by the project owner):** the steps that name canceled elements in the history, and the end of the instance in the same command, do not count towards the bytes written, so an instance can be canceled under any limits; there are at most as many as elements that wait in the loaded state or began to wait in the command, and one more. The limit for waiting elements counts paths: each task, each async boundary, and each path that has arrived at a parallel join, except the one that completes a round.

Large values are shared in memory instead of copied when they are read or passed on.

## Consequences

- An endless loop ends with an error that names the last element, instead of blocking a node.
- By the measurements for ADR-0037, 5,000,000 steps take up to about 4 seconds in the worst measured case. Usual commands need a tiny part of that. The shell (M4) must run commands so that a long one does not block other requests.
- A process that has to repeat more than 10,000 elements in one go needs `asyncBefore` in its loop.
- A limit for all variables of an instance together comes with the store in M4.

## Alternatives considered

- **A time limit:** depends on the load of the machine, so the same command could fail or pass, against ADR-0056 point 5.
- **Count only elements and FEEL steps:** a loop that copies one large variable would stay below both and fill the memory.
- **Only the limit per expression:** the total would grow with the number of expressions.

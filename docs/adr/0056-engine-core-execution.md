# ADR-0056: How the engine core executes a command

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m3-engine-core.md` (issue #19); ENG-1, ENG-10, NFR-3, NFR-10; refines ADR-0012

## Context

ADR-0012 fixes the shape `execute(state, command, ctx) -> (state, effects)`. It leaves open what the state holds between two commands, how the shell learns which rows to write, what an error leaves behind, and in which order parallel paths run.

## Decision

1. **The state holds waiting elements and open scopes.** Waiting are user tasks, external tasks, async boundaries and joins that need more paths; each keeps what it needs to go on, such as the flow it came by. Open scopes are subprocesses and multi-instance bodies (M5). An element that is only passed through never becomes a row.
2. **`execute` returns two things:** the **changes** (rows to insert, update and delete, without anything that came and went within the command) and the **history** (every step in order, also of elements that were passed through). The shell writes exactly these and compares nothing. Applying the changes to the old state gives the new state; a test checks this for every scenario.
3. **All or nothing.** If anything in a command fails, `execute` returns an error and no new state. The instance stays at its last wait state. The shell decides what follows: a client gets the error, a job is retried and becomes an incident (M4, M6).
4. **Order:** a path runs until it waits or ends, then the next one starts, in the document order of the sequence flows, as in Camunda 7 (`PvmAtomicOperationTransitionDestroyScope`, 7.24.0). When the instance ends early, paths that have not started yet are dropped.
5. **Time and IDs** come only from `ctx`. The same state, command, clock and IDs give the same result.

## Consequences

- Steps without a wait state cost no runtime rows, which helps NFR-1.
- A failing step after a user task makes the completion of that task fail, as in Camunda 7. `asyncAfter` or `asyncBefore` separates the two.
- Changes and history are the contract between M3 and M4.

## Alternatives considered

- **One list of effects for both:** rows and history would contradict each other for elements that are passed through.
- **A row for every element:** simpler to inspect, but slower, and the history shows the same.
- **The shell compares the old and the new state:** no list of changes to maintain, but the work grows with the size of the instance.
- **Park a failed step inside the state:** the caller would not see the error, and a half-finished step could be stored.

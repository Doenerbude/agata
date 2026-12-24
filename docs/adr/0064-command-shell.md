# ADR-0064: A command runs in one transaction and never waits for a lock

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); ENG-1, JOB-7, NFR-1, NFR-3, NFR-15, ADO-10; refines ADR-0012 and ADR-0013; ADR-0059

## Context

ADR-0013 locks the instance for each command. A command can take seconds in the worst case (ADR-0059) and needs its variables in memory. Requests that wait for a lock hold a connection, so a single busy instance could use up the pool.

## Decision

1. One transaction locks the instance, loads it, runs the core, writes the changes and commits.
2. **`READ COMMITTED`, and lock and load are separate statements.** The isolation level is set on every connection. A single statement that locks the instance and joins its variables can return the new instance with old variables, because a statement sees the data from its start.
3. The lock is taken with `FOR UPDATE SKIP LOCKED`. If no row comes back, a plain `SELECT` tells a locked instance from one that does not exist. The command then gives back everything and tries again after a short random pause, until its deadline. A job is put back without counting an attempt.

   **Note (2026-12-24, #112; decided during the implementation, reported to the owner on 2026-12-24):** on each node, only one command at a time tries a locked instance again; the others wait in a queue and hold nothing. Whoever locks an instance for which others wait gives it back and joins the queue. A `Cancel` goes before all others. The queue has 100 places for each instance, and a node has at most 1,000 commands that run or wait (`max_commands`); one more is `Busy` at once. `Cancel` has places of its own.
4. The job or external task of the command is locked next, with `FOR UPDATE` and a check of its owner and `lock_expires_at`. The order is always instance first. Nothing that holds a task or job waits for an instance.

   **Note (2026-12-23, #110; decided during the implementation, reported to the owner in the pull request of #110):** whoever inserts a row with a foreign key to an instance locks the instance first, too. The check of the key locks the instance row, so any other order can end in a deadlock.
5. **Slots:** a command first takes a database slot, then a computing slot, then a connection. The computing slot is given back after the core has run, so writing and `COMMIT` do not hold it. The number of computing slots follows the number of cores.

   **Note (2026-12-23, #112; decided during the implementation, reported to the owner in the pull request of #112):** without a setting, 60 % of the connections are database slots, so 12 of 20, and a smaller pool needs no second setting. A start has no row to lock, so it computes before it takes a connection.

   **Note (2026-12-24, #112; decided during the implementation, reported to the owner on 2026-12-24):**
   - The computing slot is given back only when there is room to write the result, not as soon as the core has run. So at most as many results as there are computing slots wait for room.
   - `Cancel` takes no computing slot, because it evaluates nothing, and one more database slot is only for it. Only a definition that is not in the cache needs a computing slot.
   - The computing slot is still held while a command takes its connection, locks and loads. With PostgreSQL on another machine, this may limit how many commands a node can run; #134 measures it. Taking the slot later would mean waiting for a core with the instance locked.
   - Four commands at a time can load a definition, before they have a slot. Waiting commands do not keep their definitions.
6. **Memory:** all loaded variables of a node share a budget. The size is known from the locked row, before anything is loaded. Without room, the command gives back everything and tries again.

   **Note (2026-12-23, #110; decided during the implementation, reported to the owner in the pull request of #110):** the row has two sums, the size as ADR-0059 counts it and the length of the variables as JSON text. The budget counts the memory that is computed from both. Loading stops with an error if the variables are larger than recorded, so a later version may count a variable as smaller, but never as larger. `Cancel` loads no variables, so it needs no room. It works with every damaged row: the history leaves out an element that the definition does not know, and the log says so.

   **Note (2026-12-23, #112; decided during the implementation, reported to the owner in the pull request of #112):**
   - A command that found no room gives back everything, waits in a queue for exactly the room that it needs, and keeps this room for its next attempt. Otherwise, small instances could overtake a large one until its deadline. Nobody who holds a slot waits for this room, so there is no deadlock.
   - The budget is also the most that loading one instance may need. A command that would leave more fails, unless the instance needed as much before. With 64 MiB, an instance can have about 6 MiB of plain text, and less if its JSON is longer than its text. The limit of 32 MiB (ADR-0065) therefore needs a budget of 320 MiB.
   - An instance that needs more than the budget, because somebody has lowered it, gets the whole budget and runs alone.
   - Before it writes, a command reserves the memory for that in a second budget. Whoever has room there waits only for the database.
   - If the definition of an instance cannot be loaded at all, `Cancel` deletes the instance without it, and the log says so.

   **Note (2026-12-24, #112):** the owner confirmed on 2026-12-23 that about 6 MiB of variables per instance is the default. The rest was decided during the implementation, reported to the owner on 2026-12-24:
   - The budget for writing is half as large again as the one for loading, so 96 MiB by default. Writing variables takes up to almost one and a half times what loading them takes, so with one size for both, writing would lower the limit of 6 MiB.
   - A command that needs more than that to write fails, too. This also counts the texts of tasks, and 512 bytes for each row, so one command can create about 28,000 small variables.
   - A command that needs at most 256 KiB takes nothing from a budget and never waits for it, because the number of database slots limits how many there are. So large instances do not stop small ones.
   - An instance that needs more than twice the budget is not loaded: the error says that this node does not allow it. `Cancel` works.
   - A command waits at most 20 s for room to write and is `Busy` then. It can have locked its instance, and the server ends an idle transaction after 60 s.
7. **Few round trips:** all changes, the history, tasks and jobs are written by one statement.
8. One deadline covers all waiting. A command that has started to compute is finished, also if the client is gone. Time limits of the database end the transaction of a node that has disappeared.
9. Only errors that surely changed nothing are repeated: serialization errors and deadlocks, up to 3 times. If the result of `COMMIT` is unknown, the client is told so.

   **Note (2026-12-24, #112; decided during the implementation, reported to the owner on 2026-12-24):** a command also runs again if its connection turns out to be lost at `BEGIN`. A connection is only tested when it is taken after a second or more without use.
10. Only the engine creates IDs of instances.

## Consequences

- Slow commands and busy instances do not block other instances as long as slots are free, and never block reads.
- The defaults follow the number of cores, but not the memory. A machine with 256 MB needs lower limits for the budgets, for what a command may write and for the cached definitions (plan, feature 6).
- Waiting is not fair between nodes: with many requests for one instance on several of them, one can fail although others that came later succeed.

## Alternatives considered

- **Wait in the database (`FOR UPDATE`):** fair and simple, but every waiting request holds a connection.
- **`NOWAIT`:** the same behavior, but each busy instance is an error in the log of the server.
- **One kind of slot for the whole command:** either the transaction waits for a core, or the cores wait for the database.
- **Compute without a lock and check `revision` when writing:** no long transaction, but parallel paths of one instance would often compute for nothing, and long commands might never win.
- **One worker per instance in memory:** needs a cluster that knows which node owns an instance, against NFR-2.

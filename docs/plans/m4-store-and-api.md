# M4: store, jobs and API – design and feature split

## 1. Goal & scope

Agata deploys a process, runs it in PostgreSQL, hands tasks to workers and answers over HTTP. After a crash, every instance goes on from its last wait state.

| Req | M4 | Later |
|---|---|---|
| DEP-1, DEP-2, DEP-3 | deploy BPMN, versions per key, errors with element and line | forms: M6; DMN: #20; UI |
| DEP-6 | a cache per node | clearing it on other nodes, once definitions can be suspended or deleted |
| ENG-1, NFR-3 | every command is one transaction | – |
| ENG-5 | external tasks and user tasks as rows | receive tasks: M5; forms and claiming: M6 |
| ENG-10 | jobs behind async boundaries | timers: M5 |
| VAR-1, VAR-2 | storing, and JSON for clients | files (VAR-3), encryption (VAR-5) |
| JOB-1 to JOB-7 | acquire, lease, retry, priority, limits | incidents (part of JOB-5): M6 |
| EXT-1 to EXT-3 | fetch and lock, long polling, complete, failure, extend, unlock | BPMN errors: M5; filters on variables, gRPC, SDKs |
| API-1 to API-4 | `/api/v1` with OpenAPI, paging, problem details, idempotency keys | `/engine-rest`: M7; events: M6 |
| HIS-2 | instances, elements, warnings | everything else in history: M6 |
| NFR-1, NFR-2 | measured with one and two nodes | – |
| NFR-15 | limits for requests, instances and parallel work | – |

**Out of scope:** timers, messages, subprocesses (M5); incidents, retention, forms, claiming, changing variables from outside, suspending (M6 or later); sign-in, tenants, `/engine-rest` (M7). `tenant_id` stays `NULL`. A process with a DMN decision is refused at deployment (#20).

## 2. Design

### 2.1 Where the code lives

| Part | Crate | Contents |
|---|---|---|
| SQL and row types | `agata-store-pg` | one function per statement; knows no engine types |
| Runtime | `agata_engine::runtime` | maps rows to the core and back, command shell, cache, jobs, external tasks |
| Services | `agata_engine::services` | deploy, start, complete, query: used by REST, later by MCP (#56) and `/engine-rest` |
| HTTP | `agata-server` | JSON, errors, limits, OpenAPI; no SQL |

SQL is written with `sqlx::query` and bound parameters. The macros that check SQL at build time need a database or generated files for every build; instead, every statement has a test against a real PostgreSQL.

### 2.2 One command, step by step

1. Wait for one of the command slots (section 2.7). Nothing else is held while waiting.
2. `BEGIN`, then `SELECT … FROM process_instance WHERE id = $1 FOR UPDATE NOWAIT`. If the row is locked: roll back, give back connection and slot, wait 5 to 200 ms with jitter, try again. After 5 s the client gets `503 instance-busy`. A job is put back instead.
3. Check what the command is for: the job still belongs to this node, or the external task to this worker.
4. Load elements and variables; get the definition from the cache.
5. Run `core::execute` on a blocking thread, so that a long command does not stop the async threads.
6. Write `Changes`, the history, tasks and jobs with one statement per table (`UNNEST`), raise `revision`, `COMMIT`.
7. After the commit, report new jobs and tasks (section 2.5).

- The command runs in a task of its own: a client that hangs up does not stop it halfway.
- An error of the core rolls everything back. The client gets it; a job counts it as a failed attempt.
- Serialization errors and deadlocks (`40001`, `40P01`) are repeated up to 3 times. If the connection breaks during `COMMIT`, the result is unknown: nothing is repeated, the client gets `503` and can use its idempotency key.
- **Lock order:** instance first, then its tasks and jobs. Fetching tasks and acquiring jobs lock only those rows, with `SKIP LOCKED`, and never wait for an instance.
- Every connection has `idle_in_transaction_session_timeout` and `statement_timeout` (30 s), so a node that disappears does not keep an instance locked.
- The engine creates the ID of every instance (UUIDv7). No API and no library function accepts one, so an ID is never used twice.

### 2.3 Definitions (ADR-0063)

- `process_definition.compiled` holds the `CompiledProcess` as JSON and is authoritative. The XML stays in `resource`, for the diagram and for deploying it again. So a topic never changes after the deployment, and a stricter parser does not touch deployed processes.
- Expressions are compiled from their source when the definition is loaded (ADR-0036). One that a newer version refuses does not stop the definition: only evaluating it is an error.
- The cache keeps definitions up to 64 MiB of stored bytes per node and drops the one unused for longest. Several commands that need the same definition load it once. Definitions do not change, so in M4 nothing has to be cleared; "the latest version" is always asked of the database.
- A deployment is all or nothing. One advisory lock per schema puts deployments in a row, so versions have no gaps or conflicts. No executable process, or one key twice, is an error.

### 2.4 Schema changes

New migrations only. No version of Agata has ever written these tables, so unused columns can go at once.

| Table | Change | Why |
|---|---|---|
| `element_instance` | `kind` (`async_before`, `async_after`, `join`, `external_task`, `user_task`) replaces `state`; new `flow_id` | kind and flow of a boundary |
| `element_instance` | `join_arrivals` stays: BPMN IDs in the order of arrival | readable, and independent of the model's index |
| `external_task`, `user_task` | `id` is the ID of the element instance, `element_instance_id` goes; new `not_set text[]` | one wait is one task (ADR-0067); ADR-0061 |
| `user_task` | `form_ref`, `form_binding`, `form_version`, `form_version_tag` | the reference as evaluated |
| `process_instance` | `stuck boolean` | visible before M6 |
| `variable` | `size integer` | sums without loading the values |
| `job` | index and settings after measuring | hot table |
| `idempotency_key` | key is (`principal`, `key`); new `operation`, `request_hash` | two users may choose the same key |
| `hist_element_instance` | `state` also `canceled` | terminate and cancel |
| `hist_warning` | new, partitioned like the others | warnings of conditions, mappings and fields |

- The core counts at least 64 bytes for each token at a join, but an ID can be 255 bytes long. It will count the length of the ID.
- On loading, `by_id` and `flow_by_id` turn IDs into indexes. An unknown ID, kind or type is the error `damaged-state`, never a panic.
- **Dates:** `jiff-sqlx` maps `timestamptz`. PostgreSQL keeps microseconds; nanoseconds are cut off.

### 2.5 Jobs (ADR-0066)

- Every new async boundary gets a job in the same transaction. The core returns it as `Changes::jobs`, because priority and retry cycle can be expressions. The job goes with its boundary.
- Acquisition as in ADR-0014, only for free slots and only for kinds of jobs that this version knows. The lease is 60 s. All times in the tables for jobs and locks come from the clock of the database, so nodes with wrong clocks do not matter. The time of a step still comes from `Clock`.
- The job is deleted in the transaction of its command: its effect happens once, even if two nodes run it.
- **Failure:** a second transaction stores the error, takes one attempt away and sets the next time. A lease that has run out counts as a failed attempt, so a job that brings nodes down is stopped, too.
- **Retry cycle:** `R3/PT5M` is 3 attempts, `PT1M,PT10M` is 3 attempts with two pauses, as in Camunda 7 (`ParseUtil.parseRetryIntervals`, `DefaultJobRetryCmd`).
- **After the last attempt**, the job stays with `retries = 0` and its error. The API lists it, and setting its retries starts it again. M6 makes it an incident.
- **Waking up:** `NOTIFY` is sent after the commit, bundled per node, not inside the transaction. If a node dies in between, the 5 s poll finds the job.
- `exclusive="false"` is accepted, but jobs of one instance still run one after another (ADR-0013).

### 2.6 External tasks (ADR-0067)

- **Fetch and lock:** one index scan per topic (`LATERAL`), highest priority first, then oldest. The answer contains the visible variables, or only those asked for. It holds at most 16 MiB, but always one task; tasks that do not fit are not locked.
- **Long polling:** up to 60 s. A waiting request holds no connection. New tasks wake one waiting request per topic. Every 5 s, one query per node looks for topics with free tasks, which also finds expired locks. At most 1,000 requests wait per node; further ones get an empty answer at once.
- **Complete, failure, extend lock** need the worker ID of the lock. As in Camunda 7, a worker whose lock has expired can still complete the task until another one has fetched it (`HandleExternalTaskCmd`), but cannot extend the lock (`ExtendLockOnExternalTaskCmd`). **Unlock** needs no worker ID.
- **Failure** sets the retries that the worker sends and the time until the next fetch. At 0, the task is not fetched any more, but is listed, and its retries can be set.

### 2.7 Limits

| Limit | Default | Exceeded |
|---|---|---|
| Database connections per node | 20 | – |
| Commands at the same time per node | 12, of these jobs 8 | wait up to 10 s, then `503` |
| Variables of one instance, counted as in ADR-0059 | 32 MiB | the command fails; making them smaller and `Cancel` always work |
| One request | 16 MiB | `413` |
| Requests being read at the same time per node | 64 MiB | `503` |
| One answer with variables | 16 MiB | fewer entries, and a cursor |
| Tasks per fetch, entries per page | 100 | `400` |
| Error message, error details of a worker or job | 1 KiB, 64 KiB | cut, with a mark |

The remaining 8 connections serve reads, fetching and acquiring, so slow commands do not block them. The listener for `NOTIFY` has a connection of its own. All limits are configurable; more slots than connections is an error at startup.

### 2.8 REST API (ADR-0068)

| Method and path under `/api/v1` | Purpose |
|---|---|
| `POST /deployments` | name and files as JSON; returns definitions and warnings |
| `GET /process-definitions`, `/{id}`, `/{id}/xml` | list (also only the latest), one, its XML |
| `POST /process-instances` | start by key (latest or a version) or ID, with business key and variables |
| `GET /process-instances`, `/{id}` | list by definition, business key, state, stuck; one with what it waits for |
| `GET /process-instances/{id}/variables` | names, types and sizes; values only with `values=plain` or `values=typed` |
| `POST /process-instances/{id}/cancel` | end it |
| `GET /user-tasks`, `/{id}`, `POST /{id}/complete` | also `unassigned=true`: no assignee and no candidates |
| `POST /external-tasks/fetch-and-lock` | section 2.6 |
| `GET /external-tasks`, `/{id}`, `POST /{id}/complete`, `/failure`, `/extend-lock`, `/unlock` | section 2.6 |
| `GET /jobs`, `PUT /jobs/{id}/retries`, `PUT /external-tasks/{id}/retries` | failed work, and trying it again |

- **What does it wait for?** `GET /process-instances/{id}` lists each waiting element with its kind and reason: a worker or user, a job with its last error and next attempt, or a join with the flows that are missing. `stuck` is true if only joins wait. The missing flows are computed from the definition, not stored.
- Tasks show `notSet`: fields that the model has, but whose expression gave nothing.
- **Forms:** a user task returns its form key, or its form reference as it was evaluated. As in Camunda 7, a reference is resolved when somebody opens the form; that comes with the forms in M6. The IDs of definition and deployment are there, so every binding can still be resolved.
- No start user before M7: the API does not accept one, because nobody could check it. `camunda:initiator` is then `null`.

### 2.9 Without sign-in (ADR-0069)

The server listens on `127.0.0.1` by default. With any other address, it starts only if `allow_unauthenticated = true` is set, and logs a warning. It also checks the `Host` and `Origin` headers, so that a website in the browser of the same computer cannot use the API.

### 2.10 What later work needs

- **#55 (CLI):** deployments, start, the lists, error codes, and an idempotency key for starts.
- **#56 (MCP):** the services with their limits and pages, values left out by default, and the reason why an instance waits.
- **M5:** unknown kinds of jobs are left alone by older nodes; `Changes::jobs` takes timers; a scope is another `kind`.
- **M6:** `ended_at` is there, so retention can also be computed for instances that ended before; failed jobs, failed tasks and `stuck` are the source of the incidents.
- **M7:** the principal is part of the idempotency key; services get the caller as a parameter from the start.

## 3. Decisions

All are `Proposed`.

| ADR | Question | Decision |
|---|---|---|
| [0063](../adr/0063-stored-process-definitions.md) | What is stored of a definition? | the compiled process as versioned JSON; it is authoritative |
| [0064](../adr/0064-command-shell.md) | How does a command run against the database? | one transaction with a lock that never waits; limited slots |
| [0065](../adr/0065-variables-in-the-database-and-in-json.md) | How are variables stored and shown? | tags only where JSON has no type; 32 MiB per instance |
| [0066](../adr/0066-job-execution.md) | How do jobs run, fail and wake a node? | clock of the database, an expired lease counts, `NOTIFY` after the commit |
| [0067](../adr/0067-external-task-broker.md) | How do workers get tasks? | rules of Camunda 7; the task has the ID of its element instance |
| [0068](../adr/0068-rest-api-conventions.md) | What do all endpoints share? | JSON only, problem details with codes, cursors, idempotency keys |
| [0069](../adr/0069-server-without-sign-in.md) | How is a server without sign-in protected? | only on this computer, unless allowed explicitly |
| [0070](../adr/0070-history-before-m6.md) | What history does M4 write? | instances, elements and warnings |

## 4. Decisions for the owner

| # | Question | Recommendation and why |
|---|---|---|
| O1 | A process can store who started it in a variable (`camunda:initiator`). May a caller overwrite it by sending a variable of the same name? Camunda 7 allows it. | **Keep it in M4, refuse it from M7 on, when there is a signed-in user.** Until then there is no verified name to protect. Afterwards, a process that checks "not the same person" could be deceived. Models without such a variable in the start do not notice. |
| O2 | There is no sign-in before M7. Who may reach the server? (ADR-0069) | **Only programs on the same computer, unless somebody allows more on purpose.** Otherwise anybody in the network could start and cancel processes. It costs one line of configuration in Docker. |
| O3 | Does an update of Agata change processes that are already deployed? (ADR-0063) | **No.** What was checked at the deployment keeps running the same way. To benefit from a corrected parser, deploy the model again. |
| O4 | How much history before M6? (ADR-0070) | **When which step started and ended, and warnings; no old values of variables.** It answers "where has it been?" and stays cheap. Missing: who changed what. Nobody should use Agata in production before M6. |
| O5 | When does a failed job try again? (ADR-0066) | **3 attempts, after 10 s and after 1 min.** Camunda 7 also has 3, but without a pause, so a short outage uses them up at once. A model can set its own. |
| O6 | How are exact decimals and dates sent to clients? (ADR-0065) | **As text, with the name of the type next to it.** Many languages round long decimals without a sign, and JSON has no dates. |
| O7 | How large may an instance and a request be? | **32 MiB of variables per instance, 16 MiB per request.** Every step loads the variables, so larger ones slow everything down. Files get a store of their own later. |
| O8 | Update the database library `sqlx` to 0.9 now? It needs Rust 1.94 instead of 1.85. | **Yes, before the first store code.** Later it means changing every query. It supports our date library, refuses SQL built from text unless it is marked, and lets two exceptions of the security check go. |
| O9 | Forms and claiming tasks in M4? | **No, in M6 with the Tasks UI.** In M4, a user task can be listed and completed. |

## 5. Features

Each feature is one issue and one pull request. The bullets are the tests that it has to pass. 2 and 3 do not depend on 1. 14 can wait.

| # | Feature | Needs |
|---|---|---|
| 1 | Tests with PostgreSQL, `sqlx` 0.9 | – |
| 2 | Stored form of a definition | – |
| 3 | Variables: stored form, JSON, limit per instance | – |
| 4 | Storing and loading an instance | 1, 3 |
| 5 | Deployment and cache | 1, 2 |
| 6 | Command shell | 4, 5 |
| 7 | Jobs | 6 |
| 8 | External tasks | 6 |
| 9 | History | 6 |
| 10 | HTTP basis; deploy, start, cancel | 6 |
| 11 | HTTP for tasks and jobs | 7, 8, 10 |
| 12 | HTTP queries | 9, 11 |
| 13 | Idempotency keys | 11 |
| 14 | `camunda:jobPriority` | 7 |
| 15 | Crash tests and measurements | 12 |

### Feature 1: tests with PostgreSQL (ADR-0030)

`sqlx` 0.9 and `jiff-sqlx`; a helper that creates a schema per test and drops it; CI on Linux with PostgreSQL 15 and 17. The tests are in files `pg_*.rs` and marked `#[ignore]`, so `cargo test --workspace` needs no database; CI and `CLAUDE.md` get the command that runs them.

- migrations on an empty schema, twice, and by two nodes at once; two schemas in one database
- `timestamptz` and back: years 1 and 9999, microseconds, values with nanoseconds
- CI fails if no database test has run

### Feature 2: stored form of a definition (ADR-0063)

`encode` and `decode` with the format number; `Definition::load`, which keeps expressions with mistakes.

- every fixture and random processes: decoding gives the same process
- committed samples of format 1: the bytes and the decoded process do not change
- an unknown field, a newer format, a wrong index, cut or damaged bytes: an error, no panic
- the deepest mapping that the parser accepts can be stored and read
- an expression that no longer compiles fails only when it is evaluated

### Feature 3: variables (ADR-0065)

The stored form, the plain and the typed JSON form, reading JSON from outside (moved from `agata feel` to the engine), the limit for all variables of an instance in the core.

- every type alone and nested, up to the depth limit; order of keys; keys named like a tag
- numbers: 34 digits, limits of `i64`, `1e300`, `-0.0`; doubles return with the same bits
- U+0000 in texts, keys and names; the same key twice; a type that does not fit its value
- plain JSON and back; `converted` is set exactly if a nested date or decimal became text
- the limit: exactly reached, exceeded by a start, a result and an output; an instance above a lowered limit can shrink and be canceled

### Feature 4: storing and loading an instance (ENG-1)

The migration of section 2.4; `load(id)` and `apply(changes)`; lengths of flow IDs count in the core.

- **the random processes of M3 with the database:** after every command, loading gives `Outcome::state`
- several rounds of one join; boundaries with and without a flow; all fields of both tasks, `not_set` included
- a finished or canceled instance leaves no row in any runtime table
- damaged rows: unknown element, flow, kind, type, arrivals that do not fit

### Feature 5: deployment and cache (DEP-1, DEP-2, DEP-3, DEP-6)
- several files and processes; one with an error stores nothing and reports every diagnostic
- no executable process, the same key twice, a file that is no BPMN, a DMN decision
- 20 deployments of one key at once give the versions 1 to 20
- the cache: loaded once under load, its limit, a definition larger than the cache
- topics of Java delegates stay the same if the parser options change

### Feature 6: command shell (ADR-0064, ENG-1, NFR-3)

Start, complete a user task, continue, cancel; slots, repeating, timeouts.

- two tasks of one instance completed at once: both count, and the join continues once
- the same task completed twice at once: one succeeds, the other is `not-found` or `conflict`
- a locked instance: other instances go on, no connection is held, `503` after the time limit
- as many slow commands as slots: reads, health checks and fetching still answer
- a caller that gives up, a panic in the core, a connection cut before, during and after `COMMIT`

### Feature 7: jobs (JOB-1 to JOB-5, JOB-7, ENG-10)
- async before and after, also at the start event; cancel removes the jobs
- two nodes and 1,000 jobs: each one takes effect once; an expired lease is taken over and counts
- retry cycles: `R3/PT5M`, lists, an expression, `null`, invalid ones at deployment and at run time
- after the last attempt nothing runs; new retries start it again
- a node without `NOTIFY` finds the job by polling; two schemas do not wake each other
- unknown kinds of jobs and definitions with a newer format are left to other nodes
- shutting down finishes running jobs and gives back the others

### Feature 8: external tasks (EXT-1 to EXT-3)
- order by priority and age over several topics, with a plan that uses the index for each one
- 10 workers and 1,000 tasks: no task is locked twice at the same time
- every operation with a wrong worker, an expired lock, a lock that another one took, a finished task
- variables: inputs hide process variables, only the ones asked for, an answer at its size limit
- long polling: woken by the same and by another node, timeout, client gone, too many waiting

### Feature 9: history (ADR-0070, HIS-2)
- the history of the random processes gives the same steps as `Outcome::history`
- passed-through, completed and canceled elements; joins; boundaries have no row
- warnings with their element and expression; the state of an ended and of a canceled instance

### Feature 10: HTTP basis; deploy, start, cancel (ADR-0068, ADR-0069)
- each error code with its status; no error contains a value of a variable
- the committed OpenAPI file fits the code; every route is in it
- start-up is refused on `0.0.0.0` and `[::]` without the permission; foreign `Host` and `Origin`
- bodies that are too large, not UTF-8, not JSON, without a length, or stop halfway
- the quickstart with Docker Compose starts a process

### Feature 11: HTTP for tasks and jobs
- a worker in a script fetches and completes a process with three tasks
- a model error after a task: `422` with element and cause, and the task is still there
- failed jobs and tasks are listed and can be tried again
- a user task without anybody and one with `notSet` can be found

### Feature 12: HTTP queries (API-2)
- pages while entries are added and removed: none twice, none lost that was there all the time
- running, ended, canceled and stuck instances; what each kind of element waits for
- values only if asked for; an answer at its size limit; each filter with a plan on 100,000 instances

### Feature 13: idempotency keys (API-4)

Start, complete a user task, complete an external task.

- the same key again, at once and later: the same answer, one instance
- the same key with another body: `422`; a failed request does not use up its key
- keys are deleted after 24 h

### Feature 14: `camunda:jobPriority` (JOB-6)

On activities and on the process, as value fields, with the rules of ADR-0061 and ADR-0062. Changes ADR-0024 point 4, so it brings its own ADR. Until then all jobs have priority 0 and the parser warns.

- order of execution; activity before process; `null`, a typo, no number.

### Feature 15: crash tests and measurements (NFR-1, NFR-2, NFR-3)
- a process that kills a node at random moments under load: every instance ends, no step is lost, every effect is there once
- **NFR-1:** the three-step process with workers over HTTP, with PostgreSQL on another machine: instances per second, p99 of reads, the share of each step of section 2.2
- **NFR-2:** the same with two nodes

The numbers go into this plan. If the target is missed, the cause gets an issue of its own; settings that can lose data, such as `synchronous_commit = off`, are no solution.

## 6. Deviations

- **Architecture §4 and §5:** `NOTIFY` after the commit instead of with the insert. Measured on 2026-12-23 (PostgreSQL 17 in Docker, 2 cores, 16 connections, one small insert per transaction, two runs of 8 s): 5,800 and 6,400 transactions per second without it, 4,000 and 3,400 with it. ADR-0014 leaves the moment open.
- **ADR-0058 point 4** expects local variables of a user task from M4 on. They come with the Tasks UI in M6; the rule itself stays.
- **ADR-0013** has a path without a lock that uses `revision`. M4 needs none; `revision` is still kept up to date.
- **Camunda 7:** pauses between attempts by default; a mistake in a retry cycle is an error when the job is created, where Camunda 7 falls back to its default; variables sent with a failure are refused, not set (`ExternalTaskEntity.failed` sets them) until M7 needs them; `exclusive="false"` has no effect.

Checked in the sources of 7.24.0 named above, and in `ExternalTask.xml` (which tasks can be fetched) and `JobEntity` (3 attempts).

## 7. Risks and weakest points

1. **Every command loads all variables of its instance.** That is simple and correct, but slow for large instances with many tasks. The limit of 32 MiB bounds it. Loading only what expressions can read is possible later, without changing the schema.
2. **A command holds its transaction while the core computes.** Slots and the reserve of connections protect other requests, but as many slow commands as slots delay all other commands. A separate slot class for slow instances would be the next step.
3. **NFR-1 is open.** 1,000 instances per second with three tasks are about 4,000 commands per second, and as many commits. Known candidates: the number of round trips, and many starts at once that lock the same definition row for their foreign key.
4. **The compiled form is kept for years.** Every change of the model types in M5 has to read format 1. The committed samples find mistakes, but the work remains.
5. **A lock that does not wait is not fair.** Under constant load on one instance, a request can lose again and again until its time is up. Many jobs of one instance, as with multi-instance in M5, may need an order of their own.
6. **Low priorities can starve** if jobs or tasks with a higher one never end, as in Camunda 7.
7. **M4 is large.** After feature 8, the library is usable; after 11, workers are. Each of these is a place to stop.

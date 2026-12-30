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
| JOB-1 to JOB-7 | acquire, lease, retry, limits; priority last | incidents (part of JOB-5): M6 |
| EXT-1 to EXT-3 | fetch and lock, long polling, complete, failure, extend, unlock | BPMN errors: M5; filters on variables, gRPC, SDKs |
| API-1 to API-4 | `/api/v1` with OpenAPI, pages, problem details, idempotency keys | `/engine-rest`: M7; events: M6 |
| HIS-2 | instances with their final variables, elements, warnings | everything else in history: M6 |
| NFR-1, NFR-2, NFR-15 | measured with one and two nodes; limits for requests, instances and parallel work | – |

**Out of scope:** timers, messages, subprocesses (M5); incidents, retention, forms, claiming, changing variables from outside, suspending (M6 or later); sign-in, tenants, `/engine-rest` (M7). `tenant_id` stays `NULL`. A process with a DMN decision is refused at deployment (#20), and until feature 10 also one with an async boundary.

## 2. Design

### 2.1 Where the code lives

| Part | Crate | Contents |
|---|---|---|
| SQL and row types | `agata-store-pg` | one function per statement; knows no engine types |
| Runtime | `agata_engine::runtime` | maps rows to the core and back, command shell, cache, jobs, external tasks |
| Services | `agata_engine::services` | deploy, start, complete, query: used by REST, later by MCP (#56) and `/engine-rest` |
| HTTP | `agata-server` | JSON, errors, limits, OpenAPI; no SQL |

SQL is written with `sqlx::query` and bound parameters. The macros that check SQL at build time need a database or generated files for every build; instead, every statement has a test against a real PostgreSQL.

### 2.2 One command, step by step (ADR-0064)

1. Wait for a database slot, then for a computing slot. Only the turn in the queue of a locked instance, room in the memory budget and the definition can be held meanwhile (the order is in `runtime/shell.rs`).
2. `BEGIN` (`READ COMMITTED`), lock the instance and read the size of its variables. If the row is locked, or the memory budget has no room: roll back and give everything back. Try again after 5 to 200 ms, one command per instance and node at a time, or as soon as there is room.
3. **In a new statement**, lock the job or external task with a check of its owner, and load elements and variables.
4. Run `core::execute` on a blocking thread, then give back the computing slot. If there is no room to write the result, roll back, give everything back, and compute again as soon as there is room.
5. Write changes, history, tasks and jobs in one combined statement, and `COMMIT`. Only warnings need one more.
6. After the commit, report new jobs and tasks to all nodes.

- That is 5 round trips instead of about 12 with a statement per table. The definition is usually in the cache.
- **One deadline:** a request has 10 s for steps 1 to 3 together; then `503 busy`. A command that has started to compute is finished, also if the client hangs up. A job is put back instead.
- An error of the core rolls everything back. The client gets it; a job counts it as a failed attempt. The exception is `NotCompiled` (feature 6).
- If the connection breaks during `COMMIT`, the result is unknown. Nothing is repeated, and the client gets `503 unknown-result`; an idempotency key makes repeating safe.
- **Lock order:** instance first, then its tasks and jobs. Fetching and acquiring lock only those rows, with `SKIP LOCKED`, and never wait for an instance.
- Only the engine creates IDs of instances (UUIDv7). No API and no library function accepts one, so an ID is never used twice.

### 2.3 Definitions (ADR-0063)

- `process_definition.compiled` is authoritative: the `CompiledProcess`, the FEEL text of each translated JUEL expression, and the default time zone at the deployment, as JSON. The XML stays in `resource`, for the diagram and for deploying it again.
- The document is written with the names of the model types: `camelCase`, enums tagged with the name of their variant, defaults left out. One element and one expression:
  ```json
  {"id": "Task_1", "behavior": {"userTask": {"assignee": 0}}, "async": {"before": true}, "offset": 194, "line": 2}
  {"dialect": "juel", "source": "${user}", "translation": "user", "owner": {"element": 1}, "offset": 234, "line": 2, "column": 108}
  ```
  Expressions, elements and flows are named by their position in their lists. The lookups by ID and the incoming and outgoing flows are not stored, because loading makes them again.
- `compiled_format` is the oldest format that a reader must know. A definition gets a higher number only if it uses something new. Jobs have a copy, so older nodes leave them alone.
- An expression that a newer version refuses does not stop the definition: only evaluating it is an error, `NotCompiled`. The deployment refuses such expressions, so this always means "this node cannot", never "the model is wrong".
- A deployment refuses inclusive and event-based gateways. The parser already does, and they have no stored form. Support for them needs format 3, because format 2 has the async boundaries (#116).
- The cache keeps definitions up to 64 MiB of estimated memory per node (`Definition::memory`), and loads each one once. Definitions do not change, so nothing has to be cleared; "the latest version" is always asked of the database.
- A deployment is all or nothing, and expressions share the limits of their document (`compile_processes`, ADR-0046). A file without an executable process, or one key twice, is an error. Deployments run one after another per schema; waiting ones hold no connection.

### 2.4 Schema changes

New migrations only. No version of Agata has ever written these tables, so unused columns can go at once.

| Table | Change |
|---|---|
| `process_instance` | new `stuck`, `variables_size`, `variables_json_size`: the sums of the two sizes of its variables |
| `element_instance` | `kind` (`async_before`, `async_after`, `join`, `external_task`, `user_task`) replaces `state`; new `flow_id`; index on `parent_id` where it is set. `join_arrivals` stays: BPMN IDs in the order of arrival |
| `external_task`, `user_task` | `id` is the ID of the element instance, `element_instance_id` goes; new `not_set` |
| `external_task`, `event_subscription` | index on `process_instance_id`, for deleting an instance |
| `user_task` | `form_ref`, `form_binding`, `form_version`, `form_version_tag`: the reference as evaluated |
| `variable` | new `size` (`Variable::written`) and `json_size` (`Variable::json_len`, the bytes of `value::text`), to add up without loading |
| `job` | new `compiled_format`, `lost_leases`, `error_code`, `unusable_since`, `put_backs`; an index each for jobs that wait, for suspects and for leases, in place of `job_acquire`; one for priorities (Feature 15) |
| `idempotency_key` | key (`principal`, `key`); new `request_hash`; index on `expires_at`; since #119 `status` and `answer` (text) instead of `response` |
| `hist_element_instance` | `state` also `canceled`; index (`process_instance_id`, `id`); index on `id` for the elements that have not ended, in place of the one on `root_instance_id` |
| `hist_variable`, `hist_warning` | new, partitioned like the others, each with its `_open` partition; no index on `root_instance_id` |

- **Hot tables** (`process_instance`, `job`, `external_task`): a lower `fillfactor` and an earlier autovacuum brought nothing in the short runs of feature 6, so the `fillfactor` keeps its default. Longer runs are not measured (feature 12). `job` and `external_task` are vacuumed earlier (feature 10), because each lock moves a row in the indexes, and `process_instance` and `user_task` as well (#117), because their rows live as short. `lock_expires_at` of external tasks gets no index, so changing a lock stays cheap.
- Each list of the API has an index for the filters that it offers, and for no others.
- The core counts the length of the ID of the flow for each token at a join, and at least 64 bytes, because the row has these IDs.
- On loading, `by_id` and `flow_by_id` turn IDs into indexes. An unknown ID, kind or type is the error `damaged-state`, never a panic.
- **Migrations** run on a connection of their own without `statement_timeout`. Creating the schema happens under the same lock.
- A migration waits at most `deadlock_timeout` and one more second for a table that others use, and tries again after a pause, for a few minutes (#117). So waiting for the table does not block others for long, and an automatic VACUUM ends for it. Each migration locks one table only. It never drops an index in the transaction that has created another one: a command that has locked its row would wait for the new index, and dropping the old one for the command.
- `jiff-sqlx` maps `timestamptz`. PostgreSQL keeps microseconds; nanoseconds are cut off.

### 2.5 Jobs (ADR-0066)

- Every new async boundary gets a job in the same transaction. The core returns it as `Changes::jobs`, because the retry cycle can be an expression. The job goes with its boundary.
- The lease is 60 s, by the clock of the database. The time of a step still comes from `Clock`.
- The job is deleted in the transaction of its command, so its effect happens once, even if two nodes run it.
- **Failure:** a second transaction checks the lease in the same way, stores the error, takes one attempt away and sets the next time. The default is 3 attempts, after 10 s and after 1 min. `R3/PT5M` and `PT1M,PT10M` in a model mean 3 attempts each, as in Camunda 7.
- **Lost lease:** takes no attempt. The job then runs alone on its node, and is stopped only if it loses its lease three times that way.
- **After the last attempt**, the job stays with `retries = 0` and its error. The API lists it, and setting its retries starts it again. M6 makes it an incident.
- **Many jobs of one instance:** a node runs them one after another and does not acquire more of an instance that it is working on. If two nodes meet at one instance, one puts its job back: one update and a pause of 50 to 250 ms, no attempt.
- `exclusive="false"` is accepted, but has no effect (ADR-0013).

### 2.6 External tasks (ADR-0067)

- **Fetch and lock:** highest priority first, then oldest, with an index scan per topic. The answer has the visible variables, or only those asked for. What does not fit into it is not locked, but it always has one task.
- **Long polling** for up to 60 s holds no connection. New tasks wake one waiting request per topic, and that one wakes the next if tasks are left. Every 5 s (`poll_interval`), one query per node looks for topics with free tasks, which also finds expired locks.
- **Complete** takes `variables` and `localVariables`; only conditions and outputs of the task see the local ones (ADR-0058).
- **Failure** sets the retries that the worker sends and the time until the next fetch. At 0, the task is listed as failed, and its retries can be set (feature 11); until then, only its worker can do that, with another failure.

### 2.7 Limits

| Limit per node | Default | Exceeded |
|---|---|---|
| Database connections | 20, and one for `LISTEN` | – |
| Database slots for commands | 12, of these 8 for jobs | wait, within the deadline |
| The other 8 connections | 2 for `Cancel`; 2 for reads, deployments and loading definitions; one each for fetching external tasks, changing their locks and the retries of tasks and jobs, messages, looking for tasks and acquiring jobs, and the health check. Acquiring has one of its own if commands leave at least 9 | wait, within the deadline |
| Computing slots | number of cores, at least 2; jobs leave one free | wait, within the deadline |
| Commands that run or wait | 1,000, and 100 for one locked instance; `Cancel` has 100 more, and 3 for one instance | `503 busy` at once |
| Definitions that are being loaded | 32, of these 2 at once | `503 busy` at once |
| Loading and writing variables | 160 MiB, two and a half times the setting for one instance; commands that need at most 256 KiB do not count | wait, within the deadline |
| Reading and answers until they are received; answers of changes do not count | 64 MiB, one client 48 MiB; a single variable that needs more gets no company | wait 10 s, then `503 busy` |
| Requests from reading until their command or deployment has ended, also without their client, with the memory of parsed variables | 32 MiB, one client 24 MiB | `503 busy` at once; `413` if one alone needs more than 24 MiB |
| Connections | 512, one client 256 | closed at once |
| Cached definitions, by estimated memory | 64 MiB | others are dropped and loaded again when needed |
| Waiting long polls: half of the connections, because each one has a connection | 256, one client 128 | `503 too-many-long-polls` with `Retry-After: 5` |
| Fetches of external tasks at once; one of them works, or more with more connections | 32, one client 8 | wait 10 s, then `503 busy` |
| Changes of locks and retries at once; one of them works | 512, one client 4 | wait 10 s, then `503 busy` |
| Lists and files of definitions at once; they share the places for reads | 512, one client 1 | wait 10 s, then `503 busy` |

| Other limit | Default | Exceeded |
|---|---|---|
| Variables of one instance when a command ends, counted as in ADR-0059 | 32 MiB | the command fails; making them smaller and `Cancel` always work |
| Memory for loading one instance afterwards, and for writing it | 64 MiB for loading, 96 MiB for writing | the same. With 64 MiB, this is the limit that is reached first, at about 6 MiB of plain text |
| One request | 16 MiB | `413` |
| One answer with variables, counted as the bytes that are written | 16 MiB | fewer entries |
| Executable processes in one deployment | 1,000 | `400` |
| Entries per page, tasks per fetch | 100 | `400` |
| Topics of one fetch, names of variables for each topic; all these names together, each with 32 bytes more | 100, 100; 32 KiB | `400` |
| Body of a fetch, or for extending a lock | 256 KiB | `413` |
| Worker ID | 255 bytes | `400` |
| Waiting for a task; lock and pause after a failure | 60 s; 365 days | `400` |
| Error message, error details | 1 KiB, 64 KiB | cut, with a mark |
| Retry cycle; its attempts; one pause | 1,024 bytes; 10,000; 1 s to 365 days | an error at the deployment or when the job is created |
| Retries of a job or an external task | 10,000 | `400` |
| Candidates of all user tasks on a page | 1 MiB, but always one task | fewer entries |
| Name of a user task in a list, name and version tag of a definition | 1 KiB | cut, with `…` |
| Models that a page of user tasks loads for the names | 10, and 2 s for all of them | `name: null` |
| Text of a filter | as the field itself, at most 1,024 bytes by default | `400` |

- The size of a variable (ADR-0059) is not the length of its JSON: a control character counts 1 byte and is written as 6. Answers therefore count what they write (features 8 and 9). For loading, the row of the instance has both sizes, and `LockedInstance::loading_memory` makes the memory from them with measured factors (feature 4).
- **The places for connections** are in `runtime/places.rs`: together they are never more than the connections. With other settings, a quarter of what is left after the single ones is for fetching and the rest for reads. If commands leave fewer than 7, some share a place; the table is there. The limits of commands, the computing slots and the size of the cache can be set in `EngineConfig`; more slots than connections is an error at startup.
- `statement_timeout` is 30 s and `idle_in_transaction_session_timeout` 60 s. The second one leaves room for the longest command (ADR-0059) on a slow machine that shares its core between two computing slots.
- `statement_timeout` counts for each statement, so the command shell (feature 6) needs a total time limit of its own.
- `LISTEN` and these settings need a direct connection or a pooler in session mode, not PgBouncer in transaction mode. After `LISTEN` has reconnected, the node polls once.

### 2.8 REST API (ADR-0068)

| Under `/api/v1` | Purpose |
|---|---|
| `POST /deployments` | name and files as JSON; returns definitions and warnings |
| `POST /process-instances`, `POST /{id}/cancel` | start by key (latest or a version) or ID; end it |
| `GET /process-instances`, `/{id}` | list; one with what it waits for, also after its end |
| `GET /process-instances/{id}/variables` | names, types and sizes, values only on request; after the end, the final ones |
| `GET /user-tasks`, `/{id}`, `POST /{id}/complete` | also `unassigned=true`: no assignee and no candidates |
| `POST /external-tasks/fetch-and-lock`, `POST /{id}/complete`, `/failure`, `/extend-lock`, `/unlock` | section 2.6 |
| `GET /external-tasks`, `/jobs`, `PUT /{id}/retries` | with `failed=true`: what needs help |
| `GET /process-definitions`, `/{id}`, `/{id}/xml` | list, also of one `key` or only the `latest`; one; its XML as a download |

- **What does it wait for?** Each waiting element is listed with its reason: a worker or user, a job with its last error and next attempt, or a join with the flows that are missing. `stuck` is true if only joins wait. The missing flows are computed, not stored. `failed=true` lists instances with failed jobs or tasks, and `stuck=true` stuck ones.
- **Variables in requests:** an unknown field next to `type` and `value` is an error, so a misspelled `type` is not ignored. `converted` is accepted without effect, so an answer with JSON numbers can be sent back. One with `numbers=text` cannot: a text with the type `number` is an error, and a number inside of a `json` value would stay a text. A `decimal` must have the form of a JSON number, so `+.5` and `007` are errors.
- `notSet` names the fields that the model has, but whose expression gave nothing.
- **Forms:** a user task returns its form key, or its form reference as evaluated. As in Camunda 7, a reference is resolved when somebody opens the form (M6). The IDs of definition and deployment are there, so every binding can still be resolved.
- No start user before M7: the API does not accept one, because nobody could check it. `camunda:initiator` is then `null`.

### 2.9 What later work needs

- **#55 (CLI) and #56 (MCP):** services with pages and limits, stable error codes, values only on request, the reason why an instance waits, and the final variables.
- **M5:** older nodes leave unknown kinds of jobs and higher formats alone; `Changes::jobs` takes timers; a scope is another `kind`.
- **M6:** retention can be computed from `ended_at`; failed jobs, failed tasks and `stuck` are the source of the incidents.
- **M7:** services get the caller as a parameter from the start; the principal is part of the idempotency key.

## 3. Decisions

All were accepted by the project owner on 2026-12-23.

| ADR | Question | Decision |
|---|---|---|
| [0063](../adr/0063-stored-process-definitions.md) | What is stored of a definition? | the compiled process as versioned JSON, with translations and time zone; it is authoritative |
| [0064](../adr/0064-command-shell.md) | How does a command run against the database? | one transaction that never waits for a lock, few round trips, limited slots and memory |
| [0065](../adr/0065-variables-in-the-database-and-in-json.md) | How are variables stored and shown? | tags only where JSON has no type; clients get plain JSON with a type |
| [0066](../adr/0066-job-execution.md) | How do jobs run, fail and wake a node? | failures and lost leases count separately; `NOTIFY` after the commit |
| [0067](../adr/0067-external-task-broker.md) | How do workers get tasks? | rules of Camunda 7; the task has the ID of its element instance |
| [0068](../adr/0068-rest-api-conventions.md) | What do all endpoints share? | JSON only, problem details with codes, opaque cursors, idempotency keys |
| [0069](../adr/0069-server-without-sign-in.md) | How is a server without sign-in protected? | only on this computer, unless allowed explicitly |
| [0070](../adr/0070-history-before-m6.md) | What history does M4 write? | instances, their final variables, elements and warnings |

## 4. Decisions for the owner

The owner accepted all recommendations on 2026-12-23.

| # | Question and options | Recommendation and consequence |
|---|---|---|
| O1 | A process can store who started it in a variable (`camunda:initiator`). May a caller overwrite it by sending a variable of the same name? **(a)** Yes, as in Camunda 7. **(b)** No. **(c)** Yes until sign-in exists (M7), then no. | **(c).** Until M7 there is no verified name to protect. Afterwards, a process that checks "not the same person" could otherwise be deceived. From M7 on, a start that sends such a variable gets an error, unlike in Camunda 7. |
| O2 | There is no sign-in before M7. Who may reach the server? **(a)** The whole network. **(b)** Only programs on the same computer, unless somebody allows more on purpose. | **(b).** With (a), anybody in the network could start and cancel processes. (b) costs one more setting when Agata runs in Docker or on a server. |
| O3 | May an update of Agata change processes that are already deployed? **(a)** No: they keep the form in which they were checked. **(b)** Yes: they are read again from the model with every update. | **(a).** With (b), an update could stop or change a running process. With (a), a model has to be deployed again to use a corrected parser. Corrections in the FEEL functions themselves still reach all processes. |
| O4 | How much history does M4 keep, before the full history of M6? **(a)** None. **(b)** When each step started and ended, warnings, and the variables as they are at the end. **(c)** Everything. | **(b).** The result of a finished process is not lost, and it stays cheap. Missing until M6: older values during the run, and who changed what. Nothing is deleted automatically before M6. |
| O5 | Update the database library `sqlx` to 0.9 now? It needs Rust 1.94 instead of 1.85. **(a)** Now. **(b)** Later. | **(a).** Now almost no code uses it; later, every query has to change. Two exceptions of the security check go. Whoever builds Agata needs a Rust version from 2026. |

## 5. Features

Each feature is one issue and one pull request. The bullets are the tests that it has to pass. 1, 2 and 3 can start at once; the others follow in order. Workers can use Agata after feature 9. 13 to 15 can wait.

### Feature 1: tests with PostgreSQL (ADR-0030)
`sqlx` 0.9 and `jiff-sqlx`; a schema per test; CI on Linux with PostgreSQL 15 and 17. The tests are in files `pg_*.rs` and marked `#[ignore]`, so `cargo test --workspace` needs no database; CI and `CLAUDE.md` get the command that runs them.
- migrations: on an empty schema, twice, by two nodes at once, in two schemas of one database, longer than the `statement_timeout`
- `timestamptz` and back: years 1 and 9999, microseconds, values with nanoseconds
- CI fails if no database test has run

### Feature 2: stored form of a definition (ADR-0063)
- every fixture and random processes: decoding gives the same process; the bytes of committed samples do not change
- a process without new features keeps the lowest format; an unknown field, a higher format, a wrong index and cut bytes are errors, no panic
- the deepest mapping that the parser accepts can be stored and read
- a stored translation is used even if the translator would now give another one; the zone of the node does not matter
- an expression that no longer compiles fails only when it is evaluated

Measured without a database on 2 shared cores: the order process of the tests takes 4.5 KB, and storing or loading it about 0.05 ms. A process with 1,000 user tasks and 2,000 expressions takes 0.5 MB, 6 ms to store and 8 ms to load. A loaded definition takes about three to five times its stored size in memory, so the cache of 64 MiB has room for thousands of normal definitions.

### Feature 3: variables (ADR-0065)
The stored form, the JSON of clients (reading moves from `agata feel` to the engine), the limit per instance in the core.
- every type alone and nested, up to the depth limit; order of keys; keys named like a tag
- numbers: 34 digits, limits of `i64`, `1e300`; doubles return with the same bits, except that `-0.0` becomes 0
- U+0000 in texts, keys and names; the same key twice; a type that does not fit its value
- plain JSON and back; `converted`; `numbers=text`, also nested
- the limit: exactly reached, exceeded by a start, a result and an output; an instance above a lowered limit can shrink and be canceled

### Feature 4: storing and loading an instance (ENG-1)
The migration of section 2.4; loading, and the combined statement for changes. Lists of candidates and arrivals go in as `jsonb` for each row, because `UNNEST` flattens arrays.
- **the random processes of M3 with the database:** after every command, loading gives `Outcome::state`
- several rounds of one join, arrivals in order; boundaries with and without a flow; all fields of both tasks
- a finished or canceled instance leaves no row in any runtime table
- **a `Cancel` of 10,000 waiting elements among 100,000 other instances** uses an index for every table
- damaged rows: unknown element, flow, kind, type, arrivals that do not fit, a value where the kind has none
- `Cancel` needs no variables, and works with every damaged row and with a variable deeper than the limit of the node
- one plan for all numbers of rows reads each list of changes once, also in a large instance
- the memory for loading, with texts that JSON writes longer than they count

Done in #110. Loading and writing are one statement each. A write also checks that it has changed as many rows as expected. For feature 6:
- The budget counts `loading_memory`, which is several times the size of the variables. Its default and the one for the variables of an instance have to be chosen together.
- Dropping a `Transaction` of `sqlx` frees the lock only when the connection is used again, so the shell has to roll back explicitly.
- Errors show only the message of PostgreSQL. The log also needs its error code (SQLSTATE).
- Names of tasks are not stored yet: the core does not evaluate them.
- What can be stored can be loaded again: a command fails if `loading_memory` of the new sizes is above a maximum, which is not above the budget.
- Writing needs a known amount of memory, too, reserved before `store`.
- Each command computes the length of all its variables as JSON: measure it. Also measure `lz4` for large values, but do not require it.

### Feature 5: deployment and cache (DEP-1, DEP-2, DEP-3, DEP-6)
- several files and processes; one with an error stores nothing and reports every diagnostic; limits for a whole document
- no executable process, the same key twice, a file that is no BPMN, a DMN decision, an async boundary
- 50 deployments of one key at once give the versions 1 to 50, and other requests still get a connection
- the cache: loaded once under load, its limit in estimated memory, a definition larger than the cache (used, but not kept)
- an inclusive or event-based gateway, also from a parser that would accept it
- a stored definition with an expression that this node cannot compile: it is loaded and cached, and the log names the definition and the element once
- a definition with a tenant is refused until tenants exist, because nothing writes `tenant_id` before
- a stored definition that cannot be loaded, also because of an unknown time zone: other definitions still work

Done in #111, without a migration. For later features:
- Loading a definition takes a connection of its own. The command shell (feature 6) should get it before it holds one, or keep enough connections free.
- `Definitions::get` has no deadline of the caller: whoever gives up just drops it. `LoadError::Unusable` tells an unknown format or time zone (this node cannot) from a damaged definition.
- The limits of `DeploymentOptions` and the size of the cache are not in the configuration yet; the server gets them with the endpoints (feature 14 and before).
- Feature 10 removes the error for async boundaries, `unsupported` in `runtime/deployment.rs`.
- `agata check` did not report what only the deployment refuses, such as a DMN decision or no executable process. Since #178 both use `check_model` in `runtime/deployment.rs`.

### Feature 6: command shell and first measurement (ADR-0064, NFR-1, NFR-3)
Start, complete both kinds of tasks, cancel.
- two tasks of one instance completed at once: both count, and the join continues once; the same task twice: one succeeds
- **a command that waited for another one sees the variables that it wrote**
- a locked instance: others go on, no connection is held, `busy` after the deadline
- slow commands in all computing slots, and large instances above the memory budget: reads and health checks still answer
- `NotCompiled` means that this node cannot evaluate an expression: everything is rolled back, a request gets `503` as for an unknown format, and a job is put back with a pause of up to 1 min and without a failed attempt, so another node can take it. It keeps the reason as its error. If no node could run it for a day, it gets `retries = 0`, like after its last attempt, and can be started again. The log names the definition and the element. All other errors of expressions are errors of the model or its data
- a caller that gives up, a panic in the core, a connection cut before, during and after `COMMIT`
- **measured:** starts and completions per second, and the time of each step. The measurement with PostgreSQL on another machine is #134, before feature 8. If the target of NFR-1 is out of reach, that is solved there and not after the API
- compiling a deployment and loading a definition count in the computing slots

Done in #112. `Engine::commands` starts, completes and cancels; the server has no endpoint and no settings for it yet. For later features:
- Feature 7 writes the history in the statement of `store_rows` (`write_statement` in `agata-store-pg`), and counts it in `Sizes::written`.
- Feature 8 counts the variables of a request in the limit for requests.
- Feature 9 locks the external task in `Node::prepare`, right after the instance, and checks its worker. Until then, `complete_external_task` checks nobody. Feature 10 does the same for a job, and gives `ContinueAsync` a method.
- `CommandError::Busy`, `NotCompiled` and `TooLargeForNode` put a job back without an attempt.
- The budget counts loaded variables and writing. The memory for computing is limited separately, by `max_written` and the number of computing slots.
- Feature 7 also has to keep `Outcome::history`, which `Node::compute` drops for now.
- **A machine with 256 MB** needs its own settings, because with the defaults, loading and writing (160 MiB), cached definitions (64) and computing (`max_written`, 64 for each of two slots) are too much together. For example, 32 MiB for commands, 16 for the cache and 8 for `max_written` can need up to about 80 + 16 + 2 × 8 MiB, and 3 for small commands. An instance can then have about 3 MiB of plain text. This is calculated, not measured, and leaves room for the 32 MiB for requests of feature 8.

**Measured** with `examples/measure.rs`, release build, a small machine with 2 cores and PostgreSQL 17 on the same one, 5 small variables, 15 s for each number, two or three runs. This says nothing about NFR-1, which has 8 cores and PostgreSQL on another machine: #134 measures that.

| 32 callers | instances/s | commands/s | median, p99 |
|---|---|---|---|
| only starts, first version | 320 to 334 | the same | 90 ms, 200 to 230 ms |
| only starts, after #112 | 518 to 607 | the same | 49 to 57 ms, 109 to 144 ms |
| three external tasks each, first version | 73 to 79 | 293 to 316 | 90 ms, 210 to 270 ms |
| three external tasks each, after #112 | 111 to 125 | 442 to 498 | 58 to 65 ms, 132 to 164 ms |

One completion alone: connection 0.01 to 0.05 ms, `BEGIN` 0.3 to 0.4, lock 0.3 to 0.4, load 0.4, core 0.02, write 1.4 to 1.7 (2.0 to 3.1 before), `COMMIT` 0.5 to 0.6. The three tasks include one query for each task, in place of the worker that fetches it.

- **What has changed:** `agata_store_pg::begin` uses generic plans, because planning was about half of the time of the write statement, and makes PostgreSQL avoid reading whole tables, because a connection keeps the plans that it has made for empty ones. A connection that was in use less than a second ago is not tested again when it is taken. The `ping` when it is given back stays: it removes connections that are broken.
- **Where commands wait:** with 32 callers for 12 database slots, 33 to 43 ms of 53 to 70 ms are waiting for a database slot. Waiting for a computing slot takes 0.05 ms for starts and 4 to 5 ms with tasks, because a completion holds it while it locks and loads. With PostgreSQL on another machine, this part grows with the time of a round trip, so #134 has to look at it.
- The largest single step is still the statement that writes. Not the disk: `synchronous_commit = off` changed nothing in the first version.
- **Statement shapes (#135):** the statement has only the parts that a command needs, in 16 fixed shapes: new or existing instance, with or without external tasks, user tasks and variables. Measured on the same machine, eight runs of each version in turns, mean (lowest to highest):

  | | one statement | shapes | change |
  |---|---|---|---|
  | only starts, commands/s | 497 (447 to 533) | 659 (618 to 703) | +33 % |
  | three external tasks each, commands/s | 423 (396 to 460) | 491 (448 to 528) | +16 % |
  | write step of one completion alone | 1.60 ms (1.36 to 1.74) | 1.15 ms (1.03 to 1.28) | −28 % |

  The second row includes the start of each instance. Calculated from both rows, completions alone gain 12 to 13 %, including the query that finds the task. The machine was slower in this series than in the table above, so only the runs taken in turns can be compared. The issue asks for a gain of at least 15 %. That is read as starts and completions together, so the shapes stay (decided during the implementation, reported to the owner on 2026-12-24).
  - Each connection keeps the plans of the shapes that it has used, at most 16. Few models need all of them. A small machine should have fewer connections.
  - Feature 7 adds the history as one more part at the marked place in `write_statement`. If every command writes history, the number of shapes stays the same; a flag of its own would double it.
- A lower `fillfactor` and an earlier autovacuum made no difference in runs of 15 s, so there is no migration for them.
- Not measured: `lz4` for large values.

### Feature 7: history (ADR-0070, HIS-2)
- the history of the random processes gives the same elements and end states as `Outcome::history`
- final variables: completed, canceled, started and ended in one command; no variables of tasks
- warnings, and fields that were not set, also after the task has ended
- final variables of a command that ends the instance are not checked against the limit per instance, so they can be larger

Done in #113. The decisions of the implementation are notes in ADR-0070 and ADR-0064. For later features:
- Features 8 and 11: a missing row and an element that stays `active` in an instance that has ended are possible, so the end of the instance decides. The names of elements are not stored; they are in the definition.
- Feature 10: an async boundary has no entry. An instance that was canceled there shows where it was only by its last element that has ended.
- M6: `hist_element_instance`, `hist_variable` and `hist_warning` have no index on `root_instance_id`. Setting `removal_time` for a tree starts with its instances in `hist_process_instance`.
- M6: `CREATE TABLE ... PARTITION OF` takes an `ACCESS EXCLUSIVE` lock on the partitioned table and on its `_open` partition, so it needs a short `lock_timeout` and repetition. The `_open` partitions need autovacuum settings of their own.
- VAR-5: `hist_variable` needs an `encrypted` flag, too.
- **What a `Cancel` writes:** the end of the instance, one row for each variable of the instance scope, copied by PostgreSQL, and one update for each element that waits.

**Measured** like the shapes of feature 6, on the same kind of machine: eight runs of each version in turns, 10 s for each number, 32 callers, mean (lowest to highest):

| | without history | with history | change |
|---|---|---|---|
| only starts, commands/s | 677 (605 to 707) | 590 (535 to 666) | −13 % |
| three external tasks each, commands/s | 472 (427 to 506) | 427 (364 to 458) | −10 % |
| write step of one completion alone | 1.15 ms (0.94 to 1.25) | 1.40 ms (1.32 to 1.68) | +22 % |

- Inside PostgreSQL, adding an element and ending one take about 0.06 ms each, as much as a row of `element_instance`.
- Writing directly to the open partitions instead of the partitioned tables gave no clear gain in five runs, so the statements name the tables.
- The numbers are from before the index for elements that have not ended. Four runs of each version in turns showed no clear change with it (write step 1.10 and 1.11 ms).

### Feature 8: HTTP basis (ADR-0068, ADR-0069)
Deploy, start, cancel, complete a user task, one instance with its variables.
- each error code with its status; no error contains a value of a variable
- the committed OpenAPI file fits the code, and every route is in it; an `Idempotency-Key` is refused until feature 13
- start-up on `0.0.0.0` and `[::]` without the permission; foreign `Host` and `Origin`; the UI on :5173
- bodies that are too large, not UTF-8, not JSON, without a length, or stop halfway
- the quickstart with Docker Compose starts a process
- requests are parsed on a blocking thread, and the memory budget covers the parsed variables, not only the text
- answers stop at the bytes that are really written

Done in #114. The decisions of the implementation are notes in ADR-0064, ADR-0068 and ADR-0069; the interface is described in `docs/api.md`. For later features:
- **Every route** is in the list `routes()` in `crates/agata-server/src/api/mod.rs`. A test compares it with the OpenAPI file, which `OPENAPI_UPDATE=1 cargo test -p agata-server --lib` writes.
- **Reads** go through `Services` in the engine, which get the caller as a parameter (M7). Their places for connections are in section 2.7.
- **Feature 9:** the server speaks HTTP/1.1 only, so every waiting long poll holds a connection. 1,000 of them do not fit into 512 connections, and 256 for one client; decide there.
- **Feature 13:** `refuse_idempotency_key` is the place where the header is refused.
- **Memory and connections:** waiting belongs to the caller, and work owns everything that it uses until it is done. The rule is in the documentation of `agata_engine::services`; new services take a `guard` for the memory of their caller.
- **IDs in answers** follow the note in ADR-0068.
- **History:** retention comes with M6.
- The limits of HTTP are constants (`Limits`), not settings.

### Feature 9: external tasks with HTTP (ADR-0067, EXT-1 to EXT-3)
- a worker in a script completes a process with three tasks; local variables are seen by conditions and then gone
- 10 workers and 1,000 tasks of several topics and priorities: the right order, no double lock, an index for each topic
- every operation with a wrong worker, an expired lock, a lock that another one took, a finished task
- inputs hide process variables; only the variables asked for; an answer at its size limit, in bytes really written
- long polling: woken by the same and by another node, a second waiting worker, timeout, client gone, too many
- a model error after a task: `422` with element and cause, and the task is still there

Done in #115. The decisions of the implementation are notes in ADR-0066 and ADR-0067; `docs/api.md` has a worker as a script. For later features:
- **Feature 10:** a node has one task that sends messages, one that listens and one that looks for tasks (`runtime/background.rs`). Jobs can add fields to the message; nodes ignore those that they do not know. `poll_interval` in `EngineConfig` is 5 s.
- **Feature 11 (done in #117):** `PUT /external-tasks/{id}/retries` wakes waiting requests, like `unlock` (`Wakes::created`).
- **M5:** a fetch reads the variables of the task and of the instance. Subprocesses add scopes in between.
- **M7:** `/engine-rest` can use the same services. Its `asyncResponseTimeout` may be longer than 60 s there. The filters of a topic that Camunda 7 has (such as the business key, the process definition and variables) are missing.

**Measured** with `examples/measure.rs`, release build, 2 shared cores and PostgreSQL 17 on the same machine, 5 small variables, many waiting tasks, 32 callers that start instances with three tasks and are workers, too. Four runs of each version in turns, 12 s for each number, lowest to highest. The first two columns are from one series, the third one is from another:

| | one index, two places for fetching | two indexes, two places | two indexes, one place (as built) |
|---|---|---|---|
| one task per fetch: tasks fetched and completed per second | 88 to 145 | 149 to 157 | 121 to 134 |
| – median of a fetch, with waiting for its place; of a completion | 187 to 337 ms; 10 to 11 ms | 180 to 184 ms; 10 ms | 218 to 239 ms; 6 ms |
| ten tasks per fetch: tasks completed per second | 268 to 304 | 280 to 325 | 299 to 329 |
| – median of a fetch, with waiting for its place; of a completion | 84 to 655 ms; 29 to 78 ms | 60 to 201 ms; 61 to 68 ms | 407 to 636 ms; 20 to 36 ms |

- **One index or two** (ADR-0067, point 10): the first version was measured again in the second series, with 88 to 156 and 273 to 329 tasks per second.
- **One place or two:** a second one brings about 20 % more with single tasks and nothing with ten. It would take the place from reads, deployments and definitions, or from commands, so there is one by default. More connections bring more places (section 2.7).
- **The statement alone** for one task of 100 topics, with 200,000 tasks: 3 ms if all but 1,000 are locked, and 130 ms with one index.
- One caller alone, before the second index: 3.2 ms for a fetch of one task, 4.2 ms for one of ten, 3 to 4 ms for a completion (median). A fetch has several round trips, whatever its size, so **fetching ten at once does twice the work of single fetches.**
- Runs at other times, with other load on the machine, had 65 to 154 single tasks per second. HTTP is not part of these numbers. They say nothing about NFR-1 (feature 12).

### Feature 10: jobs with HTTP (ADR-0066, JOB-1 to JOB-5, JOB-7, ENG-10)
Async boundaries can be deployed from here on.
- async before and after, also at the start event; cancel removes the jobs
- two nodes and 1,000 jobs, also all of one instance: each takes effect once, and other instances go on meanwhile
- retry cycles: `R3/PT5M`, lists, an expression, `null`, invalid ones at deployment and at run time
- after the last attempt nothing runs; new retries start it again
- **a job that kills its node, next to seven others:** it is stopped, and the others finish with all attempts; a database outage takes none
- a node without `NOTIFY` finds the job by polling; two schemas do not wake each other; unknown kinds and higher formats are left alone
- shutting down finishes running jobs and gives back the others

Done in #116. The decisions of the implementation are notes in ADR-0066. The executor is in `runtime/jobs.rs`, its statements in `agata_store_pg::job`, and `tests/pg_jobs.rs` of the server kills nodes in processes of their own. For later features:
- **Definitions with an async boundary have format 2** (ADR-0063 point 2), the others stay at 1. The stored form looks the same, but older nodes would not create the jobs.
- **Feature 11 (done in #117):** the list of failed jobs has indexes for `retries <= 0`. Setting retries is in `services/jobs.rs`.
- **Feature 12:** nodes that are killed at random, and the `fillfactor` of `job` in long runs.
- **Feature 15 (done in #121):** the priority has an index of its own, and `job_due` stays for the jobs that have waited longest.
- **M5, timers:** a job that is due later needs no message; a node sleeps until the next one that it has seen, and at most for `poll_interval`. Kinds that a node runs are in `KINDS` in `runtime/jobs.rs`.
- **All features:** statements of short transactions that begin with `limit_statements` may read only by index, so that a plan for a small table never reads a large one.
- **M6:** a job with `retries = 0` becomes an incident where `job::fail`, `reclaim` and `put_back_unusable` stop it.
- **JOB-7:** how many jobs a node runs at once is `JobOptions::max_running`. Limits per process and rate limits follow with JOB-7.

**Measured** like feature 9, on the same kind of machine (2 shared cores, PostgreSQL 17 on the same machine, release build, 32 callers, 10 s for each number). Four runs of each version in turns, mean (lowest to highest):

| | before | with jobs | with `fillfactor` 70 for `job` |
|---|---|---|---|
| only starts, per second | 550 (514 to 603) | 555 (538 to 582) | 548 (508 to 572) |
| tasks completed per second, one per fetch | 107 (102 to 110) | 109 (102 to 114) | 107 (102 to 112) |
| tasks completed per second, ten per fetch | 260 (245 to 278) | 264 (246 to 283) | 267 (261 to 280) |
| jobs per second, 2,976 instances with three jobs each that start within 6 to 7 s | – | 185 (172 to 204) | 184 (168 to 193) |
| one instance with three jobs alone, median from the start to the end | – | 28 to 30 ms | 27 to 34 ms |

Measured again on 2026-12-25, with turns that count running jobs, longer pauses of busy instances and reads only by index. Again four runs of each version in turns:

| | first version of the jobs | final version |
|---|---|---|
| only starts, per second | 624 (608 to 635) | 611 (557 to 639) |
| tasks completed per second, one per fetch | 111 (98 to 129) | 113 (103 to 136) |
| tasks completed per second, ten per fetch | 296 (292 to 301) | 301 (286 to 319) |
| jobs per second, 2,976 instances with three jobs each | 154 (93 to 229) | 209 (199 to 227) |
| one instance with three jobs alone, median from the start to the end | 24 to 32 ms | 24 to 33 ms |

Measured once more on 2026-12-25, after the statements were written so that they find each row by its ID, and with turns that remember the last start of a definition: 566 (495 to 604) starts, 114 (101 to 123) and 272 (261 to 291) completed tasks, and 197 (185 to 205) jobs per second, against 561 (532 to 577), 114 (111 to 120), 280 (276 to 284) and 194 (186 to 207) before. So nothing has changed for these.

- So `job` keeps the default `fillfactor`. Leasing a job changes columns that its indexes use, so the new version of the row can never stay on its page without new entries in the indexes.
- With many jobs waiting, a look at them took 4 to 35 ms and brought about three jobs. The two cores were busy all the time.
- Acquiring reads a bounded number of rows, also behind many jobs that are leased, failed or due later; `tests/pg_jobs.rs` of `agata-store-pg` checks the plan.

### Feature 11: lists (API-2)
Instances, user tasks, external tasks and jobs, with their filters.
- pages in both orders while entries come and go: none twice, none lost that was there all the time
- running, ended, canceled, stuck and failed instances; tasks without anybody; what each kind of element waits for
- each filter with a plan on 100,000 instances

Done in #117. The decisions are notes in ADR-0068 (order, cursor, filters) and ADR-0067 (retries). The statements and the rules for them are in `agata_store_pg::list`; `docs/api.md` lists the filters and says how to find what has failed.

**Rows read** for a page of 100 (101 entries, because one more tells whether there is a next page), on 100,000 running and 100,000 ended instances, and 100,000 of each kind of task and job. This is the most of the first and a late page, both orders, and plans made for small tables and for the large ones (`tests/pg_list_plans.rs`, 276 statements). The small tables had 0 to 1,000 instances, also where nothing or everything had failed, one definition had all, or tasks had only candidates, with and without a VACUUM. Each different plan of a statement was tried:

| List and filter | Rows | Pages of 8 KiB |
|---|---|---|
| instances: all / `active` / `completed` / `terminated` | 357 / 303 / 202 / 6 | 834 / 614 / 1,018 / 34 |
| instances of a `definitionId`, or of a `businessKey` that nearly all have | 410 | 1,099 |
| instances of a `definitionKey` with 50 versions: all / one state | 10,501 / 5,352 | 9,847 / 5,352 |
| instances: `failed` / `stuck` | 404 / 9 | 1,220 / 20 |
| user tasks, external tasks: every filter | 202 | 229 |
| jobs: every filter | 202 | 432 |
| filters that match nothing or a few entries | at most 14 | at most 71 |

**What the indexes cost** (2 cores shared with PostgreSQL, 32 callers, four turns of 10 s for each phase, business keys on all instances; mean and range):

| | Before | New indexes, earlier autovacuum |
|---|---|---|
| starts per second | 578 (548 to 608) | 563 (527 to 621) |
| tasks completed per second, one / ten per fetch | 108 (103 to 112) / 273 (253 to 288) | 115 (105 to 122) / 268 (262 to 278) |
| jobs per second | 202 (197 to 209) | 195 (191 to 200) |

- So the difference is smaller than the spread. Inside PostgreSQL alone, creating a user task takes 0.10 ms instead of 0.08 ms, and ending an instance in the history 0.08 ms instead of 0.06 ms. A commit takes about 0.6 ms.
- The migrations take 1.2 to 6.5 s for each table with a million rows. During this time, nobody can write to this table.

For later features:
- **Feature 14:** use the cursor and the page of `api/lists.rs` in the server, and `Services::page` in the engine.
- **Suspended instances:** `state=active` finds everything in `process_instance`. If suspending comes, it needs its own state in this filter.
- **A new way to end an instance** needs its state in `ENDED` in `agata_store_pg::list`, or lists leave it out.
- **M6:** the Tasks UI needs user tasks by candidate, which needs another form of storage. Incidents can start from the partial indexes for `retries <= 0`.
- **M7:** `Services::page` is the one place where a list gets the caller. The filter for permissions must keep the number of rows bounded.
- **A new index that begins with another column than the ID** and ends with the ID must be partial, as in the migrations of #117, or old plans can take it for the primary key (`docs/learnings.md`). A partial index of a list has its first column in the condition, too.

### Feature 12: crash tests and measurements (NFR-1, NFR-2, NFR-3)
- nodes are killed at random moments under load: every instance ends, no step is lost, every effect is there once
- the three-step process with workers over HTTP: instances per second and p99 of reads, with one and with two nodes. The numbers go into this plan
- in long runs, watch `mxid_age(relminmxid)`: starts share a lock on the row of their definition

Done in #118. **The crash test** is `tests/pg_crash.rs` of the server. Two real `agata` processes have 20 s of load from 4 clients that start instances and 8 workers, all over HTTP. At random moments, one node or both are killed, or one is frozen for up to 2 s and then goes on or is killed. Workers forget 3 % of their tasks and are too slow for 2 %. Clients repeat a request with its idempotency key, at any node, until one answers. At the end, the database must have:
- one completed instance for each start, and each of its 11 elements once in the history
- the right sum in a variable to which each of 7 steps adds 1
- the result of each completion that was confirmed, and of none that was refused
- no instance, element, variable, task or job that is left over

One run takes about 30 s. Three of them had 105 to 142 instances, 11 or 12 kills, 1 to 4 freezes and 17 to 40 lost leases. A run of 130 s had 628 instances, 51 kills, 33 freezes and 151 lost leases, and found nothing either. To see that the test can fail, two things were broken on purpose: without the lock on the instance, it failed in each of 4 runs, and with idempotency keys that are not stored, in the only run: three instances too many.

- **Leases** last 60 s, so the test ends those of dead and frozen nodes itself. It does not test the time.
- **Not noticed by this test:** a node that ignores that its lease of a job has ended. The lock on the instance and the deleted row of the job still give one effect. `a_node_that_was_too_slow_changes_nothing` in `pg_jobs.rs` tests that check.
- **Not tested:** a crash of PostgreSQL, and a network that loses packets.

**Measured** with `examples/measure_http.rs` of the server: the process with three external tasks, 32 callers over HTTP that start instances and are workers too, and 4 clients that each read one instance and then pause for 20 ms. The machine has 2 shared cores, with PostgreSQL 17, the nodes and the callers on it. Release build without the web UI, at least 10 s for each number, until the last batch is done, one and two nodes in turns, lowest to highest. **These numbers say nothing about NFR-1**, which asks for 8 cores and PostgreSQL on another machine.

| | one node | two nodes |
|---|---|---|
| instances per second, ten tasks per fetch (4 runs) | 60 to 70 | 55 to 62 |
| reads meanwhile, median / p99 | 9 to 12 ms / 112 to 177 ms | 10 to 16 ms / 212 to 240 ms |
| instances per second, one task per fetch (3 runs) | 26 to 28 | 29 to 31 |
| reads meanwhile, median / p99 | 6 to 7 ms / 72 to 77 ms | 7 to 8 ms / 111 to 119 ms |
| only reads, median / p99 (3 runs, one of them 90 s) | 3 ms / 19 to 35 ms | – |

- A second node brings little here, because both share the same two cores with PostgreSQL. Whether nodes add up needs more machines.
- 90 s instead of 10 s gave the same: 66 instances per second with one node, and 62 with two.

**NFR-4**, on the same machine: 10 starts with a database that is up to date took 33 to 135 ms until the server was ready (medians of four series: 46 to 77 ms), and one with an empty database, including all migrations, 280 to 409 ms. A node that has been idle for 10 s has 9 to 10 MiB of memory (RSS), and 16 to 20 MiB at the end of the load. The size of the image is not measured.

- **`mxid_age(relminmxid)`** grew by about 48 per second in `process_definition`, at about 65 instances per second. PostgreSQL cleans up by itself at 400 million (`autovacuum_multixact_freeze_max_age`), and the table kept its size of 8 KiB.
- **The `fillfactor` of `job`** in long runs is not measured. A difference is not expected, because leasing a job changes columns of its indexes, so the new row cannot stay on its page without new entries there (feature 10).

### Feature 13: idempotency keys (API-4, contract in ADR-0068)
- the same key again, at once and later: the same answer, one instance; also if the task is already gone
- another body: `422`; a failed request does not use up its key; an expired key can be used again; deletion in batches

Done in #119. The decisions are a note in ADR-0068. A request with a key needs three more statements: one read before the command, with a place for reads, and two at the end of the transaction, the limit for waiting and the key. Requests without a key have none. For later features:
- **New commands** get `once` in their service and `Api::once` in their handler. The key has to stay the last statement of the transaction, because another transaction can wait for it.
- **M5, messages:** correlating a message accepts a key, too (API-4).
- **M7:** `Caller::principal` says who owns a key. The server checks what the caller may do before it looks for a stored answer, and the tenant belongs to the owner or to the hash.

### Feature 14: definitions over HTTP
- all versions and only the latest; the XML byte for byte
- the budget for requests that are being read is held until the deployment has ended, because its files stay in memory
- a file name is cleaned before it is the name of a download, and the UI escapes all names of files and processes

Done in #120. The decisions are a note in ADR-0068 (order of the latest versions, cursor, `startable`, download). There is no migration: the primary key and the unique index on key and version answer every filter. The budget of a deployment was held until its end since #114. The UI has to escape names when it shows them (#157, #158).

**Rows read** for a page of 100 of 40,000 definitions, half of them versions of one process: 101 for all and for one `key`, and 202 for `latest`, because it looks up each key and then its latest version. This is the same for the first and a late page, both orders, and plans made for 0 to 1,000 definitions, with and without a VACUUM (`tests/pg_definition_plans.rs`). The memory for reading a file is reserved before it is read (`tests/pg_definition_memory.rs`).

For later features:
- **Tenants (M7):** `latest` and a start by key skip the versions of tenants one by one. With tenants, both need an index that begins with the tenant.
- **Deleting definitions:** a page that would begin after a deleted one is `invalid-cursor` for `key` and `latest`.

### Feature 15: `camunda:jobPriority` (JOB-6)
On activities and processes, by the rules of ADR-0061 and ADR-0062. It changes ADR-0024 point 4, so it brings its own ADR.
- order of execution; activity before process; `null`, a typo, no number

Done in #121. The decisions are in ADR-0075. The migration only adds the index `job_priority`.

**A look for 8 jobs among 200,000**, PostgreSQL 17 in Docker on 2 shared cores, generic plan, median of 40 on a table after a VACUUM. "Tenth" is a look that also takes the job that has waited longest:

| Jobs | before #121 | a look | tenth |
|---|---|---|---|
| all with priority 0 | 2.5 ms, 185 buffers | 5.6 ms, 203 | 6.9 ms, 219 |
| 5 priorities | 2.5 ms, 184 | 6.0 ms, 234 | 8.6 ms, 251 |
| each with another priority | 3.2 ms, 184 | 5.3 ms, 1,592 | 9.2 ms, 1,610 |
| half of them in the future, with 25 higher priorities | 3.3 ms, 196 | 5.7 ms, 373 | 8.4 ms, 398 |
| half of them in the future, with 100,000 higher priorities | 2.2 ms, 197 | 8.2 ms, 1,415 | 7.0 ms, 1,415 |

In the last row, a look goes through about 200 priorities, none of which has a job that is due, and then takes the oldest jobs. Plans that were made for 0 to 1,000 jobs read only by index, too (`tests/pg_jobs.rs` of the store).

**Old index entries** cost about three to four times as many reads as before while a long transaction is open: with 100,000 finished jobs of 5 priorities before 1,000 due ones, 2,500 buffers before #121, 8,400 now and 10,700 in the tenth turn; after a VACUUM 180, 248 and 263.

For later features:
- **M5, timers:** many timers with many different priorities make the last row real. If 200 or more other jobs are due then, the first looks take the oldest ones and not the most important ones. If that matters, more priorities for each look help, or a column for jobs that are due.

## 6. Deviations

- **Architecture §4 and §5:** `NOTIFY` after the commit instead of with the insert. In a small measurement (PostgreSQL 17 in Docker, 2 cores, 16 connections), it cost 30 to 50 % of the transactions per second. ADR-0014 leaves the moment open.
- **ADR-0058 point 4** expects local variables of a user task from M4 on. They come with the Tasks UI in M6; the rule itself stays.
- **ADR-0013** has a path without a lock that uses `revision`. M4 needs none; `revision` is still kept up to date.
- **API-2** asks for sorting. M4 sorts only by creation, in both directions; more comes with the UI that needs it.
- **Camunda 7** (checked in the sources of 7.24.0 that the ADRs name): pauses between attempts by default; a mistake in a retry cycle is an error when the job is created; variables sent with a failure are refused until M7 needs them (`ExternalTaskEntity.failed` sets them).

## 7. Risks and weakest points

1. **NFR-1 is open.** 1,000 instances per second with three tasks are 4,000 commands per second, so 12 slots leave 3 ms for each. Measured with pgbench on 2 shared cores: 248 instances per second with a round trip per statement, 443 with two round trips per command, and 992 starts per second. If 5 round trips are too many, database functions can combine more of them. Settings that can lose data, such as `synchronous_commit = off`, are no solution.
2. **Every command loads all variables of its instance.** That is simple and correct, but slow for large instances with many tasks. Loading only what expressions can read is possible later, without changing the schema.
3. **A command holds its transaction while the core computes.** With slow commands in all computing slots, all other commands wait. Reads do not.
4. **The compiled form is kept for years.** Every change of the model types in M5 has to read format 1. The committed samples find mistakes, but the work remains.
5. **Trying again is not fair between nodes.** On one node, commands for a locked instance wait in a queue. Under constant load from several nodes on one instance, a request can still lose until its deadline.
6. **M4 is large.** After features 9 and 10 there is something usable to stop at.

## 8. Checked by

Two independent checks on 2026-12-23. They led to these changes:
- **Design:** final variables are kept; lost leases no longer use up attempts; format number as the oldest reader; translations and time zone are stored; computing slots and a memory budget; one deadline; workers and the first measurement come earlier; fewer owner decisions.
- **Database:** missing indexes for deleting; lock and load as separate statements; leases checked with a row lock; `SKIP LOCKED` instead of `NOWAIT`; combined writes; idempotency keys written last; `UNNEST` without array columns; poolers and time limits for migrations.

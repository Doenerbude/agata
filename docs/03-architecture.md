# Agata – Architecture (Draft v0.1, 2026-12-21)

Based on `02-requirements.md` and decisions D1–D6. Requirement IDs are given in brackets.

## 1. Overview

```
                ┌──────────────────────────────────────────────────────────┐
  Browser ─────►│ agata-server (single binary)                             │
  (React SPA)   │  ├─ static UI (embedded)                                 │
                │  ├─ /api/v1        native REST + OpenAPI      [API-1]    │
  Workers ─────►│  ├─ /engine-rest   Camunda 7 compat shim      [API-7]    │
  (any lang)    │  ├─ gRPC           worker streaming           [EXT-2]    │
                │  ├─ /events        SSE                        [API-5]    │
                │  ├─ auth (OIDC / API keys)                    [IAM-1..3] │
                │  └─ agata-engine (library)                    [API-8]    │
                │       ├─ core: pure execution state machine              │
                │       ├─ job executor  (SKIP LOCKED + LISTEN/NOTIFY)     │
                │       ├─ external task broker (long polling)             │
                │       ├─ services: repository/runtime/task/history/...   │
                │       └─ agata-store-pg (sqlx)                           │
                └───────────────────────────┬──────────────────────────────┘
                                            │
                                   PostgreSQL ≥ 15
```

All engine nodes are identical and stateless. They coordinate **only** through PostgreSQL [NFR-2]: row locks, `SKIP LOCKED`, leases, `LISTEN/NOTIFY` and advisory locks for singleton tasks. A cluster needs nothing besides PostgreSQL: no ZooKeeper, Raft or message broker.

## 2. Repository layout

```
agata/
├─ Cargo.toml                 workspace
├─ crates/
│  ├─ agata-model/            BPMN/DMN XML → typed, validated model; camunda:/operaton: mapping [DEP-3, DEP-5]
│  ├─ agata-feel/             FEEL lexer/parser/interpreter, JUEL → FEEL translation [ENG-12, ENG-21, DMN-2]
│  ├─ agata-dmn/              decision tables, hit policies, DRG [DMN-*]
│  ├─ agata-script/           sandboxed JavaScript (rquickjs) [ENG-12]
│  ├─ agata-engine/           execution core, job executor, ext-task broker, services [ENG-*, JOB-*, EXT-*]
│  ├─ agata-store-pg/         PostgreSQL persistence + embedded migrations [NFR-5]
│  ├─ agata-server/           `agata` binary: config, HTTP/gRPC, auth, UI hosting, CLI (docs/cli.md, ADR-0076) [API-9, NFR-14]
│  └─ agata-client/           Rust worker SDK [EXT-5]
├─ migrations/                SQL migrations (embedded into agata-store-pg)
├─ web/                       React + TypeScript + Vite SPA [UI-*]
├─ clients/typescript/        TS worker SDK [EXT-5]
├─ deploy/                    Dockerfile, docker-compose, Helm (later)
└─ docs/
```

Dependency direction: `server → engine → {model, feel, dmn, script, store-pg}`, `dmn → feel`. `agata-model` and `agata-feel` have no I/O, so they can be reused (in the CLI, tests or a WASM build for the modeler).

## 3. Execution model

### 3.1 Core idea: a pure core and a transactional shell

The engine core is a **deterministic function**:

```rust
fn execute(state: InstanceState, cmd: Command, ctx: &Ctx /* clock, ids, defs */)
    -> Result<Outcome, ExecutionError> // state, changes, history (ADR-0056)
```

- `InstanceState` holds the process instance row, its active element instances (the token/scope tree) and its variables.
- `Command` is one of `Start`, `ContinueAsync`, `TriggerTimer`, `CompleteExternalTask`, `FailExternalTask`, `ThrowBpmnError`, `CompleteUserTask`, `CorrelateMessage`, `BroadcastSignal`, `ChildCompleted`, `Cancel`, `Modify`, `Migrate`, `Suspend`, … *(A timer is `FireTimer`, a message `ReceiveMessage`. Planned for M5: BPMN errors and ended calls are `ThrowError` and `CallEnded`.)*
- `Outcome` holds the new state, the changes (rows to write, for example a job, an external task, a user task or a subscription; an outbox event; the start of a child instance) and the history events in order.

The core advances tokens until every token is in a **wait state**: a user task, external task, receive task, catch event, async boundary or join. The shell (`agata-engine::runtime`) then writes changes and history in **one PostgreSQL transaction**.

Benefits:
- **Testability**: the core runs without a database, using a fake clock and fixed IDs [NFR-10].
- **Embedding**: the library and the server use exactly the same core [D3].
- **Replay and debugging**: commands can be logged and executed again.

### 3.2 Concurrency rule: one transaction mutates one process instance

1. A command first takes `SELECT … FROM process_instance WHERE id = $1 FOR UPDATE` *(ADR-0064: with `SKIP LOCKED`, and repeated for a few seconds without holding a connection)*. Commands on the same instance therefore run one after another (exclusive jobs, [JOB-4]). Different instances run in parallel without coordination.
2. Anything that affects **another** instance is not applied directly. Instead, a **job** is written in the same transaction. Examples: a child completes and the parent continues; a call activity starts its child; a signal goes to many instances. This prevents deadlocks and keeps lock scopes small, and the transactional outbox keeps it atomic.
3. `revision` on `process_instance` adds optimistic locking for API paths that do not hold a lock. A conflict returns HTTP 409 [API-3].

### 3.3 Element instances (token tree)

`element_instance` contains **only active** entries. Each has a `parent_id`, which is its scope: a process, subprocess or multi-instance body. Completed elements are removed from the runtime and kept in history. The runtime tables therefore stay small and fast, no matter how much history accumulates.

A boundary event refers to its activity with `attached_to`. A command that ends or cancels an element deletes everything in it and attached to it by ID. A boundary event has a row while it waits, with a job of the same ID, and an entry in the history only when it fires. The command that fires a cycle also writes the row and the job of its next repetition *(ADR-0077, ADR-0079)*. The foreign keys do not cascade, so an element that is forgotten is an error (ADR-0081).

A waiting parallel join has one `element_instance` for each round that is not complete. It stores the flows that have arrived (`join_arrivals`, ADR-0057). Inclusive gateways use the reachability analysis that the model crate computes ahead of time.

### 3.4 Variables

- Values are stored as `jsonb` with a type tag (`null`, `string`, `number`, `decimal`, `bool`, `date`, `datetime`, `json`, `bytes-ref`) [VAR-1]. Precision is kept: `decimal` is stored as a string. The entries of a `json` value keep their own tags; a date and time is stored with an offset instead of a zone name (ADR-0048). `agata_engine::variable` converts between these values and FEEL, with the depth limit of ADR-0037 and the size limit of ADR-0048 for stored values.
- The scope is either the instance or an element instance. Lookup goes up the scope chain [VAR-2].
- *(ADR-0065)* The `jsonb` form has tags only where JSON has no type of its own, and all variables of an instance together have a limit.
- Binary data goes into `blob` (or S3 later). The variable only holds a reference [VAR-3].
- Sensitive variables are encrypted with AES-GCM using a key from the configuration, and masked in history [VAR-5].
- Expressions are FEEL. All visible variables form the FEEL context. FEEL results are stored as `number` if that loses nothing, otherwise as `decimal`; times and durations are stored as ISO 8601 strings (ADR-0034).
- The name of a user task is evaluated when the task is created and stored in `user_task.name`, which is `NULL` for a name without an expression. A failure never stops the process: the name of the model applies (ADR-0073).
- A condition must evaluate to `true` or `false`; anything else is an error, and the default flow is not taken (ADR-0036).

### 3.5 Model compilation

At deployment, `agata-model` parses the XML once into a `CompiledProcess`: an index from element ID to node, a flow graph, an expression table (tagged source per ADR-0023; `agata-engine` compiles it into a parallel table and reports errors at deployment, ADR-0036), timer definitions and inclusive-gateway reachability. The result is stored as `process_definition.compiled` (*ADR-0063: versioned JSON that is authoritative over the XML, with the translations of JUEL and the time zone; lookups and the flow lists of the elements are made again when it is loaded*) and cached in memory per node [DEP-6]. Definitions never change after deployment. Only their suspension state and deletion do, and those changes reach other nodes through `NOTIFY agata_definition`.

Camunda compatibility [D1, DEP-5, ENG-21]: the parser treats the `camunda:`, `operaton:` and `agata:` namespaces as the same. JUEL expressions (`${amount > 1000}`) are translated to FEEL source text where a difference in behavior cannot go unnoticed (ADR-0039). In value fields, FEEL starts with a leading `=` (ADR-0023). Whatever cannot be translated causes a warning at deployment, or an error when `strict_expressions` is on; a syntax error (`juel-syntax`) is always an error (ADR-0054). `agata_engine::expr` keeps the FEEL text of each translation for `migrate check`.

### 3.6 Java delegates in migrated models

`camunda:class`, `camunda:delegateExpression` and `camunda:expression` on service tasks cannot run in Rust. The policy is set in the configuration:
- `as-external-task` (default): the task becomes an external task, with the topic taken from the class name (`com.acme.ChargeCard` → topic `com.acme.ChargeCard`). The Java code then runs unchanged as a worker that uses the compatible external-task REST API.
- `reject`: the deployment fails.

Derived topics are `Literal` expressions (ADR-0025).

`agata migrate check` reports this ahead of time [NFR-14].

## 4. Job executor [JOB-*]

**Table `job`.** It holds timers, async continuations, cross-instance hand-offs and batch chunks.

**Acquisition.** Each node runs one loop:

```sql
UPDATE job SET lock_owner = $node, lock_expires_at = now() + $lease
WHERE id IN (
  SELECT id FROM job
  WHERE due_at <= now() AND retries > 0 AND NOT suspended
    AND lock_expires_at IS NULL
  ORDER BY priority DESC, due_at
  LIMIT $n
  FOR UPDATE SKIP LOCKED)
RETURNING *;
```

*(ADR-0066, simplified here: at most one job of each instance and as many as the node can run at once; process definitions take turns among jobs of equal priority. ADR-0075: about every tenth job is the one that has waited longest, whatever its priority. A statement of its own frees leases that have expired.)*

**Wake-up.**
- An insert of a job that is due now (or within the next 5 s) sends `pg_notify('agata_job', '')`. *(ADR-0066: after the commit and bundled per node, because `NOTIFY` makes transactions commit one after another. The payload names the schema.)*
- The loop also sleeps until the next known `due_at`, with a maximum poll interval of 5 s as a safety net.
- A timer start event has one job for each process, that of its latest version, which carries the cycle. First it writes the job of the next repetition, then it starts the instance, in two transactions. `job.repeat_from` is the start of the cycle, and a unique index on the definition and `planned_at` keeps a repetition from being planned twice. `process_definition.removed_starts` counts the starts that were removed. The instance gets its ID when it starts; until then, `job.process_instance_id` is only a key for acquiring *(ADR-0077)*.
- A timer is a job that is due later. Nobody hears of one that is due after the poll interval, because every node looks before *(ADR-0077)*.
- This gives latency in milliseconds instead of Camunda's backoff polling.

**Execution.**
- A Tokio task pool with a semaphore controls concurrency [JOB-7].
- Each job runs `execute(...)` in its own transaction and deletes the job when it succeeds.
- A job for a locked instance (`FOR UPDATE NOWAIT` fails; *ADR-0064: `SKIP LOCKED`*) is released and acquired again after a short delay. No worker thread is blocked while it waits.

**Failure.**
- In a separate transaction, `retries` is decremented, the error is stored and `due_at` is pushed out by the retry policy (ISO `R3/PT5M` or exponential).
- At `retries = 0`, the job creates an incident [JOB-5, INC-1].

**Node crash.** The lease expires and another node takes over the job [JOB-3]. *(ADR-0066: lost leases are counted apart from failed attempts, and such a job then runs alone.)* Delivery is therefore at-least-once, so the shell makes every handler idempotent: the instance revision and the job ID are checked.

**Singleton tasks** (partition maintenance, history cleanup, metrics roll-up) are guarded by `pg_try_advisory_lock`, so only one node runs each of them.

## 5. External task broker [EXT-*]

- The `external_task` table is filled with `topic`, `priority`, `lock_owner`/`worker_id` and `lock_expires_at`.
- **fetch-and-lock** uses the same `SKIP LOCKED` pattern, filtered by `topic = ANY($topics)` and the tenant.
- **Long polling**: a request without results is parked in memory on the node (`topic → Vec<waiter>`). After the commit, `pg_notify('agata', …)` is sent with a hash of the topic. Every node listens, wakes a waiter for that topic, and it tries to acquire again. *(ADR-0066 and ADR-0067: one waiter wakes at a time.)* Timeouts follow the client's `asyncResponseTimeout`; in the native API it is `waitTimeout`.
- **complete / failure / bpmnError / extendLock / unlock** check `worker_id` and the lock. Then they run the matching `Command` on the instance.
- **In-process Rust handlers** (library mode, D3) use the same mechanism through a local worker. The semantics stay identical whether embedded or remote, durability included.
- **gRPC streaming** (S): the server pushes activated tasks over the stream, using the same broker underneath.

## 6. Messages and signals [MSG-*]

- Waiting catch events create `event_subscription` rows (`kind`, `name`, `correlation_key`, instance or definition).
- **Correlate**:
  1. Look up the subscription by `(name, correlation_key, tenant)`.
  2. Lock the target instance.
  3. Run `CorrelateMessage`.
  - If there is no match and `ttl > 0`, the message goes into `message_buffer`, and a new subscription checks the buffer when it is created [MSG-2].
  - `message_id` is unique, which makes correlation idempotent [MSG-5].
  - *In M5 (ADR-0078):* the receiver is found by name, business key, ID and variables, without a lock; `ReceiveMessage` locks its instance and checks again. Exactly one gets the message, none or several are an error, and idempotency keys cover MSG-5. `message_buffer` stays unused until MSG-2.
- **Signals** produce one job per subscriber (fan-out), so a broadcast never holds a lock on many instances.

## 7. History and retention [HIS-*]

- History is written synchronously in the same transaction as the runtime change. Each history level filters which effects are recorded [HIS-1]. *(ADR-0070: M4 writes instances, their final variables, elements and warnings, M6 the rest.)*
- Tables: `hist_process_instance`, `hist_element_instance`, `hist_variable`, `hist_warning`, `hist_variable_update`, `hist_user_task`, `hist_incident`, `hist_job_log`, `hist_external_task_log`, `hist_decision`, `user_operation_log`.
- **Partitioning by `removal_time`** (monthly range partitions) [HIS-4]:
  - While the root instance runs, `removal_time` is `NULL`, so the rows sit in the **DEFAULT partition**. A `CHECK (removal_time IS NULL)` constraint on it means creating new partitions needs no scan.
  - When the root ends, `removal_time = end + TTL(definition)` is set, and a cleanup job updates every row of the tree. This moves the rows into the monthly partition.
  - Retention is then `DROP TABLE hist_…_p2027_03`: no `DELETE` storms and no bloat. A singleton task creates partitions in advance.
  - Trade-off: the rows move once per finished instance. This is the same cost Camunda's removal-time strategy has, but deleting is much cheaper.
- **Outbox** (`outbox`, `bigserial`): every effect relevant for history, SSE or export is written there as well. Readers include the SSE fan-out and later exporters such as Kafka, webhooks and OpenTelemetry [HIS-5, API-5]. Readers read from a stored offset, and processed entries are deleted after a configurable time.

## 8. API layer

- **Native `/api/v1`**: Axum with OpenAPI generated by `utoipa` [API-1].
  - Cursor pagination (`?after=<next>&limit=`) in the order of the IDs, because they are UUIDv7 and sort by time [API-2]. The cursor is opaque and belongs to its filters; every filter has an index (ADR-0068).
  - Problem+JSON errors [API-3].
  - An `Idempotency-Key` header is stored in `idempotency_key` with a 24 h TTL [API-4]: owner, key, hash of the request, status and answer, as the last statement of the transaction of the command (ADR-0068). Every node deletes expired keys in batches.
- **Compat `/engine-rest`** [API-7]: thin adapters onto the same services. Camunda's field names and DTOs (`variables: {x: {value, type}}`), its error format and its paging (`firstResult`/`maxResults`) are replicated. It is built by priority: external-task → process-definition start → message → task → deployment → rest.
- **MCP** [API-10]: an endpoint for AI assistants on the same services and checks as `/api/v1`. Off by default, read-only until M7 (ADR-0051).
- **Without sign-in** (until M7) *(ADR-0069)*: the server only listens on `127.0.0.1`, unless `allow_unauthenticated` is set.
- **Auth** [IAM-*]:
  - OIDC JWT is checked against a cached JWKS. Group and tenant claims are mapped through the configuration.
  - API keys are stored as Argon2 hashes in `api_key` for workers.
  - A built-in user store with password hashing exists for development and small setups.
- **Authorization**: `authorization` rows (grant/revoke/global, user/group, resource type and ID, permission set).
  - They are checked in the service layer.
  - Queries get a SQL filter (`EXISTS` against the authorizations), so lists never leak data [IAM-4].
  - Multi-tenancy is enforced the same way [TEN-1], with RLS as an option later [TEN-3].

## 9. Frontend [UI-*]

- **Stack**: React 19, TypeScript, Vite, TanStack Router (file-based) and Query, Tailwind CSS v4, shadcn/ui, bpmn-js, dmn-js and form-js.
- **Design system**: Agate, tokens in `web/src/index.css`; see [04-design-system.md](04-design-system.md) ADR-0032 and ADR-0072.
- **API client**: generated from the OpenAPI spec with `openapi-typescript` and `openapi-fetch`, so it is type-safe end to end.
- **Structure**:
  ```
  web/src/
    routes/            operate/, tasks/, decisions/, admin/
    features/          domain components (instance-diagram, incident-list, task-form…)
    components/ui/     shadcn primitives
    lib/api/           generated schema + client
  ```
- **Live updates**: an SSE connection invalidates TanStack Query caches.
- **Hosting**:
  - In production the server embeds `web/dist` (by its build script, ADR-0008) and serves it under `/`, with an SPA fallback, a strict Content-Security-Policy and long caching only for files with a hash in their names.
  - In development Vite runs on :5173 and proxies `/api` to :8080.

## 10. Deployment and operations

- **Configuration** [NFR-9]: `agata.toml` plus `AGATA_*` environment variables (via `figment`). The time zone of dates without an offset is `time_zone`; a definition keeps that of its deployment (ADR-0047).
- **Clocks:** those of the nodes and of the database have to be in sync, for example with NTP. A node computes when a timer fires, and the clock of the database decides when that time has come (ADR-0077).
- **Observability** [NFR-6]:
  - `tracing` + OpenTelemetry OTLP, with the trace context passed through jobs and external tasks (`traceparent` stored on the job).
  - `/metrics` in Prometheus format, plus `/health/live` and `/health/ready`.
- **Migrations** [NFR-5]: `sqlx::migrate!` runs at startup (only one node at a time, via advisory lock), or explicitly with `agata migrate`.
  - They run on a connection of their own without limits for statements and locks. A node that stops in between loses it after 60 s, and with it the lock. A node that waits for another one logs a warning.
  - **Poolers:** Agata sets `search_path`, the isolation level and its time limits with the startup parameter `options`, and the lock belongs to the session. So a pooler needs session mode and must pass `options` on. Agata stops with an error at startup if `search_path` is lost. No pooler has been tested yet.
  - Migrations only move forward.
  - Schema changes are expand → contract across two minor versions, so rolling upgrades work.
  - **An older node** starts if the applied migrations that it does not know are all newer than its own. It changes no tables and logs one warning. It judges under the lock, so never while another node migrates. It stops with an error if an unknown migration is older than its newest one, if one of its own is missing in a newer database, or if one has changed or failed (ADR-0017).
  - Only consecutive minor versions work together. A node cannot tell how much newer the database is, see [Upgrades](api.md#upgrades).
- **Artifacts**: a static musl binary and a distroless image [NFR-4, NFR-8].

## 10a. Adoption everywhere (P7, ADO-*)

Integration surfaces, from loosest to tightest coupling:

| Level | How | For whom |
|---|---|---|
| 1. No code | HTTP/webhook connectors in the model [ADO-8] | simple integrations |
| 2. REST | `/api/v1` (OpenAPI) or `/engine-rest` (Camunda) | any language, existing Camunda clients |
| 3. Worker SDKs | TS, Java/Spring, Python, Go, .NET, Rust. Generated from OpenAPI, plus a hand-written polling/retry loop [ADO-5] | services that implement tasks |
| 4. Embedded | Rust crate `agata-engine`. Bindings for Node, Python and JVM over the same crate [ADO-7] | apps that want the engine in-process |

Platform and packaging decisions:
- **Pure Rust and portable dependencies**: use `rustls`, not OpenSSL, and no C libraries other than the optional QuickJS. Cross-compiling for every target in ADO-1 then works with `cargo-zigbuild`/`cross` in CI.
- **`agata dev`** [ADO-2] uses `postgresql_embedded`. It downloads a PostgreSQL binary once into `~/.agata/pg`, starts it on a free port, and enables auto-deploy from a watched `./processes` folder.
- **Separate schema `agata`**: every table lives in its own PostgreSQL schema, so Agata can share an existing application database [ADO-9]. The schema name is configurable, which also allows one engine per schema for tenant isolation. A database of its own is still the better choice: advisory locks, which Agata uses for migrations and deployments, are shared by all users of a database.
- **Config defaults**: the only setting required is `database_url`. Every other option has a production-ready default.

## 11. IDs, time, numbers

- **IDs**: UUIDv7 everywhere. They sort by time, which keeps the B-tree index local, and they give stable cursors.
- **Time**: `timestamptz`, UTC inside the engine. Business calendars handle time zones per definition [ENG-20].
- **Clock**: the `Clock` trait can be swapped (tests, simulation).

## 12. Implementation order (milestones)

| M | Content |
|---|---|
| M0 | Workspace, schema, server skeleton, health, migrations, Docker Compose, UI skeleton ← **this step** |
| M1a | `agata-model`: BPMN parser and validation for the MVP subset (start/end, none throw, exclusive/parallel gateways, tasks), with the camunda: namespace. **Done** |
| M1b | `agata-model`: events, boundary events, sub-processes, call activities, multi-instance. Planned together with M5 |
| M2 | `agata-feel`: expressions for conditions and I/O mappings, JUEL translation. Built as designed in `docs/plans/m2-feel.md` (five features). **Done** |
| M3 | Engine core: start/end, sequence flow, exclusive/parallel gateways, user and external tasks. Built as designed in `docs/plans/m3-engine-core.md` (eight features). **Done** |
| M4 | Store + runtime shell, job executor, external task broker, deploy/start/complete API. Planned in `docs/plans/m4-store-and-api.md` |
| M5 | Timers, messages, boundary events, subprocess, call activity, multi-instance. Planned with M1b in `docs/plans/m5-events-and-scopes.md` |
| M6 | History, incidents and retries. UI Operate (diagram overlays) and Tasks (form-js) |
| M7 | OIDC/API keys, authorizations, the `/engine-rest` external-task and start shim |

The CLI and MCP follow the order in ADR-0051: `agata check` and `agata feel` after the FEEL functions of M2, the commands for a server (`deploy`, `start`, `instances`, `instance`, `tasks`; ADR-0076) and read-only MCP tools after M4, MCP tools that change something after M7.

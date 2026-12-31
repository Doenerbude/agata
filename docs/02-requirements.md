# Agata – Requirements (Draft v0.1, 2026-12-21)

Agata is an open-source BPMN/DMN workflow engine written in **Rust**. It uses **PostgreSQL** as its only database and has a **modern web frontend**. It is an alternative to Camunda 7 / Operaton (see `01-operaton-analysis.md`).

Priority: **M** = must (MVP), **S** = should (v1.0), **C** = could (later). IDs are stable, so do not renumber them.

---

## 1. Vision & guiding principles

- **P1 – Lightweight**: a single binary or container image. Starts in under 1 s and runs in under 100 MB of RAM when idle.
- **P2 – PostgreSQL-native**: build on PG features instead of abstracting over many databases.
- **P3 – Language-agnostic integration**: workers in any language connect through REST/gRPC (external task pattern). No in-process plugin code is required.
- **P4 – Standards-based**: models are BPMN 2.0 and DMN 1.3 XML. Models from Camunda Modeler / bpmn.io work after at most small namespace changes.
- **P5 – Operability first**: observability, safe upgrades, history retention and horizontal scaling are core features.
- **P6 – Modern UX**: one web app for operations, tasks and admin.
- **P7 – Easy to adopt anywhere**: runs on every major OS, CPU architecture and platform (bare metal, Docker, Kubernetes, PaaS). Any tech stack can integrate it in minutes: REST from any language, official SDKs, framework starters and an embeddable library. A first process runs within 5 minutes of download.
- **P8 – Better, not a copy**: Agata keeps the behavior of Camunda 7 that existing models and external-task workers depend on. Everywhere else it looks for the better, more modern solution, and documents each deliberate difference with its reason.

## 2. Scope

**In scope:** BPMN execution engine, DMN engine, job/timer scheduler, external tasks, user tasks and forms, history, REST API, web UI, identity and authorization, multi-tenancy.

**Out of scope (for now):** CMMN, Java delegates or JVM embedding, JUEL, databases other than PostgreSQL, app-server deployment, a full BPMN modeler (we embed bpmn-js instead).

---

## 3. Functional requirements

### 3.1 Modeling & deployment

| ID | Req | Prio |
|---|---|---|
| DEP-1 | Deploy BPMN 2.0 XML (and DMN, forms) as a deployment through the API and UI *(M4: BPMN through the API and the UI; DMN and forms are missing)* | M |
| DEP-2 | Version definitions automatically per key. Running instances stay on their version *(M4: versions, also over HTTP)* | M |
| DEP-3 | Validate models at deployment time with clear errors (element ID, line) and reject unsupported elements *(M1a: parser part; M4: deployment)* | M |
| DEP-4 | Detect duplicates (unchanged resources do not create a new version) | S |
| DEP-5 | Accept the `camunda:` and `operaton:` extension namespaces and map them to Agata's own (`agata:`) *(M1a: parser part)* | M |
| DEP-6 | Keep an in-memory definition cache that is invalidated across nodes *(M4: cache; nothing has to be invalidated until definitions can be suspended or deleted)* | M |
| DEP-7 | Delete deployments, with a cascade option | S |
| DEP-8 | Embed a BPMN/DMN modeler (bpmn-js/dmn-js) in the web UI with Agata-specific property panels | C |

### 3.2 BPMN execution engine

| ID | Req | Prio |
|---|---|---|
| ENG-1 | Token-based execution model with transactional state in PG and an ACID wait state per step | M |
| ENG-2 | Start events: none, message, timer, signal *(M5: timer)* | M (none/message/timer), S (signal) |
| ENG-3 | End events: none, terminate, error, message, escalation, signal *(M3: none and terminate in the engine core, in memory; M5: message, as an external task)* | M (none/terminate/error), S (rest) |
| ENG-4 | Gateways: exclusive, parallel, inclusive, event-based *(M3: exclusive and parallel in the engine core, in memory)* | M (excl/par), S (incl/event) |
| ENG-5 | Tasks: service (external), user, receive, send, script, business rule (DMN), manual, none *(M3: external, user, manual and none in the engine core, in memory; M5: send, as an external task, and receive)* | M (service/user/receive/none/BR), S (script/send) |
| ENG-6 | Intermediate catch/throw events: timer, message, signal, link, error, escalation, conditional, compensation *(M5: timer catch events with a date or a duration; message catch and throw events)* | M (timer/message), S (signal/link/escalation/compensation), C (conditional) |
| ENG-7 | Boundary events (interrupting and non-interrupting): timer, message, error, signal, escalation *(M5: timer and message, at user tasks, external tasks and receive tasks)* | M (timer/message/error), S (rest) |
| ENG-8 | Subprocesses: embedded, event subprocess, call activity (with variable mapping), transaction | M (embedded/call), S (event), C (transaction) |
| ENG-9 | Multi-instance (parallel and sequential) with collection, completion condition and output aggregation | M |
| ENG-10 | Async before/after markers on all activities, so transaction boundaries can be configured *(done in M4 for all elements that the engine executes)* | M |
| ENG-11 | Compensation and cancel semantics | C |
| ENG-12 | Expression language: **FEEL** (shared with DMN) for conditions, mappings and timers. Script tasks: embedded **JavaScript** (rquickjs, sandboxed: no I/O, time and memory limits). WASM scripts later *(M1a: expression tagging; M2: FEEL and the translation of JUEL)* | M (FEEL), S (JS), C (WASM) |
| ENG-21 | Camunda JUEL compatibility: translate the common JUEL patterns (`${var}`, comparisons, boolean logic, method-free expressions) to FEEL at deploy time, warn on the rest | S |
| ENG-13 | Input/output variable mappings per activity *(M1a: model; M3: applied in the engine core, in memory)* | M |
| ENG-14 | Execution listeners and task listeners, modeled as hooks that emit events or webhooks rather than running code | S |
| ENG-15 | Suspend and activate definitions and instances | M |
| ENG-16 | Business key and business-key correlation | M |
| ENG-17 | Process instance modification: start before/after an activity, cancel activity instances | S |
| ENG-18 | Restart historic instances | C |
| ENG-19 | Process instance migration to a new version: mapping plan, validation, sync or batch | S |
| ENG-20 | Business calendar and time-zone-aware timers (ISO 8601 date, duration, cycle, cron) *(M5: date, duration, cycle and cron; a cycle only at start events and boundary events)* | M (ISO), S (calendars) |

### 3.3 Variables

| ID | Req | Prio |
|---|---|---|
| VAR-1 | Typed variables: string, number (int/long/double/decimal), boolean, date/time, JSON object, null | M |
| VAR-2 | Scoped (process, subprocess, task) and local variables | M |
| VAR-3 | Binary/file variables in a separate blob store (PG large objects or S3-compatible) | S |
| VAR-4 | Optional JSON Schema validation per process variable | C |
| VAR-5 | Encrypt sensitive variables (field-level) and mask them in UI, logs and history | S |

### 3.4 Messages, signals, correlation

| ID | Req | Prio |
|---|---|---|
| MSG-1 | Correlate messages by name with business key and/or variable matches (single or all) *(M5: single, for elements that wait)* | M |
| MSG-2 | Buffer messages with a TTL when no subscription exists yet | S |
| MSG-3 | Broadcast signals (global or tenant-scoped) | S |
| MSG-4 | Correlate asynchronously as a batch | C |
| MSG-5 | Make correlation idempotent with a message ID (deduplication) *(M5: with idempotency keys, API-4)* | S |

### 3.5 Jobs, timers & scheduler

| ID | Req | Prio |
|---|---|---|
| JOB-1 | Persistent job table: timers, async continuations, event handling *(M4: async continuations; M5: timers)* | M |
| JOB-2 | Acquire jobs with `FOR UPDATE SKIP LOCKED`. Wake up with `LISTEN/NOTIFY` instead of pure polling *(done in M4)* | M |
| JOB-3 | Lock jobs with a lease (owner and expiry) and recover them automatically when a node fails *(done in M4)* | M |
| JOB-4 | Run jobs exclusively per process instance, so no concurrent mutation of one instance happens *(done in M4)* | M |
| JOB-5 | Retries with configurable backoff (per element and global). Create an incident when retries run out *(M4: retries; incidents: M6)* | M |
| JOB-6 | Job priorities and due-date ordering *(done in M4)* | S |
| JOB-7 | Configurable concurrency (Tokio-based worker pool), backpressure and rate limits *(M4: concurrency and backpressure)* | M |

### 3.6 External tasks (primary integration model)

| ID | Req | Prio |
|---|---|---|
| EXT-1 | Topic-based fetch-and-lock with lock duration and variable filtering | M |
| EXT-2 | Long polling over HTTP. Optional gRPC streaming push | M (HTTP), S (gRPC) |
| EXT-3 | complete / handleFailure (retries, retry timeout) / handleBpmnError / extendLock / unlock | M |
| EXT-4 | Priorities and tenant filtering | S |
| EXT-5 | Official client SDKs: Rust and TypeScript, then Java and Python. Include a Camunda-compatible REST shim so existing external task clients keep working | M (Rust/TS), S (shim), C (others) |
| EXT-6 | Built-in connectors as external workers: HTTP/REST, email, Kafka, webhook callback | S (HTTP), C (others) |

### 3.7 User tasks & forms

| ID | Req | Prio |
|---|---|---|
| UT-1 | Assignee, candidate users and groups, due and follow-up dates, priority *(M1a: model fields)* | M |
| UT-2 | Claim, unclaim, delegate, resolve, complete. Comments and attachments | M (claim..complete), S (comments/attachments) |
| UT-3 | Forms: JSON-based form definition (e.g. form-js compatible) deployed with the process. Generated forms as a fallback | M |
| UT-4 | Saved task filters (queries) per user or group | S |
| UT-5 | Notifications on assignment, as a webhook or email | C |

### 3.8 DMN

| ID | Req | Prio |
|---|---|---|
| DMN-1 | Decision tables with all standard hit policies (UNIQUE, FIRST, PRIORITY, ANY, COLLECT + aggregators, RULE ORDER, OUTPUT ORDER) | M |
| DMN-2 | FEEL (DMN 1.3 level), as a standalone Rust crate *(M2: `agata-feel`; see `docs/plans/m2-feel.md`)* | M |
| DMN-3 | DRG / required decisions, literal expressions | S |
| DMN-4 | Evaluate decisions standalone through the API | M |
| DMN-5 | Decision history (inputs, outputs, matched rules) | S |

### 3.9 Incidents & error handling

| ID | Req | Prio |
|---|---|---|
| INC-1 | Incidents for failed jobs and external tasks, with stack/error detail and root-cause linking across call activities | M |
| INC-2 | Retry, set retries in bulk, resolve, annotate | M |
| INC-3 | Custom incidents via the API | C |

### 3.10 History & audit

| ID | Req | Prio |
|---|---|---|
| HIS-1 | Configurable history levels: none, activity, audit, full | M |
| HIS-2 | Historic process instances, activity instances, tasks, variable updates, incidents, job logs, decisions *(M4: instances with their final variables, elements and warnings are stored; reading them and the rest are open)* | M |
| HIS-3 | User operation log (who did what, when) for all mutating API calls | M |
| HIS-4 | Retention via time-to-live per definition, implemented with **time-partitioned tables** so partitions can be dropped | M |
| HIS-5 | Async history export / outbox (Kafka, webhook, OpenTelemetry events) to an external data warehouse | S |
| HIS-6 | Reports: duration, throughput, incidents per definition | S |

### 3.11 Batch operations

| ID | Req | Prio |
|---|---|---|
| BAT-1 | Generic batch framework (chunks, progress, pause, cancel) | S |
| BAT-2 | Batch actions: delete, suspend, activate, migrate, set retries, set variables, modify, correlate | S |

### 3.12 Identity, authentication, authorization

| ID | Req | Prio |
|---|---|---|
| IAM-1 | **OIDC / OAuth2** as the primary login (Keycloak, Entra ID, Auth0…). Built-in user store only for dev and small setups | M |
| IAM-2 | Users, groups and tenants. Map groups from token claims | M |
| IAM-3 | API authentication: OIDC bearer tokens, API keys / client credentials for workers | M |
| IAM-4 | Role-based permissions per resource (definition, instance, task, deployment, batch, decision, tenant, admin) with grant/revoke on definition-key level | M (RBAC), S (fine-grained) |
| IAM-5 | Access to variable contents controlled by its own permission | S |
| IAM-6 | Read-only LDAP sync | C |

### 3.13 Multi-tenancy

| ID | Req | Prio |
|---|---|---|
| TEN-1 | Tenant ID on deployments and all runtime and history data, with filtering enforced transparently | S |
| TEN-2 | Shared definitions (no tenant), usable by all tenants | S |
| TEN-3 | Optional isolation with PostgreSQL Row-Level Security | C |

### 3.14 API

| ID | Req | Prio |
|---|---|---|
| API-1 | Versioned REST API (`/api/v1`) with an OpenAPI 3.1 spec generated from code *(M4: the first routes are done, see `api.md`)* | M |
| API-2 | Consistent pagination (cursor-based), filtering and sorting on all list endpoints *(M4: instances, user tasks, external tasks, jobs and process definitions, sorted by creation; the latest definitions by key)* | M |
| API-3 | Problem+JSON errors (RFC 9457) with stable error codes. Optimistic-locking conflicts return 409 | M |
| API-4 | Idempotency keys for start instance, correlate message and complete task *(M4: deploy, start instance, complete user task and external task; M5: messages)* | S |
| API-5 | Event stream (SSE/WebSocket) for live UI updates and integrations | S |
| API-6 | gRPC API for high-throughput workers | S |
| API-7 | **Camunda 7 REST compatibility layer** (`/engine-rest`) for the most important endpoints (process-definition/start, message, task, external-task, deployment), so existing clients and external task workers keep working | M (external-task, start, message), S (rest) |
| API-8 | Embeddable Rust library crate (`agata-engine`) besides the server: same engine, a public Rust API, in-process Rust handlers for service tasks | S |
| API-9 | CLI (`agata`) to check models and expressions, deploy, start, query and admin, with JSON output for programs *(all but admin are done)* | S |
| API-10 | **MCP endpoint** (Model Context Protocol) for AI assistants: read-only tools first, actions only with the rights of the signed-in user | S |

### 3.15 Web frontend

| ID | Req | Prio |
|---|---|---|
| UI-1 | One SPA with areas for **Operate**, **Tasks**, **Decisions** and **Admin**. Role-based navigation *(started: the areas Operate and Tasks are done; roles are missing)* | M |
| UI-2 | Operate: definitions with instance counts and BPMN diagram overlays (tokens, incidents, heatmap) *(started: the lists of processes and instances and the diagram of a version are done; counts and heatmap are missing)* | M |
| UI-3 | Instance detail: diagram with active and completed path, variable view and editor, activity timeline, incidents, call hierarchy *(started: state, what it waits for, also in the diagram, variables, errors, new retries and cancel are done; the path in the diagram is missing)* | M |
| UI-4 | Incident inbox: group by error, bulk retry *(started: the page "Problems" lists failed external tasks, failed jobs and stuck instances and gives one of them new retries; groups and bulk retry are missing)* | M |
| UI-5 | Tasks: inbox, filters, form rendering, claim/complete, keyboard shortcuts *(started: list, simple values and completing are done; claim and forms are missing)* | M |
| UI-6 | Admin: users, groups, tenants, permissions, deployments, system info, batches | M (basic), S (full) |
| UI-7 | Migration wizard: visual activity mapping between versions | S |
| UI-8 | Instance modification UI (move tokens) | S |
| UI-9 | Dashboards and reports (throughput, SLA, durations) | S |
| UI-10 | Live updates via SSE. Dark mode. i18n (EN/DE first). WCAG 2.1 AA | S |
| UI-11 | DMN viewer, decision evaluation playground and decision history | S |
| UI-12 | Plugin/extension points for custom views | C |

### 3.16 Adoption & integration ("easy everywhere", P7)

| ID | Req | Prio |
|---|---|---|
| ADO-1 | Prebuilt binaries for Linux (x86_64/aarch64, glibc + static musl), macOS (x86_64/arm64) and Windows (x86_64). Multi-arch Docker image (amd64/arm64) | M |
| ADO-2 | **Zero-config dev mode**: `agata dev` starts the engine with an embedded, auto-downloaded PostgreSQL, a dev user and the UI. No setup needed | M |
| ADO-3 | One-command quickstart: `docker compose up` (engine + PostgreSQL), plus install via `curl \| sh`, Homebrew, winget/Scoop and `cargo install` | M (compose, script), S (package managers) |
| ADO-4 | Kubernetes: Helm chart, readiness/liveness probes, HPA-friendly (stateless nodes), works with managed PostgreSQL (RDS, Aurora, Cloud SQL, Azure, Supabase, Neon) | S |
| ADO-5 | Worker SDKs generated from one spec plus thin idiomatic wrappers: **TypeScript/Node, Java (incl. Spring Boot starter), Python, Go, .NET, Rust** | M (TS, Rust, Java), S (Python, Go), C (.NET) |
| ADO-6 | Framework integrations: Spring Boot starter (worker and client), NestJS/Express middleware, FastAPI helpers | S (Spring), C (others) |
| ADO-7 | Embedding in non-Rust applications through bindings over the engine library: Node (napi-rs), Python (PyO3), JVM (JNI/Panama) and C ABI. Each uses the application's PostgreSQL pool or connection string | C |
| ADO-8 | Webhook and HTTP connectors, so simple integrations need no worker code at all | S |
| ADO-9 | Database setup is optional to do by hand: migrations run automatically at startup, and a separate PostgreSQL schema (`agata`) lets Agata share an existing database | M |
| ADO-10 | Low infrastructure requirements: PostgreSQL is the **only** dependency. It runs on small machines (1 vCPU / 256 MB RAM) and on edge or ARM devices | M |
| ADO-11 | Examples and templates repo: hello-world for each SDK, Camunda migration example, docker-compose and Helm samples | S |

---

## 4. Non-functional requirements

| ID | Req | Prio |
|---|---|---|
| NFR-1 | **Performance**: at least 1,000 process instances/s for a simple 3-step process on one node (8 vCPU, PG on separate host). p99 API latency below 50 ms for single-entity reads | S |
| NFR-2 | **Horizontal scaling**: stateless engine nodes. All coordination goes through PG (leases, SKIP LOCKED, advisory locks). No separate cluster manager | M |
| NFR-3 | **Consistency**: state changes per step are ACID. At-least-once delivery for jobs and external tasks, plus idempotency support | M |
| NFR-4 | **Resource footprint**: idle RSS below 100 MB, startup below 1 s, container image below 50 MB | S |
| NFR-5 | **PostgreSQL**: version ≥ 15. Migrations versioned and forward-only (sqlx/refinery). Zero-downtime rolling upgrades between consecutive minors | M |
| NFR-6 | **Observability**: OpenTelemetry traces (instance → job → worker), Prometheus metrics, structured JSON logs, health/readiness endpoints | M |
| NFR-7 | **Security**: TLS, no secrets in logs, OWASP ASVS L2 for the web app, SBOM per release, `cargo audit`/`cargo deny` in CI | M |
| NFR-8 | **Deployment**: single binary, Docker image, Helm chart, docker-compose for local dev | M (binary/docker), S (Helm) |
| NFR-9 | **Configuration**: TOML file plus env vars (12-factor) | M |
| NFR-10 | **Testability**: a test harness to run processes deterministically with a controllable clock and BPMN coverage reports *(M3: the engine core runs with a given clock and given IDs; no public harness yet)* | S |
| NFR-11 | **Quality**: engine test coverage ≥ 80 %. A BPMN conformance test suite (e.g. based on the BPMN MIWG models) | S |
| NFR-12 | **Documentation**: user guide, API reference (OpenAPI), migration guide from Camunda 7 / Operaton | M |
| NFR-14 | **Migration tooling**: a `agata migrate check` command that scans Camunda 7 BPMN/DMN files and reports unsupported elements, Java delegates and JUEL expressions *(M1a: the parser reports unsupported elements, Java delegates and JUEL as diagnostics; the command is not built yet)* | S |
| NFR-13 | **License**: AGPL 3.0 (ADR-0071) | M |
| NFR-15 | **Untrusted input**: deployed models and other uploaded resources are untrusted. No DTD or external entities, UTF-8 only. Configurable limits on size, depth, element/attribute/namespace counts, namespace URI length and value lengths. Parsing never panics. *Status: M1a (BPMN), M2 (FEEL), M4 (HTTP requests)* | M |

---

## 5. Proposed technology stack (to be confirmed)

| Layer | Proposal |
|---|---|
| Engine/server | Rust (stable), Tokio, Axum (REST), Tonic (gRPC), sqlx (PostgreSQL, compile-time-checked queries), quick-xml (pre-scan) + roxmltree (BPMN parsing), tracing + OpenTelemetry |
| FEEL/DMN | Own crate `agata-feel` (ADR-0033; DSNTK was evaluated and not chosen) |
| Scripting | rquickjs (sandboxed QuickJS). WASM (wasmtime) as a later option |
| Database | PostgreSQL ≥ 15 (JSONB variables, partitioned history, LISTEN/NOTIFY, SKIP LOCKED) |
| Frontend | TypeScript + **React** + Vite, TanStack Query/Router, Tailwind + shadcn/ui, **bpmn-js / dmn-js / form-js** for diagrams and forms |
| API contract | OpenAPI generated with utoipa, with a TS client generated from it |

## 6. MVP slice (proposal)

1. Deploy BPMN with start, end, user task, service task (external), exclusive/parallel gateways, timer and message events, embedded subprocess, call activity
2. Job executor with SKIP LOCKED + NOTIFY. External task API. Incidents and retries
3. FEEL expressions for conditions and I/O mappings. Basic DMN decision tables
4. History level "full", with partitioning prepared
5. REST API with OpenAPI. OIDC + API key authentication
6. Web UI: Operate (definitions, instances, diagram overlay, incidents) and Tasks (inbox, form-js forms)

## 7. Decisions (2026-12-21)

| # | Question | Decision |
|---|---|---|
| D1 | Camunda compatibility depth | Existing BPMN/DMN files work (with `camunda:`/`operaton:` namespaces) **plus** a REST shim for the most important `/engine-rest` endpoints. **No** DB schema compatibility: the schema stays PostgreSQL-native |
| D2 | Target users | **Both** teams moving off Camunda 7 / Operaton and new projects. Migration path (DEP-5, ENG-21, API-7, NFR-14) and a clean native API (`/api/v1`) are both first-class |
| D3 | Embedded or server | **Both**: the `agata-engine` library crate, with `agata-server` as a thin layer on top (API-8) |
| D4 | Script tasks | Sandboxed **JavaScript** via rquickjs first: it is small, fast to start, and JS is what most Camunda scripts use. WASM later if there is demand |
| D5 | Frontend | **React** + TypeScript + Vite |
| D6 | License | **AGPL 3.0** (ADR-0071; until 2026-12-26 Apache 2.0) |

## 8. Remaining open points

- Java delegates in migrated models: they cannot run in a Rust engine. Proposal: the migration check flags them, and the user turns them into external tasks (same topic name as the delegate class) or REST connectors.
- Single server binary vs. separate UI hosting: proposal is that the server also serves the built frontend, so a single binary is enough.

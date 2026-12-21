# Operaton BPM – Analysis (as of 2026-12-21)

Reference point for **Agata**, a Rust/PostgreSQL alternative to Camunda 7 / Operaton.
Sources: github.com/operaton/operaton, docs.operaton.org, operaton.org/roadmap.

## 1. What Operaton is

| Aspect | Facts |
|---|---|
| Origin | Fork of Camunda 7 CE (Oct 2024). 1.0 (Nov 2025) was based on Camunda 7.24 CE |
| License | Apache 2.0, community-governed, no open core |
| Current release | 2.2.x (2.2.0 = Oct 2026). 2.3 planned Apr 2027. 3.0 drops the legacy webapps |
| Cadence | Minor every 6 months (Apr/Oct), monthly patches, DB schema compatible between consecutive minors |
| Compatibility | API- and schema-compatible with Camunda 7.24/7.25 (`ACT_*` tables, same REST API). Accepts `camunda:` and `operaton:` BPMN namespaces |
| Runtime | Java 17/21/25, Jakarta EE 11, Spring Boot 4.x, Quarkus 3.x, Tomcat 11, WildFly 41, Docker, Helm |
| Databases | H2, PostgreSQL 14–16, MySQL, MariaDB, Oracle, DB2, SQL Server/Azure SQL |

## 2. Standards

- **BPMN 2.0**: gateways (exclusive, parallel, inclusive, event-based), events (none, message, timer, conditional, link, signal, error, escalation, terminate, compensation, cancel, multiple), tasks, embedded/event/transaction subprocesses, call activities, multi-instance.
- **DMN 1.3**: decision tables, literal expressions, DRG, FEEL (the docs contradict themselves in one place and say DMN 1.1).
- **CMMN 1.1**: still supported but little used. Camunda had already deprecated it.
- **Scripting**: GraalVM JS, Groovy, Jython, Ruby. Expressions: JUEL.

## 3. Engine features

- **Job executor**: async continuations, timers and async events are jobs in `ACT_RU_JOB`. It acquires jobs by polling with pessimistic locks (lock owner + expiry) and optimistic locks (`REV_`). Also: priorities, exclusive jobs per process instance, retry cycles (`R5/PT5M`), backoff, and deployment-aware acquisition. `SKIP LOCKED` acquisition is a preview in 2.2.
- **Incidents**: created when a job or external task runs out of retries. Custom incidents and handlers are possible.
- **External tasks**: topic-based fetch-and-lock with long polling. Workers can complete, fail (with retries and timeout), throw a BPMN error, extend or release the lock, and use priorities.
- **Messages, signals, timers, conditional events**: message correlation (single or all, also async in batches), business calendars.
- **History**: levels NONE, ACTIVITY, AUDIT, FULL and AUTO. Historic entities cover process instances, activities, tasks, variables, incidents, job logs, decisions, batches and the user operation log. Also removal-time cleanup and reports.
- **Process instance migration, modification and restart**: migration plans with activity mapping and validation, run sync or async.
- **Batch operations**: migrate, delete, suspend, set retries, set variables, correlate, modify, restart, set removal time.
- **Multi-tenancy**: a tenant ID on deployments and data with transparent query filtering, or one engine/schema per tenant.
- **Identity and authorization**: DB or LDAP identity. Fine-grained resource/permission authorizations (grant, revoke, global), off by default. The `operaton-admin` group gets superuser rights.
- **Deployments and versioning**: deployments contain BPMN/DMN/forms. Definitions are versioned by key, and a deployment cache keeps them in memory.
- **Metrics, diagnostics, user operation log**.

## 4. APIs and integration

- **Java API**: Runtime-, Repository-, Task-, History-, Management-, ExternalTask-, Identity-, Authorization-, Decision- and CaseService.
- **REST API**: OpenAPI spec, HAL, `/engine/{name}` prefix for multiple engines, Basic Auth (off by default), JSON errors with codes.
- **Delegation code**: Java delegates, listeners and expressions run *in-process*. This is the main way Camunda 7 integrates with other code.
- **External Task Client**: Java and JS. An MCP server for AI assistants also exists.

## 5. Web applications

- **Cockpit**: operations. Process and decision definitions, instances, BPMN diagram overlays, incidents and failed jobs, retries, suspension, migration, batches, deployments, reports, audit log.
- **Tasklist**: user tasks, filters, claim/assign, embedded/generated forms.
- **Admin**: users, groups, tenants, authorizations, system settings.
- The legacy webapps are AngularJS-era and deprecated. A Preact-based "Neo" webapp is in tech preview in 2.2.

## 6. Weaknesses / opportunities for Agata

1. **Legacy UI**: the webapps are old and only now being rewritten. A modern UX is a real differentiator.
2. **JVM footprint**: memory, startup time and complex app-server/Spring setups. A single static Rust binary is much lighter.
3. **Database abstraction for 7 vendors**: Operaton limits itself to the lowest common denominator. Supporting only PostgreSQL lets Agata use `SKIP LOCKED`, `LISTEN/NOTIFY`, JSONB, partitioning and advisory locks.
4. **Polling job executor**: adds latency and DB load. PostgreSQL makes event-driven acquisition possible.
5. **Integration is tied to Java**: in-process delegates bind users to Java. A language-agnostic external-worker model (as in Camunda 8/Zeebe) suits a Rust engine better.
6. **History growth**: cleanup is a constant operational pain. Time-partitioned history tables help.
7. **Legacy baggage**: CMMN, JUEL, several scripting languages and many app servers. These can all be dropped.

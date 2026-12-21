# ADR-0004: Scope of Camunda 7 / Operaton compatibility

- **Status:** Accepted
- **Date:** 2026-12-21
- **Source:** User decision D1, 2026-12-21

## Context

Users moving off Camunda 7 want to reuse models and clients. Full compatibility (including the DB schema) would force Agata to copy the `ACT_*` schema and its design limits.

## Decision

Agata is compatible on three levels:
1. **Models**: BPMN/DMN files using the `camunda:` and `operaton:` extension namespaces deploy without changes; these namespaces are treated as equivalent to `agata:` (DEP-5).
2. **REST**: a `/engine-rest` shim mirrors the most important Camunda 7 endpoints. External tasks, process start and messages come first (API-7).
3. **Behavior**: where the BPMN spec and Camunda differ in ways users notice, Agata follows Camunda.

There is **no** database schema compatibility.

## Consequences

- Existing external-task workers and REST clients keep working.
- Agata's schema stays free to use PostgreSQL features.
- Data migration from a running Camunda database needs a separate tool (later).

## Alternatives considered

Model-only compatibility (blocks client reuse). Full schema compatibility (blocks the PostgreSQL-native design).

# ADR-0010: External tasks as the primary integration model

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Architecture §3.6, §5

## Context

Camunda 7 integrates mainly through Java delegates running in-process. A Rust engine cannot run Java code, and P3 asks for language-agnostic integration.

## Decision

Service tasks are executed by **external workers** that fetch and lock tasks by topic (HTTP long polling, later gRPC streaming). Java delegates in migrated models (`camunda:class`, `delegateExpression`, `expression`) are turned into external tasks by default, with the class name as the topic (policy `as-external-task`), or rejected (policy `reject`).

## Consequences

- Any language can implement tasks; workers scale independently of the engine.
- Existing Java delegate code can run as a worker through the compatible external-task API.
- Each service task costs a network round trip.

## Alternatives considered

Embedding a JVM (contradicts ADR-0002). WASM plugins only (too high a barrier). Synchronous HTTP connectors only (no worker control or retry semantics).

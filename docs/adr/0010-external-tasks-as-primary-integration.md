# ADR-0010: External tasks as the primary integration model

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Architecture §3.6, §5

## Context

Camunda 7 integrates mainly through Java delegates running in-process. A Rust engine cannot run Java code, and P3 asks for language-agnostic integration.

## Decision

Service tasks are executed by **external workers** that fetch and lock tasks by topic (HTTP long polling, later gRPC streaming). Java delegates in migrated models (`camunda:class`, `delegateExpression`, `expression`) are turned into external tasks by default, with the class name as the topic (policy `as-external-task`), or rejected (policy `reject`).

**Decided during the implementation, reported to the owner on 2026-12-31** (#200):

- **Send tasks, message throw events and message end events** with an implementation are external tasks, as service tasks. As in Camunda 7 (`BpmnParse.parseSendTask`, `parseIntermediateThrowEvent`, `parseEndEvents`), the implementation of an event is read at its `messageEventDefinition`, with its `errorEventDefinition`, `field` and `connector`, everything else at the event, and `messageRef` is not read. Without an implementation, a throw or end event passes through and a send task is an error.
- **Agata warns** where Camunda 7 is silent: mappings and properties at the definition of an event, and implementation attributes at the event instead of the definition. It refuses an event that has a message definition and a second definition of another kind, of which Camunda 7 takes one. Two message definitions are refused by both (`Element.elementNS`).
- **`camunda:type="external"`** is read in any case at all external tasks, as in Camunda 7 (`parseServiceTaskLike`).
- **The type of the element** stays what the model says (`sendTask`, `intermediateThrowEvent`, `endEvent`), and an end event waits for its worker before the instance can end.

## Consequences

- Any language can implement tasks; workers scale independently of the engine.
- Existing Java delegate code can run as a worker through the compatible external-task API.
- Each service task costs a network round trip.

## Alternatives considered

Embedding a JVM (contradicts ADR-0002). WASM plugins only (too high a barrier). Synchronous HTTP connectors only (no worker control or retry semantics).

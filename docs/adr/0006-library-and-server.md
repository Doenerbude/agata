# ADR-0006: Engine available as a library and as a server

- **Status:** Accepted
- **Date:** 2026-12-21
- **Source:** User decision D3, 2026-12-21

## Context

Some users want a standalone server reachable over REST. Others (especially Rust applications) want the engine in-process, like the embedded Camunda engine.

## Decision

The engine lives in the crate `agata-engine` with a public Rust API. `agata-server` is a thin layer on top that adds HTTP/gRPC, auth and UI hosting. In-process Rust handlers use the same external-task mechanism as remote workers, so the semantics are identical in both modes. Bindings for Node, Python and the JVM may follow (ADO-7).

## Consequences

- The library API is a public contract and needs semver discipline.
- The server must not contain engine logic.

## Alternatives considered

Server only (simpler, but excludes embedded use). Library only (excludes non-Rust users).

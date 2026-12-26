# ADR-0002: Rust as the implementation language

- **Status:** Accepted. Note 2026-12-23, confirmed by the project owner with the M4 plan: the oldest supported Rust version is 1.94, because of `sqlx` 0.9 (plan `docs/plans/m4-store-and-api.md`, O5)
- **Date:** 2026-12-21
- **Source:** Initial project brief

## Context

Camunda 7 and Operaton run on the JVM, with its memory footprint, startup time and app-server complexity. Agata should be lightweight (P1) and run everywhere (P7).

## Decision

The engine, server, CLI and Rust worker SDK are written in Rust (stable toolchain, edition 2024, MSRV 1.85), with Tokio as the async runtime.

## Consequences

- One static binary, low memory use, fast startup, memory safety without GC pauses.
- The Camunda ecosystem (Java delegates, Spring integration) cannot be reused in-process; see ADR-0010.
- Fewer contributors know Rust than Java.

## Alternatives considered

Java/Kotlin (would just re-create Operaton). Go (simpler, but a weaker type system for a complex state machine, and GC). TypeScript/Node (too slow for the engine core).

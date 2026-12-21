# ADR-0007: Sandboxed JavaScript for script tasks

- **Status:** Accepted
- **Date:** 2026-12-21
- **Source:** User decision D4 (on the assistant's recommendation), 2026-12-21

## Context

Camunda supports Groovy, JavaScript, Jython and Ruby script tasks. A Rust engine cannot run a JVM. Scripts must not compromise the engine.

## Decision

Script tasks run **JavaScript in QuickJS via `rquickjs`**, sandboxed: no filesystem, network or process access, plus CPU-time and memory limits per evaluation. WebAssembly (wasmtime) is an option for later (ENG-12, priority C).

## Consequences

- Most Camunda scripts are already JavaScript, so migration is easier.
- QuickJS is small and starts fast; it is slower than V8, which is acceptable for short scripts.
- Groovy/Jython scripts must be rewritten. `agata migrate check` reports them.

## Alternatives considered

Boa (pure Rust, less mature). V8/deno_core (heavy, large binary). WASM only (higher barrier for users). No scripting (blocks migration).

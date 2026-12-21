# ADR-0018: Optimize for adoption on every platform and stack

- **Status:** Accepted
- **Date:** 2026-12-21
- **Source:** User request, 2026-12-21

## Context

The project owner wants Agata to be easy to adopt everywhere: any OS, architecture and tech stack.

## Decision

Principle P7 with requirements ADO-1…ADO-11:
- Portable dependencies (`rustls` instead of OpenSSL; no C libraries besides QuickJS).
- Prebuilt binaries for Linux, macOS and Windows on x86_64 and ARM, plus a multi-arch Docker image.
- `agata dev` with an embedded PostgreSQL.
- PostgreSQL as the only dependency.
- Four integration levels: no-code connectors, REST, worker SDKs and the embedded library.

## Consequences

- Cross-compilation and multi-platform CI are needed from the start.
- New dependencies must be checked for portability.

## Alternatives considered

Linux/Docker only (simpler CI, but excludes Windows and macOS developers and edge devices).

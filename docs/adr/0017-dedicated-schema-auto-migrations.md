# ADR-0017: Dedicated PostgreSQL schema and automatic migrations

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Requirement ADO-9, architecture §10, §10a

## Context

Agata should be easy to run anywhere (P7), including inside an existing application database, with no manual DB setup.

## Decision

All tables live in one configurable PostgreSQL schema (default `agata`), set as `search_path` on each connection, so SQL stays unqualified. Migrations are embedded in the binary (`sqlx::migrate!`), only move forward, and by default run on startup under an advisory lock. `agata migrate` runs them explicitly. Schema changes follow expand/contract across two minor versions.

## Consequences

- Zero setup; Agata can share a database with an application.
- Running one engine per schema allows tenant isolation.
- Auto-migration on startup needs DDL rights. It can be turned off (`auto_migrate = false`).

## Alternatives considered

Manual migration scripts (an extra adoption step). The public schema (conflicts with application tables).

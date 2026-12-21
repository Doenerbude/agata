# ADR-0003: PostgreSQL as the only database

- **Status:** Accepted
- **Date:** 2026-12-21
- **Source:** Initial project brief, NFR-5

## Context

Operaton supports seven databases and can only use what they all share. Agata wants event-driven job acquisition, JSONB variables, cheap retention and horizontal scaling without extra infrastructure.

## Decision

PostgreSQL ≥ 15 is the only supported database. Agata uses PostgreSQL features directly: `FOR UPDATE SKIP LOCKED`, `LISTEN/NOTIFY`, advisory locks, JSONB, GIN indexes, declarative partitioning and, later, row-level security.

## Consequences

- A simpler persistence layer and better performance; no ORM abstraction.
- Users on Oracle/SQL Server/DB2 cannot adopt Agata without running PostgreSQL. This is accepted.
- PostgreSQL also serves as the cluster coordinator, so no ZooKeeper, Raft or message broker is needed (NFR-2).

## Alternatives considered

Multi-database via an abstraction layer (lowest common denominator, more testing). An embedded database such as SQLite (no multi-node operation).

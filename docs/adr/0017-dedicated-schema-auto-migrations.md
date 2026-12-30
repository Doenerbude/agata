# ADR-0017: Dedicated PostgreSQL schema and automatic migrations

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Requirement ADO-9, architecture §10, §10a

## Context

Agata should be easy to run anywhere (P7), including inside an existing application database, with no manual DB setup.

## Decision

All tables live in one configurable PostgreSQL schema (default `agata`), set as `search_path` on each connection, so SQL stays unqualified. Migrations are embedded in the binary (`sqlx::migrate!`), only move forward, and by default run on startup under an advisory lock. `agata migrate` runs them explicitly. Schema changes follow expand/contract across two minor versions.

**Decided during the implementation, reported to the owner on 2026-12-30** (#219):

- **A node starts on a database that a later version has migrated,** also with `agata migrate`. All applied migrations that it does not know must be newer than its own newest one. It applies nothing and logs one warning instead of the usual message.
- **Everything else stays an error:** an unknown migration in between, one that has changed or failed, and one of this node that a newer database does not have. The last one would change tables that a later version has made.
- **The list is read under the advisory lock,** which the node holds until it has finished. If a newer node dies between two of its migrations, an older one can start with those that are there: each of them has to work with the version before.
- **A new migration is newer than every one in `dev` and in the last release** (CONTRIBUTING.md). Otherwise it would be an unknown one in between for the version before.
- **A node does not check how much newer the database is.** The list of migrations has no versions of Agata. The warning and the documentation say that only consecutive minor versions work together.

## Consequences

- Zero setup; Agata can share a database with an application.
- Running one engine per schema allows tenant isolation.
- Auto-migration on startup needs DDL rights. It can be turned off (`auto_migrate = false`).

## Alternatives considered

Manual migration scripts (an extra adoption step). The public schema (conflicts with application tables).

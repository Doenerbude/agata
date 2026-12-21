# ADR-0001: Record architecture decisions

- **Status:** Accepted
- **Date:** 2026-12-21
- **Source:** User request, 2026-12-21

## Context

Agata will make many decisions with long-lived consequences: languages, storage, concurrency model, compatibility. Without a record, the reasons get lost, and later contributors (human or agent) re-argue or silently reverse them.

## Decision

Every significant decision is recorded as an ADR in `docs/adr/NNNN-kebab-title.md`, using the template in `docs/adr/template.md`. A decision is significant if it is hard to reverse, affects more than one crate or the public API/schema, or was decided by the user.

- ADRs are numbered sequentially and are never deleted. A changed decision gets a new ADR, and the old one is marked `Superseded by NNNN`.
- Status values: `Proposed` (written, not yet confirmed by the project owner), `Accepted`, `Rejected`, `Deprecated`, `Superseded by NNNN`.
- The planner lists the decisions a plan needs. The docs-writer (or whoever makes the decision) writes the ADR in the same change as the code.
- `docs/adr/README.md` keeps the index.

## Consequences

- Decisions become reviewable and searchable.
- Each decision adds a small amount of writing overhead.

## Alternatives considered

Decisions only in the architecture doc (it mixes current state with reasons and loses history). Wiki pages (not versioned with the code).

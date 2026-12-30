# ADR-0084: New elements raise the stored format step by step, and external tasks carry it

- **Status:** Proposed
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); NFR-5, DEP-6; applies ADR-0063

## Context

During a rolling upgrade, nodes of two versions work on one database. ADR-0063 protects definitions and jobs by their format. External tasks have none: a node fetches them without loading the definition. From M5 on, a task can see variables of scopes that an older node does not know.

## Decision

1. **One format for each feature** that stores something new in a definition, from 5 on. A definition without new elements keeps its format, so older nodes go on with it.
2. **Rows of running instances need no format of their own.** New kinds of elements, jobs and subscriptions exist only for definitions with a new format, and a node that does not know it answers `503` before it reads them. Nodes acquire only kinds of jobs that they know.
3. **`external_task` gets `compiled_format`,** from the first feature of M5 on, and a node fetches only tasks whose format it knows. `NULL` means one of the formats before.
4. **Models with new elements are deployed when all nodes have the new version.** Nodes from before M5 do not check point 3, do not know the timers of an earlier version when they deploy, and do not cancel called processes. The release notes and the migration guide say so.
5. **Schema:** new columns can be `NULL` or have a default, so the statements of older nodes keep working. `event_subscription` can change freely, because no version has written it.
6. **Running instances never change their definition.** What is refused today and accepted later needs a new deployment (ADR-0063).

## Consequences

- From the first release of M5 on, later upgrades protect external tasks without a rule for people.
- Every format stays readable, and each gets a committed sample.
- Point 4 is a rule that nothing enforces for the first upgrade.

## Alternatives considered

- **One format for all of M5:** nodes would claim to read elements that they cannot run yet.
- **Let nodes report their versions and refuse deployments meanwhile:** nodes from before M5 do not report anything. It can be added for later upgrades.

# ADR-0049: `max_list_items` limits each candidate field over all its sources

- **Status:** Proposed
- **Date:** 2026-12-22
- **Source:** Issue #30; DEP-3, NFR-15

## Context

The candidate users and the candidate groups of a user task can come from a `camunda:` attribute and from any number of `potentialOwner` elements. ADR-0024 applies `max_list_items` per attribute, and the parser also applied it per `potentialOwner`. A limit on the whole field at run time then rejects a model that deployed without an error. Errors in a model belong to the deployment.

## Decision

`max_list_items` applies per field: the candidate users and the candidate groups of a task, each counted over all sources. Blank items between commas do not count. The parser reports one `value-too-long` per field, at the source that exceeds the limit, and takes no further entries for it.

This replaces the sentence "`max_list_items` applies per attribute. The total is bounded by `max_expressions`." in the Consequences of ADR-0024. Everything else in ADR-0024 stays.

## Consequences

- A model with more than 256 candidate users or candidate groups spread over several sources parsed before and is now rejected.
- One `potentialOwner` may now hold 256 users and 256 groups; before, it was limited to 256 items in total.
- The entries stored per task are bounded, however many `potentialOwner` elements there are.

## Alternatives considered

- **Keep the limit per source**: a model can deploy and then fail every time its candidates are evaluated.
- **Apply the limit per source at run time too**: the number of candidates of one task would be bounded only by `max_expressions`.

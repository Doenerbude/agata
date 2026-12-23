# ADR-0063: The compiled process is stored as versioned JSON and is authoritative

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); DEP-2, DEP-6, NFR-5; answers the questions of ADR-0022 point 5; ADR-0025, ADR-0036, ADR-0053

## Context

A deployed process can run for years, while the parser and the translation from JUEL change. ADR-0022 left open whether the XML or the compiled form decides, and how the bytes stay readable.

## Decision

1. **The compiled form decides** (ADR-0022 a). `process_definition.compiled` is JSON with
   - the `CompiledProcess`
   - the FEEL text of every translated JUEL expression, next to its source. Loading compiles this text in JUEL mode (ADR-0053) and does not translate again. An expression without a translation stays without one.
   - the default time zone at the deployment

   The XML is kept for the diagram, for export and for deploying again.
2. **`compiled_format` is the oldest format that a reader must know** (b). It is raised only for a definition that uses something new. Fields with their default value are left out, so a process without new features stays readable for older nodes. `job` has a copy, and a node acquires only jobs whose format it knows. For other requests it answers `503`. As a second safeguard, unknown fields are errors.
3. **Guard** (c): sample files of every format are committed. A test fails if their bytes or their decoded process change.
4. **Checks** (d): decoding checks every index and that lists and lookups fit each other. Mistakes are errors, never panics.
5. If a newer version refuses an expression, the definition still loads, and only evaluating this expression is an error. `strict_expressions` applies only at deployment.
6. Each node caches definitions, limited by their stored size.

### Details from the implementation (#108, not yet confirmed by the owner)

- What follows from the rest is not stored: the lookups by ID, the elements outside of any scope, and the incoming and outgoing flows of each element. Loading makes them from the elements and flows, so they always fit.
- `line`, `offset` and `column` are stored: messages about a deployed process name the same place as at the deployment, and the loaded process equals the deployed one.
- `CompiledProcess` and `Expression` can no longer be read with `serde` on their own (ADR-0022 point 5), because reading needs these checks.
- The time zone is always written, also if it is the default.
- An expression has to belong to the element or flow that uses it, and an ID can exist only once. A stored form is at most 64 MiB long.
- Storing reads the result back and compares it. A definition that no node could load is refused at the deployment.
- The limits of the node for expressions, including their total length, also apply when a definition is loaded. An expression above them is treated as in point 5.

## Consequences

- **An update does not change** the elements and flows, the topics of Java delegates, the translation of JUEL or the time zone of a deployed process.
- **An update can still change** how FEEL is evaluated: corrected functions, rules for `null`, and prices of steps. The changelog has to name such changes. Limits come from the configuration of the node and are no part of the definition.
- A corrected parser or a new feature takes effect only after deploying the model again.
- Every format has to be readable as long as definitions with it can exist.
- The JSON is larger than a binary format, but it is read once per node, can be inspected, and needs no new dependency.

## Alternatives considered

- **The XML decides, compiled again on every load:** no format to maintain. But a stricter parser could refuse a running process, and a newly supported extension would change it.
- **postcard:** smaller and faster, but the order of enum variants becomes part of the format, and mistakes there are hard to see.
- **The version of the writer as the format number:** simple, but after every update, older nodes could read nothing that is new, although most of it did not change.
- **Freeze the behavior of FEEL per definition, too:** every correction would need the old code next to the new one.

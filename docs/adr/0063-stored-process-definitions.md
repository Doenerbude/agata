# ADR-0063: The compiled process is stored as versioned JSON and is authoritative

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); DEP-2, DEP-6, NFR-5; answers the questions of ADR-0022 point 5; ADR-0025, ADR-0036

## Context

A deployed process can run for years, while the parser changes: it gets stricter, supports more, or derives something differently. ADR-0022 left open whether the XML or the compiled form decides, and how the bytes stay readable.

## Decision

1. **The compiled form decides** (ADR-0022 a). `process_definition.compiled` holds the `CompiledProcess`. An update of Agata never changes what a deployed process does because of the parser; the topics of Java delegates (ADR-0025) stay. The XML is kept for the diagram, for export and for deploying again.
2. **JSON**, written by `serde_json` from the model types. `compiled_format` is its version, starting with 1.
3. **Newer than the node** (b): unknown fields and variants are errors. A new field has a default for old data. The version goes up if old data would otherwise be misread. A node that cannot read a definition leaves its jobs to other nodes without counting an attempt, and answers `503`.
4. **Guard** (c): sample files of every format are committed. A test fails if their bytes or their decoded process change.
5. **Checks** (d): decoding checks every index and that lists and lookups fit each other. Mistakes are errors, never panics.
6. **Expressions** are compiled from their source when a definition is loaded (ADR-0036 point 6). If a newer version refuses one, the definition still loads, and only evaluating this expression is an error. `strict_expressions` applies only at deployment.
7. Each node caches definitions, limited by their stored size.

## Consequences

- A corrected parser or a new feature takes effect only after deploying the model again.
- Changes of FEEL itself still reach deployed processes. They need the same care as a change of the API.
- Every format has to be readable as long as definitions with it can exist.
- The JSON is larger than a binary format, but it is read once per node, can be inspected, and needs no new dependency.

## Alternatives considered

- **The XML decides, compiled again on every load:** no format to maintain. But a stricter parser could refuse a running process, and a newly supported extension would change it. Every rule of the parser would need a version.
- **postcard:** smaller and faster, but the order of enum variants becomes part of the format, and mistakes there are hard to see. It can become format 2 if measurements ask for it.
- **Both, compiled again if the format is old:** two sources that can disagree.

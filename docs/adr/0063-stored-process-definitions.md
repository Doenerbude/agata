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
6. Each node caches definitions, limited by their estimated memory (*changed in #108, confirmed by the project owner on 2026-12-23; before: by their stored size*). Compiled expressions take far more memory than their text, so the stored size says little.

### Details from the implementation (#108, confirmed by the project owner on 2026-12-23)

- What follows from the rest is not stored: the lookups by ID, the elements outside of any scope, and the incoming and outgoing flows of each element. Loading makes them from the elements and flows, so they always fit.
- `line`, `offset` and `column` are stored: messages about a deployed process name the same place as at the deployment, and the loaded process equals the deployed one.
- `CompiledProcess` and `Expression` can no longer be read with `serde` on their own (ADR-0022 point 5), because reading needs these checks.
- The time zone is always written, also if it is the default.
- An expression has to belong to the element or flow that uses it, and an ID can exist only once. A stored form is at most 64 MiB long.
- Storing reads the result back and compares it. A definition that no node could load is refused at the deployment.
- When a definition is loaded, the limits of the node for one expression apply. An expression above them is treated as in point 5. The limit for the total length applies only at the deployment, like `strict_expressions`: otherwise a node with a lower limit would refuse some expressions of running processes, and other nodes would not.
- One function decides the format of a definition. It names every field and every variant, so a new one does not compile before somebody has decided its format there. A default value never changes.
- A process with an inclusive or event-based gateway, an element inside another one or a DMN decision cannot be stored, because the engine cannot run it yet. Support for them needs a higher format.
- New FEEL functions, new syntax and new translations from JUEL do not raise the format. An older node loads such a definition and cannot evaluate only the new expression (point 5). Raising the format would need a list of the version of every function, and would keep the whole process from the node. A text that an older version would compile to something else does need a higher format.
- The deployment refuses expressions that do not compile. So if an expression of a loaded definition does not compile, the node is the reason and never the model: its version or its limits. The core reports this as `NotCompiled`, apart from all other errors.
- A time zone that the zone data of an older node does not know makes the definition unloadable on this node, although it knows the format. Nodes with the same version have the same zone data, because it is part of the program.

### Details from the implementation (#111; decided during the implementation, reported to the owner in the pull request of #111)

- Versions are given out under an advisory lock of PostgreSQL that belongs to the transaction and to the schema. It has two keys, so it never meets the lock of the migrations. Only one deployment of a node at a time is compiled and stored, so waiting ones hold no connection. Four can wait on a node, because their files are in memory. Between nodes, PostgreSQL keeps the order. Waiting ends after 10 s.
- The cache drops the least recently used definition first. An error is not kept, and a load goes on if its caller gives up. At most two definitions are read at once.
- A deployment refuses a process whose compiled form needs more than 16 MiB of memory. A cache is never smaller than that, so no deployed definition is loaded again for each use. One that is stored all the same is used, but not kept.
- All compiled processes of one deployment have at most 64 MiB together, like a single one.
- The FEEL and JUEL text of a definition, with its translations, has at most 8 MiB. Storing and loading check this. It is no setting and can only grow, so all nodes load the same definitions. The configured limit for a deployment still does not apply when a definition is loaded, and it cannot be higher than 8 MiB.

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

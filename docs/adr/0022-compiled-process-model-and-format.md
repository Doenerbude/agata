# ADR-0022: Compiled process model: an arena per process with an expression table

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21 (revised after challenge round 1)
- **Source:** Plan `docs/plans/m1-bpmn-parser.md` (M1a); architecture §3.3, §3.5; requirements DEP-6, NFR-14

## Context

The engine core (M3) needs fast lookups in a compiled process: an element by ID, the outgoing flows in document order, the children of a scope. M2 compiles expressions. `agata migrate check` (NFR-14) must list every expression together with its location.

Architecture §3.5 also stores the compiled form as bytes (`process_definition.compiled`, `compiled_format`). Challenge round 1 showed that the byte format raises unresolved questions: which source is authoritative after a parser change, version skew during rolling upgrades (NFR-5), stability of postcard enums, and validating indices on decode. All of these belong with the persistence work in M4.

## Decision

1. **One self-contained `CompiledProcess` per executable `<process>`.** Message and error definitions that the process uses are **interned** once per process (`messages`, `errors`) and referenced by index. They are never copied into each element (from M1b, when events arrive).
2. **Arena with typed indices**: `elements: Vec<Element>`, `flows: Vec<SequenceFlow>` and `expressions: Vec<Expression>`, addressed by `ElementIdx(u32)`, `FlowIdx(u32)` and `ExprId(u32)`. Each element stores its `parent` scope, its `incoming` flows, its `outgoing` flows **in `sequenceFlow` document order**, its `default_flow`, its `boundary_events` and a `Behavior` enum. `by_id` and `flow_by_id` map BPMN IDs to indices.
3. **One expression table per process.** Each `Expression` records its dialect (ADR-0023), its source text, `owner: Owner::{Process, Element(ElementIdx), Flow(FlowIdx)}`, and the byte `offset`, `line` and `column` where the source starts. M2 compiles the table into a parallel structure, so `agata-model` never depends on `agata-feel`.
4. **No graph cycles through ownership.** All cross-references are indices. Graph traversals (reachability, validation) are iterative.
5. All model types derive `serde::{Serialize, Deserialize}`, which tests use for readable JSON. **The persisted binary format is not decided here.** It is decided in M4 in its own ADR. That ADR must answer:
   - (a) Are the frozen compiled bytes or the stored XML authoritative for semantics? This affects ADR-0025 topics.
   - (b) How does a node handle a format newer than its own?
   - (c) Which guard keeps the encoding stable, for example committed sample blobs with a test that fails if the bytes change without a version bump?
   - (d) How does `decode` validate every index, so that later lookups cannot panic?

   postcard is the leading candidate (bincode is unmaintained, RUSTSEC-2025-0141).

Shape changes the engine needs are made in the milestones that need them: the element identity of the multi-instance body (§3.3) and the retry cycle for multi-instance go with M1b/M5, and the inclusive-gateway reachability data comes when inclusive gateways are enabled.

## Consequences

- O(1) lookups. Expressions can be reported and compiled without walking elements. Flows report their own JUEL conditions.
- Until M4 the model shape can change freely, because nothing is persisted.
- Architecture §3.5 is changed so that the bytes and their format are "decided in M4".
- The model enums are deliberately not `#[non_exhaustive]`: all users are in this workspace and benefit from exhaustive matches.
- `offset` and `line` are part of equality and serialization. This matters for the M4 format ADR: two models that differ only in source positions are not equal.
- `ParsedBpmn.processes` can be empty (a `no-executable-process` warning only). The engine must check for that.

## Alternatives considered

- **Copy messages and errors into elements**: unbounded amplification (a 5 MB name × 10k events).
- **`Expression.owner: Option<ElementIdx>`**: it cannot name a sequence flow.
- **Decide on postcard plus recompile-on-mismatch now**: this conflicts with the immutability of ADR-0025 topics and with rolling upgrades. It needs the M4 context.
- **A tree of `Box`ed nodes or an `Rc` graph**: flow cycles make ownership awkward, and an ID map is needed anyway.

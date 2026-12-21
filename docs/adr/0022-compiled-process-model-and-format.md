# ADR-0022: Compiled process model: an arena per process, serialized with postcard

- **Status:** Proposed
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m1-bpmn-parser.md`; architecture §3.5; requirements DEP-1, DEP-6, NFR-14; schema columns `process_definition.compiled` / `compiled_format`

## Context

Architecture §3.5 stores a `CompiledProcess` per process definition as bytes (`compiled bytea`, `compiled_format smallint`) and caches it in memory on every node. The engine core (M3) needs fast lookups (element by ID, outgoing flows, boundary events of an activity, children of a scope). M2 will add compiled FEEL, and `agata migrate check` (NFR-14) needs to list every expression of a model.

§3.5 names "bincode/postcard" as the format. Since December 2025, bincode is marked unmaintained by RustSec (RUSTSEC-2025-0141).

## Decision

1. **One self-contained `CompiledProcess` per executable `<process>`**. Messages and errors that the process uses are copied into the elements that use them, so a definition never depends on other root elements of its file.
2. **Arena layout with typed indices**: `elements: Vec<Element>` (all flow nodes of all nested scopes), `flows: Vec<SequenceFlow>` and `expressions: Vec<Expression>`, addressed by `ElementIdx(u32)`, `FlowIdx(u32)` and `ExprId(u32)`. Each element stores its `parent` scope, its `incoming`/`outgoing` flows, its `boundary_events` and a `Behavior` enum that carries the type-specific data. `by_id: BTreeMap<String, ElementIdx>` maps BPMN IDs to indices.
3. **Expressions live in one table** (`expressions`). Elements refer to them by `ExprId`. M1 stores each one as source text tagged with its dialect (ADR-0023). M2 compiles the table into a parallel structure, so `agata-model` never depends on `agata-feel`.
4. **Serialization in M1**: every model type derives `serde`. `agata_model::codec::{encode, decode}` uses **postcard 1.x** (`default-features = false, features = ["alloc"]`). `COMPILED_FORMAT: i16` is the version and matches the `compiled_format smallint` column. Any change to a serialized type bumps `COMPILED_FORMAT`.
5. **On a format mismatch the engine recompiles** from the stored BPMN resource (`resource` table) instead of migrating bytes. `decode` returns `CodecError::FormatMismatch` for this case. The engine-side handling is M4.

## Consequences

- Lookups in the engine are O(1) index accesses. Cloning or caching a definition is one allocation tree.
- postcard is compact, `no_std`-capable (WASM-friendly) and has a stable wire format. It is not self-describing, so any change to a model type needs a version bump. This is safe because rule 5 falls back to recompiling.
- `by_id` duplicates every ID once. That is negligible.
- The architecture doc §3.5 should say "postcard" instead of "bincode/postcard", and "FEEL source in M1, compiled in M2" (see plan, *Architecture doc changes*).

## Alternatives considered

- **Do not store compiled bytes; recompile from XML on every cache miss.** This is simpler, but the schema already has `compiled NOT NULL`, and recompiling large models on each node start costs time. It stays available as the fallback (rule 5).
- **bincode**: unmaintained (RUSTSEC-2025-0141).
- **JSON (serde_json)**: self-describing and easy to debug, but 3 to 5 times larger and slower to decode. It is still used in tests for readable snapshots.
- **rkyv (zero-copy)**: fastest to load, but it adds `unsafe`-based validation and a heavier API for little gain, because definitions are decoded once per node.
- **A tree of `Box`ed nodes, or `Rc` graphs**: cycles in flow graphs make ownership awkward, and lookups by ID need a separate map anyway.

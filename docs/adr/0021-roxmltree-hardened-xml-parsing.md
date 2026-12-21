# ADR-0021: roxmltree with hardened options for BPMN XML parsing

- **Status:** Proposed
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m1-bpmn-parser.md`; requirements DEP-3, DEP-5, NFR-7, ADO-10; architecture §5 (tech stack lists "quick-xml/roxmltree")

## Context

`agata-model` turns untrusted BPMN XML into a compiled model. The parser must:

- resolve namespaces correctly (files use `bpmn:`, `bpmn2:`, a default namespace or any other prefix; DEP-5 also needs the namespace URI of every extension attribute);
- report the line and column of every error (DEP-3);
- resolve many forward references (`sourceRef`, `attachedToRef`, `default`, `messageRef`), which is much easier on a tree than on an event stream;
- resist hostile input: XXE, entity expansion ("billion laughs"), very large files, very deep nesting and huge element counts (NFR-7);
- stay pure Rust and portable, including WASM later (ADR-0018). The crate does no I/O.

The candidates, checked on docs.rs/crates.io on 2026-12-21, were:

- **roxmltree 0.21.3** (MIT OR Apache-2.0, MSRV 1.60, only dependency `memchr`). It builds a read-only DOM with namespace resolution. `ParsingOptions { allow_dtd: false (default), nodes_limit, entity_resolver }`. With `allow_dtd = false`, any document that contains a DTD, even an empty one, fails with an error. Since 0.21.2, element content is parsed iteratively, which fixed a stack overflow on deeply nested input. The default `positions` feature keeps byte ranges for nodes and attributes.
- **quick-xml 0.43.0**: a fast streaming pull parser. It does not expand custom entities. It exposes `DocType` as a raw event that the caller has to reject. Namespaces work through `NsReader`. Positions are byte offsets. To get a tree we would have to write our own builder and handle limits ourselves.

## Decision

`agata-model` parses BPMN with **roxmltree 0.21** and a hardened front end (`xml.rs`) that runs in this order:

1. **Byte size limit** (`Limits::max_bytes`, default 10 MiB). The check runs before any decoding.
2. **UTF-8 only**. A UTF-8 BOM is stripped. Any other encoding is rejected with `xml-encoding`.
3. **roxmltree** with `allow_dtd: false`, `nodes_limit: Limits::max_nodes` (default 250,000) and no entity resolver. A DTD, and therefore every custom or external entity, is rejected with `xml-dtd-forbidden`.
4. **Depth limit** (`Limits::max_depth`, default 64). An iterative walk runs before any recursive compilation step, so later recursion is bounded.
5. **Flow element limit** (`Limits::max_flow_elements`, default 10,000 per document) and **ID length limit** (255, which matches the `text` keys in the schema).

Line and column numbers come from Agata's own `LineIndex`, which is built once per document and looked up with binary search. It replaces `Document::text_pos_at`, which scans from the start of the input on every call and would make positions quadratic on large files.

## Consequences

- With DTDs off there are no custom entities at all, so XXE and entity expansion are structurally impossible, not just limited.
- The whole document is held in memory. Size and node limits bound this to a few tens of MB in the worst case, which is acceptable even on small nodes (ADO-10). The limits are configurable.
- BPMN files with a `<!DOCTYPE>` are rejected. Camunda Modeler, bpmn-js and Operaton never write one, so this is acceptable.
- Non-UTF-8 files (such as UTF-16 exports from very old tools) have to be converted first. The error message says so.
- roxmltree is read-only, so writing BPMN (for example in a future model migration tool) would need another crate. That is not a current requirement.

## Alternatives considered

- **quick-xml**: faster and streaming, but we would have to build our own tree and namespace and position handling, and write our own DTD rejection. That means more security-relevant code for no benefit at BPMN file sizes.
- **xml-rs / xmltree**: slower, less maintained, and handles DTDs weakly.
- **libxml2 bindings**: a C dependency (contradicts ADR-0018) and a long history of XXE CVEs.
- **serde-based deserialization (quick-xml + serde)**: BPMN's mixed content, open extension elements and need for positions fit typed serde structs badly, and every error would lose its context.

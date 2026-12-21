# ADR-0021: Hardened BPMN XML parsing: a quick-xml limit pre-scan, then roxmltree

- **Status:** Proposed
- **Date:** 2026-12-21 (revised after challenge round 1)
- **Source:** Plan `docs/plans/m1-bpmn-parser.md` (M1a); requirements DEP-3, DEP-5, ADO-10. Treating deployed BPMN as untrusted input is our interpretation of NFR-7. The plan proposes an explicit requirement for it (NFR-15).

## Context

`agata-model` turns untrusted BPMN XML into a compiled model. The parser must:

- resolve namespaces (any prefix, or a default namespace);
- report element positions (DEP-3);
- resolve forward references, which is easier on a tree;
- stay pure Rust and portable (ADR-0018);
- resist hostile input.

roxmltree 0.21.3 (MIT OR Apache-2.0, depends only on `memchr`) meets the first four. With `allow_dtd: false` it rejects every DTD, so it has no custom entities at all, and therefore no XXE or entity expansion. Since 0.21.2 it parses nested elements iteratively.

Challenge round 1 **measured** two DoS holes in roxmltree 0.21.3. Neither attributes nor `xmlns` declarations count against `nodes_limit`:

- One element with 65,535 attributes (644 KB) takes 5.3 s, because the duplicate-attribute check is O(n²). Fifteen such elements fit in 10 MiB.
- A root with 60,000 `xmlns:pN` declarations takes 3.85 s. Every descendant that declares a namespace copies all the inherited bindings. With many descendants, memory runs out.

## Decision

Parsing has two passes over the input, in this order. Any failure is a single fatal diagnostic.

1. **Size**: `len > max_bytes` (default 10 MiB) → `limit-size`. The check runs before any decoding.
2. **Encoding**: UTF-8 only. A BOM is stripped. Anything else → `xml-encoding`.
3. **Linear pre-scan with the quick-xml 0.43 tokenizer** (`Reader::from_str`). Attributes are counted with `with_checks(false)` and the count stops at the limit, so the duplicate check never runs at unbounded size. The pre-scan rejects:
   - a `DocType` event → `xml-dtd-forbidden`;
   - more than `max_depth` (64) open elements → `limit-depth`. Rejection happens at the first element that is too deep, so the pre-scan never builds a deep stack;
   - more than `max_elements` (100,000) element starts → `limit-elements`;
   - more than `max_attributes_per_element` (256) on one element, or more than `max_attributes` (250,000) in the whole document → `limit-attributes`;
   - more than `max_namespace_decls` (64) `xmlns`/`xmlns:*` declarations **in the whole document** → `limit-namespaces`. This bounds roxmltree's copying of inherited namespaces to 64 × 64 entries;
   - an attribute value longer than `max_attr_value_len`, or a text, CDATA, comment or PI longer than `max_text_len` (both 64 KiB) → `limit-value-length`;
   - malformed tokens → `xml-malformed`.
4. **roxmltree** with `allow_dtd: false`, `nodes_limit: max_nodes` (250,000, a backstop that includes text nodes), and no entity resolver. The DTD and node-limit errors map to the codes above. Any other error → `xml-malformed`.

The pre-scan is **conservative**: it counts every start tag and every attribute, including those in namespaces that are ignored later. Both parsers must accept a document. If they disagree about whether it is well-formed, the stricter one decides, so a disagreement can only lead to a rejection.

**Positions.** Compile code stores byte offsets (`u32`). Line and column numbers are computed once at the end, in a single forward pass over the text for all requested offsets (sorted): O(n + k log k) time, O(k) memory. Line breaks are `\n`, `\r\n` and a lone `\r`. Lines and columns are 1-based. **Columns count UTF-16 code units**, as bpmn-js, Monaco and LSP do. roxmltree's `text_pos_at` is not used, because it rescans from the start on every call.

**Limit on string length.** Values used as keys or names (IDs: 255 bytes; topics, variable names, literal assignees and candidates, form keys, decision keys: `max_name_len` 1 KiB) are checked in the semantic pass → `value-too-long`. Agata chooses these limits itself. The schema uses unbounded `text`, but btree index entries fail at roughly 2.7 KB (for example `event_subscription_lookup`), so values must stay well below that.

## Consequences

- XXE and entity expansion cannot happen at all. Attribute and namespace amplification is bounded before roxmltree runs.
- Peak memory is the input plus about 20 MB for the roxmltree nodes and about 16 MB for attributes at the defaults. Step 2 of the plan measures this with the challenge benchmark harness and records the real number here. On small nodes (ADO-10) operators can lower `max_bytes`.
- Two XML crates are dependencies (both MIT/Apache-2.0, pure Rust, built on `memchr`). The input is tokenized twice, which costs a few milliseconds for typical models of 1 MB or less.
- Documents with `<!DOCTYPE>`, more than 64 namespace declarations, or non-UTF-8 encoding are rejected. Camunda Modeler, Operaton and bpmn-js output declare about 10 namespaces and no DTD.

## Alternatives considered

- **roxmltree alone**: has the measured DoS holes described above.
- **A hand-written byte scanner as the pre-scan**: it would be new security-critical tokenizer code. quick-xml's tokenizer is widely used and fuzzed.
- **quick-xml alone, with our own tree builder and namespace resolution**: one parser and no differential risk, but about 300 more lines of security-relevant code (namespace scoping, entity unescaping, positions). This becomes the fallback if the two-pass approach causes problems.
- **libxml2**: a C dependency (ADR-0018) with a history of XXE.
- **serde-based deserialization**: fits BPMN's open extension elements badly, and positions get lost.

# ADR-0021: Hardened BPMN XML parsing: a quick-xml limit pre-scan, then roxmltree

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21 (revised after challenge rounds 1 and 2)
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
   - more than `max_ns_decls_per_element` (32) `xmlns`/`xmlns:*` declarations on one element, or more than `max_ns_in_scope` (64) bindings in scope at any element → `limit-namespaces`. The in-scope count is the sum of declarations along the ancestor chain, so a redeclared prefix counts twice and the count is conservative. In roxmltree 0.21.3, every element that declares a namespace copies the inherited bindings as `NamespaceIdx` entries (the values themselves are deduplicated) and checks each one against its own declarations. The work per such element is therefore at most 64 × 32 comparisons, and the memory at most 64 index entries. With at least 12 bytes per declaration, 10 MiB of input bounds the total to tens of millions of cheap operations (measured in step 2: see *Measurements*). A per-document count would wrongly reject harmless files, such as 100 elements that each declare `xmlns:xsi`;
   - a namespace URI (value of `xmlns` or `xmlns:*`) longer than `max_ns_uri_len` (512 bytes) → `limit-namespaces`. Review round 1 measured that roxmltree 0.21.3 `resolve_attributes` compares URI strings when local names are equal: 63 prefixes bound to 65,000-byte URIs that differ only at the end, plus 3,960 elements using all 63 prefixes (6.3 MB), took 17.4 s of CPU (CWE-407). With the cap the same shape is rejected in the pre-scan, and the worst accepted shape (same elements, 512-byte URIs) takes about 213 ms;
   - a **text run** longer than `max_text_len` (64 KiB) → `limit-value-length`. A text run is the sum of all consecutive `Text`, `GeneralRef` and `CData` events (and comments in between) up to the next start or end tag. quick-xml splits text at every entity reference and emits each CDATA section on its own, while roxmltree merges them into one node, so checking each token separately can be bypassed (measured in challenge round 2: 10.5 MB text nodes);
   - an attribute value longer than `max_attr_value_len` (64 KiB), or a single comment or PI longer than `max_text_len` → `limit-value-length`;
   - malformed tokens → `xml-malformed`.
4. **roxmltree** with `allow_dtd: false`, `nodes_limit: max_nodes` (250,000, a backstop that includes text nodes), and no entity resolver. The DTD and node-limit errors map to the codes above. Any other error → `xml-malformed`.

**Per token or per merged run.** Attribute counts, the length of an attribute value, and the length of a comment or PI are checked per token. An attribute value is one token, and its raw length is at least its decoded length. Text is checked per merged run (see above). Namespace bindings are checked per element and per scope. Depth, element count and total attribute count are checked across the whole document. As a second line of defense, `expr::classify_*` enforces `max_expr_len` (64 KiB) on the decoded, merged string that roxmltree returns.

The pre-scan is **conservative**: it counts every start tag and every attribute, including those in namespaces that are ignored later. Both parsers must accept a document. If they disagree about whether it is well-formed, the stricter one decides, so a disagreement can only lead to a rejection.

**Positions.** Compile code stores byte offsets (`u32`). Line and column numbers are computed once at the end, in a single forward pass over the text for all requested offsets (sorted): O(n + k log k) time, O(k) memory. Line breaks are `\n`, `\r\n` and a lone `\r`. Lines and columns are 1-based. **Columns count UTF-16 code units**, as bpmn-js, Monaco and LSP do. roxmltree's `text_pos_at` is not used, because it rescans from the start on every call.

**Limit on string length.** Values used as keys or names (IDs: 255 bytes; topics, variable names, literal assignees and candidates, form keys, decision keys: `max_name_len` 1 KiB) are checked in the semantic pass → `value-too-long`. Agata chooses these limits itself. The schema uses unbounded `text`, but btree index entries fail at roughly 2.7 KB (for example `event_subscription_lookup`), so values must stay well below that.

## Consequences

- XXE and entity expansion cannot happen at all. Attribute and namespace amplification is bounded before roxmltree runs.
- Downstream parsers of expression text (FEEL in M2) need their own nesting limits. Input length limits do not bound recursion depth.
- Peak memory is the input plus at most about 36 MB at the defaults (measured in step 2, see *Measurements*). On small nodes (ADO-10) operators can lower `max_bytes`.
- The pre-scan does not bound the number of **distinct** namespace URIs. roxmltree's own table (`u16`) does, and its `NamespacesLimitReached` maps to `limit-namespaces`. Likewise comments and PIs are not elements, so `max_nodes` is the only limit on them (`limit-nodes`). Both backstops are tested (`maps_roxmltree_limits_to_limit_codes`).
- Two XML crates are dependencies (both MIT/Apache-2.0, pure Rust, built on `memchr`). The input is tokenized twice, which costs a few milliseconds for typical models of 1 MB or less.
- Documents with `<!DOCTYPE>`, more than 64 namespace bindings in scope or 32 declarations on one element, or non-UTF-8 encoding are rejected. Camunda Modeler, Operaton and bpmn-js output declare about 10 namespaces and no DTD.
- `MAX_MAPPING_DEPTH` (32, for nested lists and maps in I/O parameters) is a fixed model invariant, not a configurable limit.

## Measurements (M1a step 2)

Peak heap allocated during `parse_bpmn` (front end only), not counting the input buffer. Release build, counting global allocator, Windows 11 x86_64, 2026-12-21. Each generator stays just inside the default limits, so it reaches roxmltree. Harness: `bench3` in the session scratchpad (derived from the challenge harness `bench2`).

| Generator | Input | Result | Peak heap | Time |
|---|---|---|---|---|
| 83,000 × `<x>t</x><!---->` (249k nodes) | 1.2 MB | ok | 17.9 MB | 17 ms |
| 99,999 × `<x/>` | 0.4 MB | ok | 7.2 MB | 7 ms |
| 976 elements × 256 attributes, values padded to 10 MiB | 10.4 MB | ok | 18.1 MB | 69 ms |
| the same with entity-only values (decoded into owned strings) | 9.4 MB | ok | 24.1 MB | 115 ms |
| 64 KiB text runs that start with an entity | 10.4 MB | ok | 10.5 MB | 32 ms |
| 31 bindings + about 2,029 siblings × 32 unique URIs | 1.2 MB | ok | 7.8 MB | 51 ms |
| 31 bindings + 7,770 siblings × 32 bindings to one URI | 3.4 MB | ok | 19.5 MB | 45 ms |
| 100k elements, 200k attributes, 100k text nodes, all entity-escaped | 7.7 MB | ok | 36.0 MB | 98 ms |
| 63-level chains with 2 attributes, 100k elements | 1.9 MB | ok | 28.8 MB | 26 ms |
| 63 prefixes on 65,000-byte URIs differing at the end + 3,960 elements using all prefixes (`uri 3960 65000`), without `max_ns_uri_len` | 6.3 MB | ok | not measured | 17.4 s |
| the same, with `max_ns_uri_len` = 512 | 6.3 MB | `limit-namespaces` | not measured | 0.6 ms |
| the same shape with 512-byte URIs (`uri 3960 512`), the worst accepted case | 2.3 MB | ok | not measured | 209 ms |
| 970 processes, each with a 130-character supplementary-plane ID and 254 unknown vendor attributes (`diag 970 254`), with an unbounded diagnostic list (fix round 1) | 2.9 MB | `too-many-diagnostics` | 192.5 MB | not measured |
| the same, with the diagnostic sink bounded at `max_diagnostics` (a heap that evicts the last in document order) | 2.9 MB | 201 diagnostics | 18.4 MB | 171 ms |

Pre-scan rejections (tests 8–18b) stop at the offending token and allocate almost nothing beyond the input.

## Alternatives considered

- **roxmltree alone**: has the measured DoS holes described above.
- **A hand-written byte scanner as the pre-scan**: it would be new security-critical tokenizer code. quick-xml's tokenizer is widely used and fuzzed.
- **quick-xml alone, with our own tree builder and namespace resolution**: one parser and no differential risk, but about 300 more lines of security-relevant code (namespace scoping, entity unescaping, positions). This becomes the fallback if the two-pass approach causes problems.
- **libxml2**: a C dependency (ADR-0018) with a history of XXE.
- **serde-based deserialization**: fits BPMN's open extension elements badly, and positions get lost.

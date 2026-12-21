# M1a review round 1: fix list

Verdicts: code-reviewer **APPROVE WITH NITS**; security-scanner **overall risk medium** (1 HIGH, 2 LOW, 1 INFO).

The reproducers are in the session scratchpad `C:\Users\alex\AppData\Local\Temp\claude\s\525957726363\scratchpad\` (`sec1`, `sec2`).

## Must fix

**S-HIGH-1: CPU DoS through long namespace URIs** (CWE-407)
- roxmltree 0.21.3 `resolve_attributes` compares URI strings when local names are equal.
- Exploit: 63 prefixes bound to 65,000-byte URIs that differ only at the end, plus 3,960 elements of the form `<e p1:a="" … p63:a=""/>`. A 6.3 MB document is accepted after 17.4 s of CPU.
- Fix:
  - Add `Limits::max_ns_uri_len` (default 512 B), checked in the pre-scan on `xmlns` and `xmlns:*` values and reported as `limit-namespaces`. With the cap, the worst case measures 213 ms.
  - Add a hostile test with that exact shape (no wall-clock assert).
  - Add a row to the measurement table in ADR-0021.
  - Reproducer: `sec1/src/bin/uri.rs` (`uri 3960 65000`).

## Fix in the same round (cheap)

1. **S-LOW-1: the `encoding` declaration is ignored.** In the pre-scan, read `Decl::encoding()`. Anything other than absent or case-insensitive `UTF-8` → `xml-encoding`. Also reject a second BOM, i.e. a leading U+FEFF that remains after the first one is stripped.
2. **S-LOW-2 / R-minor-3: echoed values and IDs.**
   - Replace the three copies of `excerpt` (`xml/mod.rs`, `flows.rs`, `process.rs`) with **one** helper. It caps at 120 chars and escapes control and bidi characters.
   - Use it for every echoed value: the `camunda:type` message, the topic in `java-delegate-as-external-task`, and every other message that quotes input.
   - Truncate `Diagnostic.element_id` in `Sink::push`.
   - IDs must be an **NCName** (BPMN `xsd:ID`; Camunda validates against the XSD, so this is compatible). Otherwise report `invalid-attribute`.
   - Derived Java-delegate topics: reject C0/C1 control and bidi characters.
3. **R-minor-1: error cascades.** When `compile_nodes` drops a flow node (missing or too-long ID), it must record that. Suppress `no-start-event` and `unreachable`, and do not emit `unresolved-reference` for flows to the dropped node. Test: `<startEvent/>` without an id, plus an end event → only `missing-id`.
4. **R-minor-2: lone `=`.** An empty source after the `=` prefix counts as empty: `invalid-attribute` for conditions, absent for values. Add a test.
5. **R-minor-4: diagnostic cap.** Make the cap keep the first 200 in **document order**: collect, sort, then cap. Remove the duplicate cap in `Collector`.
6. **R-minor-5: proptest oracle.** On `Ok`, assert:
   - every `ElementIdx`, `FlowIdx` and `ExprId` is in range;
   - `by_id` and `flow_by_id` are consistent with the arrays;
   - `line >= 1` on elements, flows and expressions.

   On `Err`, every error diagnostic has a position unless it is a `limit-*` error.
7. **S-INFO-1 / R-nit: `unreachable!` at `compile/nodes.rs:211`.** Replace it with an `unsupported-element` diagnostic.
8. **R-nits:**
   - `ExprId` derives `Hash`, `PartialOrd` and `Ord`.
   - Add `CompiledProcess::{element, flow, expression}` accessors.
   - `ParseError`'s Display includes the first error.
   - Remove the unused `ElementKind`, `from_xml_name` and `ns::is_extension` from `lib.rs`, or reuse `FLOW_ELEMENTS` / `VendorNs`.

## Docs stage (not now)

- ADR-0021/0022:
  - `MAX_MAPPING_DEPTH` is a fixed model invariant, not a configurable limit;
  - policy: model enums are deliberately not `non_exhaustive`;
  - note for M4: `offset`/`line` are part of equality and serialization.
- README/rustdoc: `ParsedBpmn.processes` can be empty (warning only); the engine must check for that.
- R-nit: `max_list_items` is applied per attribute, not cumulatively. Document it; the total is bounded by `max_expressions`.

## Not addressed now

- An upstream report to roxmltree (compare namespace indices instead of URI strings). This is optional, and the owner decides.
- `cargo audit`, `cargo deny` and `gitleaks` are not installed, so those scans could not run. The owner decides whether to install them.

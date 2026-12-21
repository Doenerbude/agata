# M1a review round 2: fix list

Verdicts: code-reviewer **APPROVE WITH NITS**; security-scanner **medium**.
- HIGH-1, LOW-1 and INFO-1 are closed.
- No bypass found in 4M differential documents and 3M panic mutations.

## Must fix

**S-MEDIUM-1 / R-minor-1: diagnostics are collected without a cap before sorting** (CWE-770)
- Regression from fix round 1: `Sink` in `compile/mod.rs` stores every diagnostic and caps only after `sort_by_key`.
- Exploit: 970 processes, each with a 130-character supplementary-plane ID and 254 unknown vendor attributes. Measured: 2.9 MB of input reaches a 192.5 MB peak heap.
- Fix:
  - keep the sink bounded at `max_diagnostics` while keeping the first diagnostics in document order: a `BinaryHeap` keyed by `(offset, seq)` that evicts the largest key when full;
  - track the worst severity among evicted diagnostics for the `too-many-diagnostics` marker;
  - format messages only for diagnostics that are kept, where practical.
- Test: a scaled version of the exploit asserts that at most `max_diagnostics` + 1 diagnostics are kept and that the kept ones are the first in document order.
- Add a measurement row to ADR-0021, using the reproducer `scratchpad/sec1/src/bin/diag.rs` (`diag 970 254`).

## Fix in the same round

1. **R-minor-2: `element_id` loses data for long valid IDs.** IDs that passed validation (NCName, length at most `max_id_len`) are kept unchanged in `Diagnostic.element_id`. Apply `quote` only to IDs that were not validated. Test: a valid 200-character ID appears unchanged in `element_id`.
2. **S-LOW-1: invisible and line-separator characters.**
   - Extend `is_unsafe_char` with:
     - `\u{200B}`–`\u{200D}`, `\u{2028}`, `\u{2029}`, `\u{2060}`–`\u{2064}`;
     - `\u{FEFF}`, `\u{FFF9}`–`\u{FFFB}`, `\u{E0000}`–`\u{E007F}`;
     - `\u{180E}`, `\u{3164}`, `\u{115F}`, `\u{1160}`.
   - Apply it in `is_ncname`, in derived topics and in `quote`, where these characters are escaped.
   - Test: each character is rejected in an ID and in a topic, and escaped in a message.
3. **R-nit: accessors.** Add `get_element`, `get_flow` and `get_expression` returning `Option`, next to the panicking accessors.

# M1 challenge: findings and resolutions

## Resolution of challenge rounds 1 and 2

| Finding | Resolution |
|---|---|
| DA-1 BLOCKER: attribute and xmlns DoS | quick-xml pre-scan with per-element and per-document attribute limits, a namespace limit (metric revised in R2-2), depth, element and value-length limits (ADR-0021, §2.4); tests 13–18; memory measured in step 2; "tens of MB" claim corrected |
| DA-2 BLOCKER: 17 steps | Split: M1a has 8 steps (§4), using the DA's cut. M1b is in §8. The codec moves to M4 (§9) |
| DA-3 MAJOR: format, recompile, skew, decode | → **M4**. ADR-0022 point 5 lists the four questions the M4 ADR must answer; ADR-0025 records the topic-stability dependency |
| DA-4 MAJOR: string and expansion limits | `max_name_len`, `max_id_len`, `max_attr_value_len`/`max_text_len`, `max_list_items`, `max_expressions`; messages and errors interned (ADR-0022, from M1b); positions without a per-line index (O(k) memory) |
| DA-5 MAJOR: model before engine | (a) multi-instance body identity, (c) multi-instance retry and (d) inclusive reachability → M1b/M5 or when enabled; (b) `Owner::{Process, Element, Flow}` in M1a |
| DA-6 minor: ADR-0023 | (a) the Zeebe difference is stated; (b) `=` first, plus the full-wrap rule for conditions (tests 36, 39); (c) `offset` is stored (test 37); (d) the override is listed as a rejected alternative |
| DA-7 minor: depth/recursion | Pre-scan rejects at depth 65 on any input size; test 17 uses 10 MiB on a 2 MiB stack; iterative walks (test 88); list/map recursion bounded by depth |
| DA-8 minor: flaky timing | No wall-clock asserts; inputs sized so superlinear behavior would be obvious; 10 s guard |
| DA-9 minor: chrono/WASM | No chrono in M1a. Timer syntax is M1b, with a note to use a hand-written parser or a local `chrono` with `default-features = false` |
| DA-10 minor: factual errors | The ADR-0021 255/text claim is corrected; Q3 is rewritten (the topic is an expression); NFR-7 is marked "interpreted", and NFR-15 is proposed |
| DA-11 minor: Camunda deviations | Boolean rules (ADR-0024 point 5); `no-executable-process` is a warning; send task/message throw → M1b and APPROVE (Q1); message-start uniqueness → M1b (in the document) and M4 (across deployments) |
| DA-12 minor: columns, CR | UTF-16 columns; a lone `\r` is a line break (tests 5, 6) |
| **R2-1 MAJOR: text limit bypass (W2/W3)** | The pre-scan sums `Text`/`GeneralRef`/`CData` lengths per run between tags (§2.4); `max_expr_len` is checked on the merged string in `expr::classify_*`; tests 18a, 18b, 41a; ADR-0021 records which limits apply per token and which per merged run; M2 hand-over note added (§9a) |
| R2-2 minor: namespace metric | A per-document count is replaced by `max_ns_in_scope` (64) plus `max_ns_decls_per_element` (32); test 15 updated, plus a harmless-file test; ADR-0021 copy-cost sentence corrected |
| R2-3 minor: fixture review timing | The bpmn-expert review moves to step 8, where `order-m1a.bpmn` is first used |
| BX-1 `isExecutable` | Adopted (ADR-0024 point 1; tests 25–30). Fixture uses `isExecutable="true"` |
| BX-2 defaults and conditions | Adopted: exclusive-gateway errors, activity warnings, event conditions kept, `default` placement, outgoing order, empty conditions (rules 7–11; tests 47, 55–61) |
| BX-3 I/O matrix | M1a rows adopted (rule 14, test 77). Catch, boundary and multi-instance rows → M1b |
| BX-4 expressions | Adopted: `=` warning on camunda/operaton attributes, script languages rejected, `camunda:resource`/`xsi:type`, the `\${` note for M2, field lists (ADR-0023) |
| BX-5 Q1/Q3 | Q1: none throw included, conditional on APPROVE; send task/message throw → M1b. Q3: the topic is an expression; `errorCode` is literal (M1b) |
| BX-6.1 none + timer start, message names across processes | → M1b (timer and message starts do not exist in M1a) |
| BX-6.3 `errorRef` warning, QName `messageRef` | → M1b |
| BX-6.4/6.5 boundary rules | → M1b (kept as they are) |
| BX-6.6 multi-instance rules and aliases | → M1b |
| BX-6.7 timers | → M1b |
| BX-6.8 booleans | Adopted (ADR-0024 point 5) |
| BX-6.9 receive task message optional | → M1b |
| BX-6.10 `humanPerformer`/`potentialOwner` | Adopted (rule 13, test 69) |
| BX-6.11 explicit classification | Adopted: `initiator`, start-event form, `isStartableInTasklist` stored; job/task priority and `errorEventDefinition` warn |
| BX test changes | 21 → test 26 (inverted); 22 → test 28; 53 → tests 58/59; new tests 47, 61, 69; multi-instance/timer/`errorRef`/`tns:`/receive tests → M1b; the kitchen sink uses a signal throw |

---



---

# Round 1 findings (verbatim)


These findings come from the devils-advocate (DA) and the bpmn-expert (BX). The planner must resolve every item and record in the plan how each one was resolved.

## Orchestrator directives for the revision

- **Split (DA #2):** revise the plan to **M1a** (this `/feature` run, ≤ 8 steps, using the DA's proposed cut below). Add a section "M1b – deferred" listing its scope, to be planned together with M5. Move the **codec/serialization (old step 16) and ADR-0022 points 4–5 to M4**.
- **Owner questions:** keep Q1–Q4 for the APPROVE gate, but put the BX recommendation next to each one.
- Apply the BX corrections only where they concern M1a scope. Record the rest in the M1b section, so nothing gets lost.

## Devils-advocate (verdict: REWORK)

1. **BLOCKER: XML DoS holes that were measured, not guessed.** In roxmltree 0.21.3 with `allow_dtd:false, nodes_limit:250k`, attributes and xmlns declarations do not count against `nodes_limit`. The benchmark is in the scratchpad at `C:\Users\alex\AppData\Local\Temp\claude\s\525957726363\scratchpad\bench\src\main.rs`.
   - (a) One element with 65,535 attributes (644 KB) takes **5.3 s**, because the duplicate-attribute check is O(n²) (`parse.rs:1048`). About 15 such elements fit in 10 MiB, which is roughly 80 s of CPU.
   - (b) A root with 60,000 `xmlns:pN` declarations takes 3.85 s. Every child that adds an xmlns copies all the inherited bindings (`parse.rs:979-1003`). With 250k children that is about 50 s of CPU and about 30 GB of memory, so the process dies from running out of memory.

   **Fix:** a linear pre-scan before roxmltree, using the quick-xml tokenizer or a byte scanner. It enforces `max_attributes_per_element` (~256), `max_namespace_decls` (~64 per document), `max_depth`, `max_attr_value_len` and `max_text_len`. Add both cases as hostile tests with a work bound. Correct ADR-0021's claim of "a few tens of MB in the worst case".
2. **BLOCKER: 17 steps exceeds the `/feature` limit of about 8.** The proposed **M1a** (8 steps):
   1. diagnostics + options
   2. hardened XML front end with the pre-scan (#1), `LineIndex`, hostile fixtures and a front-end proptest
   3. definitions, processes, IDs and process attributes
   4. the `expr` and `ext` helpers
   5. flow nodes, gateways, flows, conditions and defaults (old steps 6+7), with the classification table
   6. tasks: external service + ADR-0025 delegates, user, manual/none, business rule (old step 10)
   7. I/O mappings, properties, async flags and `failedJobRetryTimeCycle` (old step 13 + the async part of 12)
   8. graph validation for the subset, one Camunda Modeler fixture and a never-panics proptest

   Anything not yet compiled stays `unsupported-element`. **M1b** (planned with M5) covers events and timer syntax (old 8, 9), boundary events, subprocess and call activity (old 11), multi-instance (rest of 12), and the realistic fixtures and golden file (old 15). The **codec (old 16) moves to M4**.
3. **MAJOR: "recompile on format mismatch" in ADR-0022 contradicts ADR-0025 and breaks rolling upgrades (NFR-5).**
   - (a) A rule change plus a format bump silently changes the topics of definitions that are already deployed, and workers stop receiving tasks.
   - (b) Node v1 cannot run a definition that node v2 compiled with a feature v1 lacks.
   - (c) postcard is not self-describing, so reordering enum variants without a bump decodes into the wrong behavior.
   - (d) `decode` does not validate indices, so `get()` can panic.

   **Fix:** decide whether the frozen bytes or the XML plus the current parser is authoritative for semantics; define how older nodes handle newer formats; recompile in memory only; add a CI guard with committed blobs plus a test that fails on a byte change without a bump; validate in `decode`. Mostly M4 work, so it goes there.
4. **MAJOR: no limits on string length or expansion.**
   - (a) A 5 MB message name used by 10k events, if copied into each element, takes about 50 GB. The same applies to `errorCode`.
   - (b) A 10 MiB `candidateUsers` list becomes about 5M `Expression`s.
   - (c) A 3 KB message name or topic passes M1 and then fails the btree index `event_subscription_lookup` (migration line ~215) at runtime.
   - (d) `LineIndex Vec<usize>` for 10 MiB of newlines is 80 MB.

   **Fix:** `max_value_len` (~1–2 KB for names, topics and IDs; ~64 KB for expressions); intern messages and errors in one table and reference them by index; cap list items and the number of expressions per process; use `u32` offsets or a forward cursor.
5. **MAJOR: model types are designed before the engine needs them.**
   - (a) The multi-instance body has no element identity (architecture §3.3 needs it as a scope).
   - (b) `Expression.owner: Option<ElementIdx>` cannot name a sequence flow, so `migrate check` cannot locate JUEL conditions.
   - (c) `MultiInstance` lacks `retry_time_cycle`.
   - (d) There is no slot for inclusive-gateway reachability (architecture §3.3/§3.5).

   **Fix:** the split (design events and multi-instance in M1b with M5), plus an `Owner::{Process, Element, Flow}` type.
6. **minor: weaknesses of ADR-0023.**
   - (a) Unmarked expression fields are read as FEEL. This deliberately differs from Zeebe (which requires `=`); say so in the ADR.
   - (b) A bare FEEL condition with `"${"` inside a string literal is misclassified as JUEL.
   - (c) The `=` and the source offset are dropped, so M2 errors cannot be located. Store the start offset.
   - (d) The `agata:expressionLanguage` override on definitions/process is not listed in the ADR as either chosen or rejected.
7. **minor: depth and recursion.**
   - Test 14 at depth 10k is too shallow: 10 MiB allows about 1.4M levels. Test near the maximum on a 2 MiB thread.
   - All graph walks must be iterative.
   - Bound the `MappingValue` nesting depth when decoding.
8. **minor: wall-clock asserts in tests 11 and 16 will be flaky.** Use work counters or generous bounds; move timing to benches.
9. **minor: `chrono.workspace` pulls in the `clock` feature and `iana-time-zone`,** which is not WASM-friendly (ADR-0018). Declare chrono locally with `default-features=false`, or hand-write the ISO 8601 parser.
10. **minor: factual errors.**
    - ADR-0021 says "255 matches the text keys", but the schema uses unbounded `text`.
    - Q3 says topics are "literal only", but `ExternalTaskDef.topic` is an `ExprId`.
    - The NFR-7 reference for hardened parsing is an interpretation: say so, or add a requirement.
11. **minor: Camunda deviations** (BX confirms them below): boolean case sensitivity, `no-executable-process`, `sendTask`/message throw with `camunda:type="external"`, message-start uniqueness across definitions in M4.
12. **minor: diagnostic column units.** Columns count chars, but bpmn-js, Monaco and LSP use UTF-16. Files with only CR line endings put everything on line 1. Document the unit or emit UTF-16 columns.

## bpmn-expert (checked against the Camunda 7 `BpmnParse.java` source; line numbers refer to it)

1. **isExecutable** (l.560–574):
   - A **missing attribute means skipped**, with the warning `missing-is-executable`. `false` is also skipped. Only "true" (case-insensitive) is executable.
   - Skipped processes are never parsed and produce **no** diagnostics.
   - Every executable process becomes its own definition. An error in any of them fails the whole resource. Collaboration is metadata.
   - A file without an executable process deploys in Camunda. **Recommendation:** the parser returns a *warning* (Ok with 0 processes), and the M4 deploy layer rejects a deployment that has no definitions at all.
   - Any value other than true/false → `invalid-attribute`.
   - Keep `duplicate-id` document-wide.
   - The bpmn-js fixture must set `isExecutable="true"`, because bpmn-js defaults to false.
   - Test 21: rename it to `missing_is_executable_is_skipped_with_warning` and invert it.
2. **Default flows and conditions:**
   - The spec says a condition on the default flow is ignored ("MUST NOT" is too strong).
   - **On an exclusive gateway, Camunda raises errors** for:
     - (a) no outgoing flow
     - (b) exactly one outgoing flow that has a condition
     - (c) a default flow that has a condition
     - (d) a default is set and another flow has no condition
     - (e) no default and more than one unconditioned flow

     No default and exactly one unconditioned flow is only a warning.
   - On activities and inclusive gateways, a condition on the default flow is silently ignored → warning `condition-ignored`.
   - **Conditions on flows leaving events (start, catch, boundary) are evaluated by Camunda. Keep them; do not drop them.**
   - A parallel gateway ignores conditions (the warning is fine).
   - `default` is valid only on activities and exclusive/inclusive gateways; anywhere else → `invalid-attribute`.
   - **`Element.outgoing` must follow `sequenceFlow` document order** (M3's exclusive gateway relies on it). Pin this with a test.
   - An empty `<conditionExpression/>` → `invalid-attribute`.
   - A default flow on a gateway with one outgoing flow is valid.
3. **Where I/O mappings are allowed:**

   | Element | Input | Output |
   |---|---|---|
   | Tasks, embedded subprocess, call activity, intermediate catch event, intermediate throw event | yes | yes |
   | End event | yes | **error** |
   | Start event, boundary event, gateways, event subprocess | **error** | **error** |
   | Multi-instance activity | yes | **error** |

   An I/O mapping makes the activity a variable scope; on a multi-instance activity, the body is that scope.
4. **Expressions (ADR-0023):**
   - Keep the `=` rule, but **warn** when a `camunda:`/`operaton:` value field starts with `=` ("FEEL in Agata, literal in Camunda 7").
   - Unmarked condition fields are safe to read as FEEL: in C7 they would fail anyway.
   - Any `language` attribute makes it a script condition → reject. Also reject `camunda:resource` on a condition and an `xsi:type` other than `tFormalExpression`.
   - `\${` is a JUEL escape; M2 must handle it (note this in the ADR).
   - **Expression fields in C7:**
     - assignee, candidate lists (per item), due and follow-up date, priority, formKey/formRef/formRefVersion
     - timers
     - **`camunda:topic`**, taskPriority, jobPriority
     - calledElement and its version/versionTag/tenantId
     - decisionRef and its version/tenant
     - `in businessKey`, `sourceExpression`
     - message `name` (except on message start events, where an expression is an error)
     - `errorMessage`
     - `failedJobRetryTimeCycle`
     - `camunda:collection`: a variable *name* if it contains no `{`, otherwise an expression.
   - **Literal only, never classify:** `errorCode`, escalationCode, `elementVariable`, `resultVariable`, the `*Variable` attributes, `in/out source`/`target`, `class`, `versionTag`, and the enum attributes.
5. **Q1:** accept none intermediate throw events as pass-through. Camunda does, and they are common. Message throw, message end and send task **without** an implementation are also pass-through in Camunda; **with** `camunda:type="external"` they are external tasks (an S item, raise it at APPROVE). **Q3:** the topic **is** an expression in Camunda, so drop the literal-only restriction. `errorCode` is literal only, and `${x}` is stored literally, not rejected (an optional warning).
6. **Rule corrections:**
   1. Rule 5: a none start together with a timer start, or two timer starts, is an **error** in C7 (l.987–996). Check message-start names for duplicates across all processes in the document (the cross-deployment check is M4).
   2. Rule 6 is correct.
   3. Rule 4: an unresolved `errorRef` on error end, boundary or catch events → **warning**, and the ref string becomes the error code (C7 behavior). A *missing* `errorRef` on an error end event is an error. Resolve `messageRef` as a QName: `tns:Msg_1` must resolve when the prefix maps to `targetNamespace`.
   4. Rule 12: keep `error-boundary-non-interrupting` as an error.
   5. Rule 13: keep it. M3 note: a boundary event on a multi-instance activity attaches to the body.
   6. Rule 16: loopCardinality **and** collection together → warning, cardinality wins; neither → error. `elementVariable` without a collection → error. Support the **`loopDataInputRef` / `inputDataItem@name` aliases**. Outputs on a multi-instance activity → error. Add `retry_time_cycle` to `MultiInstance`.
   7. Rule 10 (timers):
      - Keep the error for multiple definitions; all missing → error.
      - Warn when `timeCycle` is used on an interrupting boundary or a catch event.
      - Duration syntax is `xs:duration`: `PnW` only on its own, fractional seconds allowed.
      - Cycles: `R[n]/start/dur`, `R[n]/dur/end`, `R[n]/dur`.
      - Cron is Quartz syntax (6–7 fields, seconds first, `?`).
   8. Rule 18 (booleans): BPMN booleans accept true/false, anything else → `invalid-attribute`. Case-insensitive synonyms are a harmless superset.
   9. A receive task's `messageRef` is **optional**, so the model is `ReceiveTask(Option<MessageDef>)`.
   10. `humanPerformer` / `potentialOwner`: support them.
       - `humanPerformer` → assignee.
       - `potentialOwner` `user(x)` → candidate user; `group(x)` or a plain item → candidate group.
       - Two `humanPerformer` elements, or one together with `camunda:assignee` → error.
   11. Classify these explicitly:
       - `camunda:initiator`: store.
       - start-event `formKey`/`formRef`: store or warn.
       - process `jobPriority`/`taskPriority`: store or warn.
       - `isStartableInTasklist`: store or warn.
       - `camunda:errorEventDefinition` on external tasks: `ignored-extension` warning.
       - `camunda:resultVariable` with `class`/`delegateExpression`: an error in C7, a warning in Agata (fine).

**BX test changes:**
- Test 21: invert (skipped with a warning).
- Test 22: warning or error, per item 1.
- Test 53: split into "exclusive gateway → error" and "activity/inclusive gateway → warning".
- New: event outgoing condition kept.
- New: outgoing order follows `sequenceFlow` document order.
- Test 101: change to the new multi-instance rule.
- Test 108: extend to the full matrix.
- New: the multi-instance aliases.
- New: none start + timer start → error.
- New: receive task without a message.
- New: unresolved `errorRef` → warning.
- New: `tns:` `messageRef`.
- Test 46 and the kitchen-sink fixture: use a signal throw instead of the none throw.

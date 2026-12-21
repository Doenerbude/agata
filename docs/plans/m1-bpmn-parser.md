# M1 – `agata-model`: BPMN parser and validation (revision 2: M1a for this run, M1b deferred)

- **Milestone:** M1 (docs/03-architecture.md §12). This run implements **M1a**. **M1b** is planned together with M5 (§8).
- **Branch:** `feat/m1-bpmn-parser`
- **Status:** Revised after challenge round 1 (`m1-bpmn-parser.challenge-r1.md`, verdict REWORK) and round 2 (PROCEED WITH CHANGES; rows R2-x). See §6 for how each finding was resolved.
- **ADRs (Proposed, revised):**
  - [0021](../adr/0021-roxmltree-hardened-xml-parsing.md) pre-scan + roxmltree, limits, positions
  - [0022](../adr/0022-compiled-process-model-and-format.md) arena model + expression table, byte format deferred to M4
  - [0023](../adr/0023-expression-dialect-tagging.md) expression dialects
  - [0024](../adr/0024-unsupported-elements-and-extensions.md) element policy, extensions, diagnostics
  - [0025](../adr/0025-java-delegate-topic-derivation.md) Java delegate topics

---

## 1. Goal & scope (M1a)

Turn untrusted BPMN 2.0 XML (written by Camunda Modeler 5.x, Operaton or bpmn-js) into validated, self-contained `CompiledProcess` values for the **element subset that the M3 engine core needs**. Every problem and every ignored part is reported with a stable code, the element ID, and the line and column. The crate stays pure: no I/O, no FEEL, no DB, no persisted format.

### Requirements covered by M1a

| ID | Prio | M1a delivers |
|---|---|---|
| DEP-3 | M | Stable diagnostic codes with element ID, line and UTF-16 column; all errors collected; unsupported elements rejected with a "planned: …" hint |
| DEP-5 | M | `camunda:`, `operaton:` and `agata:` are equivalent |
| ENG-2/3 (part) | M | None start event; none and terminate end events |
| ENG-4 (M part) | M | Exclusive and parallel gateways, with Camunda's exclusive-gateway rules. Inclusive and event-based gateways are parsed but rejected |
| ENG-5 (part) | M | Service tasks (external, plus Java delegates per ADR-0010/0025), user tasks, business rule tasks (DMN ref or external), manual tasks, none tasks |
| ENG-10 | M | `asyncBefore`/`asyncAfter`/`async`/`exclusive`, `failedJobRetryTimeCycle` |
| ENG-13 | M | `camunda:inputOutput` (text, `list`, `map`) with Camunda's matrix of allowed elements |
| UT-1, UT-3 | M | Assignee, candidates (including `humanPerformer`/`potentialOwner`), due and follow-up dates, priority, `formKey`/`formRef` |
| ENG-12/21 | M/S | Expressions stored as `Literal`/`Feel`/`Juel` source with their location (ADR-0023) |
| NFR-7 (interpreted), proposed NFR-15 | M | Hardened parsing: no DTD, a pre-scan against attribute, namespace and text-run amplification, limits on size, depth, elements and value length; never panics |

Also covered, conditional on Q1 at APPROVE: **none intermediate throw events** as pass-through elements.

### Out of scope for M1a

- **M1b (with M5):** message and timer start events; error end events; intermediate catch events; boundary events; receive tasks; message throw, message end and send tasks; timer syntax; embedded subprocesses; call activities; multi-instance; the full fixture set and golden file. Until then these elements produce `unsupported-element` with the hint "planned: M1b". Details are in §8.
- **M4:** the persisted byte format and its codec (ADR-0022 point 5), and the deploy-level rules (§9).
- Always out of scope here: FEEL/JUEL parsing and translation (M2), execution, DMN parsing, S/C elements, the `migrate check` CLI, and writing BPMN.

---

## 2. Design

### 2.1 Dependencies (`crates/agata-model`)

| Crate | Spec | Why |
|---|---|---|
| `roxmltree` | `0.21` (default features: `std`, `positions`) | DOM, namespaces, byte ranges (ADR-0021) |
| `quick-xml` | `0.43`, default features | Linear limit pre-scan (ADR-0021). Pure Rust, MIT |
| `serde` | workspace | Derives on model types (JSON in tests; format decided in M4) |
| `thiserror` | workspace | `ParseError` |
| dev: `proptest` `1`, `serde_json` (workspace) | | Never-panics tests; readable model comparison |

No `chrono` and no `postcard` in M1a. Add `#![forbid(unsafe_code)]`. **No DB changes, no migrations.**

### 2.2 Modules

```
src/lib.rs          parse_bpmn, re-exports, ns, ElementKind (kept)
src/options.rs      ParseOptions, Limits, JavaDelegatePolicy
src/diagnostics.rs  Diagnostic, Severity, Code, Collector (capped)
src/xml/prescan.rs  quick-xml limit pass
src/xml/mod.rs      load(): size → UTF-8/BOM → prescan → roxmltree
src/xml/positions.rs batch offset → (line, utf16 col) resolver
src/ext.rs          vendor-equivalent attribute/element access, conflicts, booleans
src/expr.rs         Expression, Dialect, Owner, classify_value/classify_condition, split_list
src/model.rs        compiled types
src/compile/{mod,process,nodes,flows,tasks,extensions}.rs
src/validate.rs     graph rules (iterative)
tests/{common/mod.rs, front_end.rs, structure.rs, expressions.rs, flows.rs, tasks.rs, extensions.rs, validation.rs, fixtures.rs, robustness.rs}
tests/fixtures/…
```

Compilation visits each XML element once. Recursion happens only for nested `camunda:list`/`camunda:map` values, and the pre-scan's depth limit of 64 bounds it. Graph walks use explicit stacks.

### 2.3 Public API

```rust
pub fn parse_bpmn(xml: &[u8], opts: &ParseOptions) -> Result<ParsedBpmn, ParseError>;

pub struct ParsedBpmn { pub processes: Vec<CompiledProcess>, pub warnings: Vec<Diagnostic> }
#[derive(Debug, Clone, thiserror::Error)]
#[error("BPMN model is invalid: {} error(s)", self.error_count())]
pub struct ParseError { pub diagnostics: Vec<Diagnostic> }   // errors + warnings, document order

pub struct ParseOptions { pub limits: Limits, pub java_delegates: JavaDelegatePolicy }
pub enum JavaDelegatePolicy { #[default] AsExternalTask, Reject }

pub struct Limits {               // defaults
    pub max_bytes: usize,                  // 10 MiB
    pub max_depth: u32,                    // 64
    pub max_elements: u32,                 // 100_000   (prescan)
    pub max_attributes_per_element: u32,   // 256       (prescan)
    pub max_attributes: u32,               // 250_000   (prescan, per document)
    pub max_ns_in_scope: u32,              // 64        (prescan, namespace bindings in scope at any element)
    pub max_ns_decls_per_element: u32,     // 32        (prescan)
    pub max_attr_value_len: usize,         // 64 KiB    (prescan)
    pub max_text_len: usize,               // 64 KiB    (prescan: merged text run between two tags; comment; PI)
    pub max_expr_len: usize,               // 64 KiB    (expr::classify_*, on the decoded, merged string)
    pub max_nodes: u32,                    // 250_000   (roxmltree backstop)
    pub max_flow_elements: u32,            // 10_000 flow nodes + flows per document
    pub max_id_len: usize,                 // 255
    pub max_name_len: usize,               // 1 KiB: topics, variable names, literal assignee/candidates, keys
    pub max_list_items: usize,             // 256 per candidate list
    pub max_expressions: u32,              // 100_000 per document
    pub max_diagnostics: usize,            // 200
}

pub struct Diagnostic {
    pub severity: Severity, pub code: Code, pub message: String,   // message quotes at most 120 chars of input
    pub element_id: Option<String>,
    pub line: Option<u32>, pub column: Option<u32>,                // 1-based; column in UTF-16 code units
}
```

**Codes (M1a).**

| Group | Codes |
|---|---|
| Front end | `xml-malformed`, `xml-dtd-forbidden`, `xml-encoding`, `limit-size`, `limit-depth`, `limit-elements`, `limit-attributes`, `limit-namespaces`, `limit-value-length`, `limit-nodes` |
| Document limits | `limit-flow-elements`, `limit-expressions`, `too-many-diagnostics` |
| Structure | `not-bpmn-definitions`, `no-executable-process` (W), `missing-is-executable` (W), `missing-id`, `duplicate-id`, `id-too-long`, `value-too-long`, `unresolved-reference` |
| Element policy | `unsupported-element`, `unsupported-event-definition`, `unsupported-expression-language`, `conflicting-extension`, `unknown-extension` (W), `ignored-extension` (W), `data-association-ignored` (W) |
| Attributes and expressions | `invalid-attribute`, `missing-attribute`, `ambiguous-feel-prefix` (W) |
| Graph | `no-start-event`, `multiple-none-start-events`, `start-event-has-incoming`, `end-event-has-outgoing`, `gateway-without-outgoing`, `invalid-default-flow`, `exclusive-gateway-flows`, `condition-ignored` (W), `unreachable` (W) |
| Tasks and mappings | `service-task-without-implementation`, `java-delegate-as-external-task` (W), `java-delegate-rejected`, `conflicting-form-definition`, `conflicting-assignment`, `invalid-io-mapping` |

(W) marks warnings. `Code` is `#[non_exhaustive]`, serializes as kebab-case, and has `as_str()`. M1b adds codes but never renames them.

### 2.4 Front end (ADR-0021)

`xml::load(input, &limits) -> Result<Loaded<'_>, Diagnostic>` runs these checks in order:

1. Size.
2. Strip the BOM, then UTF-8 → `xml-encoding`.
3. `prescan(&str, &limits)`. A quick-xml `Reader::from_str` loop with `check_end_names` on. It keeps a depth counter and per-document counters. Attributes are iterated with `with_checks(false)`, stopping at the limit. An `xmlns`/`xmlns:*` key counts as a namespace declaration. A stack of per-element declaration counts gives the bindings in scope (counted conservatively, because a redeclared prefix counts twice). **Text runs:** the lengths of consecutive `Text`, `GeneralRef` and `CData` events (and comments in between) are summed until the next start or end tag, and the sum is checked against `max_text_len`, because roxmltree merges them into one text node. Raw lengths are counted, which is at least the decoded length. `DocType` → `xml-dtd-forbidden`. A tokenizer error → `xml-malformed` at `reader.buffer_position()`.
4. roxmltree with `allow_dtd: false`, `nodes_limit`.

Positions: `Positions::resolve(text, offsets: &mut [(u32, Slot)])` sorts the requests and scans forward once, handling `\n`, `\r\n` and a lone `\r`. It counts UTF-16 units from the line start, and only for requested offsets. The compiler records `u32` byte offsets. At the end, one `resolve` call fills element and flow `line`s and diagnostic line/column. The cost is O(n + k log k) time and O(k) memory.

### 2.5 Expressions (ADR-0023)

```rust
pub struct ExprId(pub u32);
pub enum Dialect { Literal, Feel, Juel }
pub enum Owner { Process, Element(ElementIdx), Flow(FlowIdx) }
pub struct Expression { pub dialect: Dialect, pub source: String, pub owner: Owner, pub offset: u32, pub line: u32 }

pub(crate) fn classify_value(text: &str, vendor_ns: Option<VendorNs>) -> Classified;   // = first, then ${/#{, else Literal; warns on = in camunda/operaton attrs
pub(crate) fn classify_condition(text: &str, language: Option<&str>) -> Result<(Dialect, &str, usize /*skip*/), Code>;
// classify_* return Code::ValueTooLong if the decoded, merged source exceeds max_expr_len (second line of defense behind the pre-scan).
pub(crate) fn split_list(text: &str, max: usize) -> Result<Vec<(&str, usize)>, Code>;  // comma outside ${…}/#{…}; items + offsets
```

Literal-only fields (never classified): `class`, `resultVariable`, `versionTag`, all enum attributes, and the I/O parameter `name`.

### 2.6 Compiled model (ADR-0022), M1a shape

All types derive `Debug, Clone, PartialEq, Serialize, Deserialize`.

```rust
pub struct ElementIdx(pub u32);  pub struct FlowIdx(pub u32);

pub struct CompiledProcess {
    pub key: String, pub name: Option<String>,
    pub version_tag: Option<String>, pub history_ttl_days: Option<u32>, pub startable_in_tasklist: bool,
    pub elements: Vec<Element>, pub flows: Vec<SequenceFlow>, pub expressions: Vec<Expression>,
    pub root: Vec<ElementIdx>,
    pub by_id: BTreeMap<String, ElementIdx>, pub flow_by_id: BTreeMap<String, FlowIdx>,
    pub line: u32,
}
pub struct Element {
    pub id: String, pub name: Option<String>, pub parent: Option<ElementIdx>,
    pub behavior: Behavior,
    pub incoming: Vec<FlowIdx>, pub outgoing: Vec<FlowIdx>,   // outgoing in <sequenceFlow> document order
    pub default_flow: Option<FlowIdx>,
    pub asynchrony: Async,                                     // { before, after, exclusive (default true) }
    pub retry_time_cycle: Option<ExprId>,
    pub io: IoMapping,                                         // inputs, outputs: Vec<IoParam>
    pub properties: Vec<(String, String)>,
    pub offset: u32, pub line: u32,
}
pub enum Behavior {
    StartEvent(StartEventDef),        // { initiator: Option<String>, form: Option<FormDef> }  (trigger: none only in M1a)
    EndEvent(EndResult),              // None | Terminate
    IntermediateThrowEvent,           // none, pass-through (Q1)
    Gateway(GatewayKind),             // Exclusive | Parallel | Inclusive | EventBased (the last two always rejected in M1a)
    ServiceTask(ExternalTaskDef),     // { topic: ExprId, origin: TopicOrigin, priority: Option<ExprId> }
    UserTask(UserTaskDef),
    BusinessRuleTask(BusinessRule),   // Decision(DecisionRefDef) | External(ExternalTaskDef)
    ManualTask, Task,
}
pub struct UserTaskDef { pub assignee: Option<ExprId>, pub candidate_users: Vec<ExprId>, pub candidate_groups: Vec<ExprId>,
    pub due_date: Option<ExprId>, pub follow_up_date: Option<ExprId>, pub priority: Option<ExprId>, pub form: Option<FormDef> }
pub enum FormDef { Key(ExprId), Ref { form_id: ExprId, binding: Binding } }
pub enum Binding { Latest, Deployment, Version(ExprId), VersionTag(ExprId) }
pub struct DecisionRefDef { pub decision: ExprId, pub binding: Binding, pub tenant_id: Option<ExprId>,
    pub result_variable: Option<String>, pub map_result: MapDecisionResult /* default ResultList */ }
pub enum MappingValue { Null, Expr(ExprId), List(Vec<MappingValue>), Map(Vec<(String, MappingValue)>) }
pub struct SequenceFlow { pub id: String, pub name: Option<String>, pub source: ElementIdx, pub target: ElementIdx,
    pub condition: Option<ExprId>, pub offset: u32, pub line: u32 }
```

The process-level `messages`/`errors` tables (interned) and the event, subprocess and multi-instance variants are added in M1b (§8).

### 2.7 Element classification (ADR-0024)

| Class | Elements (M1a) |
|---|---|
| Executable | `startEvent` (no event definition), `endEvent` (none, terminate), `intermediateThrowEvent` (no event definition; Q1), `exclusiveGateway`, `parallelGateway`, `serviceTask`, `userTask`, `businessRuleTask`, `manualTask`, `task`, `sequenceFlow`, `humanPerformer`, `potentialOwner` |
| Parsed but rejected | `inclusiveGateway`, `eventBasedGateway` (hint "ENG-4 (S)") |
| Rejected, hint "planned: M1b" | `startEvent` with a message or timer definition, `endEvent` with an error definition, `intermediateCatchEvent`, `boundaryEvent`, `receiveTask`, `sendTask`, message `intermediateThrowEvent`/`endEvent`, `subProcess`, `callActivity`, `multiInstanceLoopCharacteristics` |
| Rejected (S/C) | `scriptTask`, `complexGateway`, `transaction`, `adHocSubProcess`, event subprocess, `standardLoopCharacteristics`, `ioSpecification`, signal/escalation/compensate/conditional/link/cancel definitions, `camunda:connector`, `camunda:script`, `camunda:resource` on conditions |
| Ignored | `bpmndi`, `documentation`, `textAnnotation`, `association`, `group`, `category`, lanes, `collaboration`/`participant`/`messageFlow`, data objects and stores, root `itemDefinition`/`message`/`error`/`signal`/`escalation` (until used), foreign extension elements, `modeler:*` attributes |
| Warning | Data associations; listeners, `field`, `formData`, `candidateStarter*`, `camunda:errorEventDefinition`, `resultVariable` on delegate tasks, `jobPriority`, process `taskPriority` (`ignored-extension`); unknown vendor attributes (`unknown-extension`) |

### 2.8 Semantic rules (M1a, Camunda 7 behavior per the bpmn-expert)

1. The root must be `{BPMN}definitions`.
2. Process selection follows ADR-0024 point 1. An error in any executable process fails the whole result.
3. IDs: required on flow nodes and flows. Unique across the whole document. At most `max_id_len` long.
4. `sourceRef`, `targetRef` and `default` resolve within the same process (`unresolved-reference`).
5. The process has ≥ 1 start event and at most one none start event.
6. A start event has no incoming flow. An end event has no outgoing flow.
7. **Exclusive gateway** (`exclusive-gateway-flows` unless noted):
   - no outgoing flow → `gateway-without-outgoing`;
   - exactly one outgoing flow, and it has a condition → error;
   - the default flow has a condition → error;
   - a default is set and another flow has no condition → error;
   - no default and more than one unconditioned flow → error;
   - no default and exactly one unconditioned flow among several → warning;
   - a default on a single outgoing flow is valid.
8. A parallel gateway needs ≥ 1 outgoing flow. Conditions on its outgoing flows produce `condition-ignored`.
9. Activities: a condition on the default flow produces `condition-ignored`. The `default` attribute is valid only on activities and exclusive/inclusive gateways, otherwise `invalid-attribute`. A `default` must name an outgoing flow of the same element (`invalid-default-flow`).
10. Conditions on flows leaving events are **kept** (Camunda evaluates them).
11. Conditions: `xsi:type` must be `tFormalExpression`; an empty condition → `invalid-attribute`; language per ADR-0023.
12. Service and business rule tasks have exactly one implementation (`external` + `topic`, `class`, `delegateExpression`, `expression`, or for business rule tasks `decisionRef`). None → `service-task-without-implementation`; more than one → `invalid-attribute`. Delegates follow ADR-0025.
13. User task:
    - `formKey` and `formRef` together → `conflicting-form-definition`;
    - a `version` binding without a version → `missing-attribute`;
    - `humanPerformer` maps to the assignee. Two of them, or one together with `camunda:assignee` → `conflicting-assignment`;
    - `potentialOwner`: `user(x)` → candidate user; `group(x)` or a plain item → candidate group.
14. I/O mapping matrix: tasks and the none throw event allow input and output; an end event allows input, output → `invalid-io-mapping`; start events and gateways → `invalid-io-mapping`. Parameter names must be non-empty. M1b extends the matrix to catch, boundary and multi-instance elements.
15. Booleans: see ADR-0024 point 5. `historyTimeToLive` is `n` or `P<n>D`, otherwise `invalid-attribute`.
16. Elements unreachable from start events → `unreachable` (warning). The walk is iterative.

---

## 3. Test plan (TDD order)

Integration tests are in `crates/agata-model/tests/`. *(unit)* tests go in the module. The helpers are `process(body)` / `definitions(body)`, which produce `isExecutable="true"` and the BPMN + Camunda namespaces, and `assert_diag(res, Code, Some(id))`. Each test cites its requirement IDs in a doc comment. **No wall-clock asserts:** hostile inputs are sized so that superlinear behavior would take minutes, and each test only has a generous 10 s guard per test via a thread join timeout.

**Step 1: diagnostics and options**
1. `code_strings_are_stable_kebab_case` *(unit)*
2. `diagnostic_display_includes_code_position_and_element` *(unit)*
3. `collector_caps_diagnostics_and_appends_too_many` *(unit)*
4. `limits_default_values` *(unit)*

**Step 2: front end (ADR-0021)**
5. `positions_lines_for_lf_crlf_and_lone_cr` *(unit)*
6. `positions_columns_count_utf16_units` *(unit; an astral character counts as 2)*
7. `positions_batch_matches_naive_for_unsorted_offsets` *(unit)*
8. `rejects_oversized_input_before_decoding`
9. `rejects_non_utf8_input`; `accepts_utf8_bom`
10. `rejects_external_entity_doctype` (fixture `hostile/xxe.bpmn`)
11. `rejects_billion_laughs` (fixture)
12. `rejects_empty_internal_dtd`
13. `rejects_attribute_flood_on_one_element` (15 elements × 65,535 attributes, the measured case) → `limit-attributes`
14. `rejects_attribute_flood_across_document` (≥ 1,000 elements × 255 attributes) → `limit-attributes`
15. `rejects_namespace_flood` (60,000 declarations on the root → per-element limit; 33 nested elements each declaring 2 prefixes → in-scope limit) → `limit-namespaces`. Also `accepts_repeated_xsi_declarations` (100 sibling elements that each declare `xmlns:xsi`)
16. `rejects_element_flood` → `limit-elements`
17. `rejects_deep_nesting_on_small_stack` (10 MiB of `<a>`, about 3.5M levels, in a thread with a 2 MiB stack) → `limit-depth`
18. `rejects_overlong_attribute_value_and_text` → `limit-value-length`
18a. `rejects_text_split_by_entity_refs` (case W2: 60 KB chunks joined by `&amp;`, 10.5 MB in total, inside `conditionExpression`) → `limit-value-length`
18b. `rejects_adjacent_cdata_sections` (case W3: adjacent 60 KB CDATA sections) → `limit-value-length`
19. `malformed_xml_reports_line_and_column`
20. `accepts_camunda_modeler_root_namespaces` (the real set of about 10 `xmlns`)
21. `proptest_front_end_never_panics` (byte flips, truncation and splices of the fixtures)

**Step 3: definitions, processes, IDs**
22. `rejects_non_bpmn_root`
23. `parses_minimal_executable_process`
24. `accepts_any_prefix_and_default_namespace` (`bpmn2:`, default namespace; fixture `bpmn-js/default-namespace.bpmn` with `isExecutable="true"`)
25. `is_executable_false_is_skipped_silently`
26. `missing_is_executable_is_skipped_with_warning`
27. `invalid_is_executable_value_is_error`
28. `no_executable_process_is_ok_with_warning`
29. `multiple_executable_processes_and_one_bad_fails_all`
30. `duplicate_id_is_document_wide` (including skipped processes; reports the second occurrence and the line of the first)
31. `missing_id_is_error`; `id_longer_than_limit_is_error`
32. `process_attributes` (`versionTag`; `historyTimeToLive` as `180`, `P30D` or invalid; `isStartableInTasklist`)
33. `flow_element_limit_is_enforced`

**Step 4: `expr` and `ext` helpers (ADR-0023/0024)**
34. `value_plain_text_is_literal`; `empty_value_is_absent` *(unit)*
35. `value_juel_and_composite` *(unit)*
36. `value_equals_prefix_is_feel_and_wins_over_dollar_brace` (`="a ${b}"` → Feel) *(unit)*
37. `value_feel_offset_points_after_equals` *(unit)*
38. `equals_prefix_in_camunda_or_operaton_attribute_warns` *(unit)*
39. `condition_full_wrap_is_juel_otherwise_feel` (`${a}` → Juel; `a > 1` → Feel; `"x ${y}" = z` → Feel) *(unit)*
40. `condition_language_attribute` (feel, FEEL URI and juel accepted; javascript and groovy rejected) *(unit)*
41. `split_list_respects_braces_and_caps_items` *(unit)*
41a. `classify_rejects_merged_source_over_max_expr_len` *(unit)* → `value-too-long`
42. `vendor_namespaces_are_equivalent`
43. `same_attribute_in_two_vendor_namespaces_is_conflict`
44. `unknown_vendor_attribute_warns_foreign_is_ignored`
45. `booleans_bpmn_strict_vendor_synonyms` *(unit)*

**Step 5: flow nodes, gateways, flows, conditions**
46. `m1a_flow_nodes_compile_with_kinds`
47. `outgoing_follows_sequence_flow_document_order` (the `<outgoing>` children listed in a different order)
48. `unresolved_or_cross_process_flow_reference_is_error`
49. `diagram_lanes_annotations_collaboration_are_ignored` (no diagnostics)
50. `unsupported_elements_rejected_with_hint` (S/C set plus the "planned: M1b" set, including a signal throw)
51. `inclusive_and_event_based_gateways_parsed_but_rejected`
52. `data_associations_warn`
53. `condition_stored_with_dialect_owner_and_offset`
54. `condition_in_cdata_and_escaped_text`
55. `condition_xsi_type_resource_and_empty_are_invalid`
56. `default_flow_on_activity_and_exclusive_gateway`
57. `default_must_be_outgoing_of_same_element`; `default_attribute_elsewhere_is_invalid`
58. `exclusive_gateway_rules` (table-driven over all the cases in rule 7)
59. `condition_on_activity_default_flow_warns`
60. `condition_after_parallel_gateway_warns`
61. `condition_on_event_outgoing_is_kept`

**Step 6: tasks**
62. `external_service_task_topic_is_value_field` (literal, `${}` and `=`; `taskPriority`)
63. `external_type_without_topic_is_error`; `two_implementations_is_error`
64. `java_delegates_as_external_tasks` (all four rows of ADR-0025, dialect `Literal`, warnings)
65. `java_delegates_rejected_under_reject_policy`
66. `service_task_without_implementation_is_error` (fixture `camunda8/zeebe-service-task.bpmn`)
67. `connector_rejected_error_event_definition_and_result_variable_warn`
68. `user_task_assignment_fields`
69. `human_performer_and_potential_owner_map_to_assignment`; `conflicting_assignment`
70. `form_key_and_form_ref_with_binding`; `form_ref_version_binding_requires_version`; `form_key_and_form_ref_together_is_error`
71. `form_data_and_task_listener_warn`
72. `business_rule_task_decision_ref` (bindings, tenant, literal `resultVariable`, default `ResultList`, invalid enum)
73. `business_rule_task_external_or_delegate`
74. `overlong_topic_or_literal_assignee_is_value_too_long`
75. `start_event_initiator_and_form_are_stored`

**Step 7: I/O, properties, async, retries**
76. `input_output_text_list_map_and_empty_nested`
77. `io_mapping_matrix` (table-driven over the M1a elements)
78. `io_script_value_and_empty_name_rejected`
79. `properties_kept_in_order`
80. `async_flags_legacy_alias_exclusive_default_and_invalid_value`
81. `failed_job_retry_time_cycle_is_value_field`
82. `job_priority_warns`
83. `expression_limit_is_enforced` → `limit-expressions`

**Step 8: graph validation, fixture, robustness**
84. `process_without_start_event_is_error`; `two_none_start_events_are_error`
85. `start_with_incoming_and_end_with_outgoing_are_errors`
86. `parallel_gateway_without_outgoing_is_error`
87. `unreachable_element_warns`
88. `graph_walk_on_10k_chain_with_small_stack`
89. `all_errors_reported_in_one_call` (fixture `unsupported/kitchen-sink.bpmn`: distinct codes, document order, each with a line)
90. `camunda_modeler_order_fixture_compiles_without_warnings` (fixture `camunda7/order-m1a.bpmn`)
91. `java_delegate_fixture_warnings` (fixture `camunda7/java-delegates.bpmn`)
92. `operaton_and_agata_namespaces_compile_identically` (the order fixture with the namespace URI swapped; the compiled models are compared as JSON)
93. `agata_native_feel_fixture` (fixture `agata/feel.bpmn`)
94. `proptest_parser_never_panics` (mutated fixtures and random element soup)

**Fixtures for M1a.** All of them are written for Agata and imitate Camunda Modeler 5.x output: `exporter`, `modeler:executionPlatform*`, a full `bpmndi` section with `bioc:`/`color:`, `<incoming>`/`<outgoing>` children, and `xsi:type` conditions.
- `camunda7/order-m1a.bpmn`: a collaboration with a pool, 2 lanes and an annotation; a user task with `formRef`, assignee and candidates; an external task with `inputOutput` (text, list, map) and a retry cycle; an exclusive gateway with JUEL conditions (one in CDATA with `<`) and a default flow; a parallel fork and join; a business rule task; terminate and none end events; properties; `asyncBefore`; `historyTimeToLive`.
- `camunda7/java-delegates.bpmn`
- `agata/feel.bpmn`
- `bpmn-js/default-namespace.bpmn`
- `camunda8/zeebe-service-task.bpmn`
- `unsupported/kitchen-sink.bpmn`
- `hostile/{xxe,billion-laughs,internal-dtd-empty}.bpmn`

The bigger hostile inputs are generated inside the tests.

---

## 4. Steps (M1a, 8 commits, each ending green)

Each step ends with `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`. Commit messages cite M1a and requirement IDs.

| # | Step | Tests | Notes |
|---|---|---|---|
| 1 | Deps, `forbid(unsafe_code)`, `options.rs`, `diagnostics.rs`; `parse_bpmn` stub | 1–4 | |
| 2 | Front end: `prescan`, `load`, `Positions`, hostile fixtures, front-end proptest | 5–21 (incl. 18a, 18b) | Security-relevant. Measure peak memory with the challenge benchmark harness at the worst-case generators and record it in ADR-0021 |
| 3 | `compile/process.rs`: definitions, process selection, ID registry, process attributes, minimal start/end | 22–33 | |
| 4 | `expr.rs`, `ext.rs` | 34–45 (incl. 41a) | Pure helpers |
| 5 | `compile/nodes.rs`, `flows.rs`, classification table, conditions, defaults, exclusive-gateway rules | 46–61 | |
| 6 | `compile/tasks.rs` | 62–75 | |
| 7 | `compile/extensions.rs`: I/O, properties, async, retries, expression limit | 76–83 | Bounded recursion for list/map |
| 8 | `validate.rs`, remaining fixtures, parser proptest, rustdoc, crate README with the code table | 84–94 | Ask the bpmn-expert to review `camunda7/order-m1a.bpmn` before committing it. `cargo doc -p agata-model --no-deps` clean |

### Doc changes (for the docs-writer)

- `03-architecture.md` §3.5:
  - "postcard/bincode" → "byte format decided in M4 (ADR-0022)";
  - "compiled FEEL ASTs" → "an expression table, stored as tagged source (ADR-0023) and compiled in M2";
  - FEEL in value fields uses a leading `=`.
- §3.6: link ADR-0025.
- §12: split M1 into M1a and M1b (M1b goes with M5).
- `02-requirements.md` §5: XML parsing is done with "quick-xml (pre-scan) + roxmltree". Add **NFR-15** (M): "Deployed models and other uploaded resources are untrusted input: no DTD or external entities; configurable limits on size, depth, element/attribute/namespace counts and value lengths; parsing never panics."

No conflict with the invariants: the crate stays pure, there are no DB changes, and `agata-model` does not depend on `agata-feel`.

---

## 5. Decisions → ADRs

| ADR | Decision (revised in round 1) |
|---|---|
| [0021](../adr/0021-roxmltree-hardened-xml-parsing.md) | quick-xml limit pre-scan, then roxmltree; limits; batch positions with UTF-16 columns; string-length limits |
| [0022](../adr/0022-compiled-process-model-and-format.md) | Arena + typed indices; `Owner` enum; offsets; interned messages/errors; iterative walks; **byte format deferred to an M4 ADR** with four required answers |
| [0023](../adr/0023-expression-dialect-tagging.md) | `=` checked first; full-wrap rule for JUEL conditions; `language` feel/juel only; literal-only field list; offsets; deliberate difference from Zeebe |
| [0024](../adr/0024-unsupported-elements-and-extensions.md) | C7 `isExecutable` semantics; `no-executable-process` is a warning; boolean rules; ignored extensions; UTF-16 columns |
| [0025](../adr/0025-java-delegate-topic-derivation.md) | Derived topics are `Literal` expressions; a stability note tied to the M4 format ADR |

No new ADR is needed. The M1a/M1b split is a planning decision, not an architecture decision.

---

## 6. Resolution of challenge rounds 1 and 2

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

## 7. Risks & open questions

**Risks**

1. *Parser differential between quick-xml and roxmltree.* Mitigation: the pre-scan only counts, conservatively; both parsers must accept; the proptest in step 2 checks that "pre-scan OK ⇒ roxmltree within limits".
2. *Camunda semantics.* The bpmn-expert checked them against `BpmnParse`; the fixture is reviewed in step 8.
3. *Model churn before M3.* Acceptable, because nothing is persisted before M4. The M3 planner reviews `model.rs`.
4. *Behavior loss through warnings* (listeners). Mitigation: clear messages, a future strict mode, and the migration guide.
5. *Real models exceed the default limits* (for example more than 64 namespace bindings in scope). All limits are configurable. Step 2 checks the defaults against the fixture and the bpmn-expert's experience.
6. *roxmltree's own limit errors* (`NamespacesLimitReached`, `AttributesLimitReached`) must map to `limit-namespaces`/`limit-attributes`, not `xml-malformed` (challenge round 3, minor). Handle it in step 2 and in the ADR-0021 error mapping.

**Open questions (owner, at APPROVE), with the bpmn-expert recommendation**

| # | Question | BX recommendation | Plan default |
|---|---|---|---|
| Q1 | Accept none intermediate throw events as pass-through? | **Yes.** C7 accepts them and they are common. Also: message throw/end and send task **without** an implementation are pass-through in C7; **with** `camunda:type="external"` they are external tasks (S, raise at APPROVE) | None throw in M1a; message/send variants in M1b |
| Q2 | Default limits OK? | (No BX statement.) The defaults cover Modeler output; the limit of 64 namespace bindings in scope is the tightest | As in §2.3 |
| Q3 | `errorCode` and topic: expression or literal? | The topic **is** an expression in C7. `errorCode` is literal only; `${x}` is stored literally, with an optional warning | The topic is a value field (M1a); `errorCode` is literal (M1b) |
| Q4 | `strict` flag in M1? | (No BX statement.) | No; it comes with ENG-21 in M2 |

**Owner decisions (APPROVE, 2026-12-21):**
- Plan approved; ADRs 0021–0025 Accepted.
- Q1: none intermediate throw events are accepted as pass-through **in M1a**.
- Message throw/end events and send tasks: with `camunda:type="external"` they become external tasks, and without an implementation they are pass-through. Both **in M1b**.
- Q2/Q4: plan default limits; no strict mode until M2.
- Q3: the topic is an expression; `errorCode` is literal (as planned).

---

## 8. M1b – deferred (plan together with M5)

The scope is ENG-2/3/6/7/8/9 (M parts) and ENG-20 (ISO). Rules from the bpmn-expert carried forward:

- **Model:** interned `messages`/`errors` tables (ADR-0022 point 1); the element identity of the multi-instance body as a scope (§3.3; boundary events on a multi-instance activity attach to the body); `MultiInstance.retry_time_cycle`.
- **Events:**
  - message start (literal name, unique across all processes in the document; uniqueness across deployments is M4);
  - timer start (none + timer start together, or two timer starts → error, C7 l.987–996);
  - error end (missing `errorRef` → error; unresolved `errorRef` → warning, and the ref text becomes the code; `errorCode` is literal, `${x}` kept literally);
  - intermediate message and timer catch;
  - `messageRef` resolved as a QName (`tns:` mapped to `targetNamespace`);
  - receive task with an optional message;
  - message throw, message end and send task: pass-through without an implementation, external with `camunda:type="external"` (Q1).
- **Boundary events:** attached to an activity in the same container; `cancelActivity` defaults to true; non-interrupting error → error; error without a ref catches all; `errorCodeVariable`/`errorMessageVariable`; no incoming flows.
- **Timers:**
  - exactly one of date, duration or cycle;
  - warn on `timeCycle` for an interrupting boundary or a catch event;
  - `xs:duration` (`PnW` only on its own, fractional seconds allowed);
  - cycles `R[n]/start/dur`, `R[n]/dur/end`, `R[n]/dur`;
  - Quartz cron with 6–7 fields;
  - hand-written parser, or a local `chrono` with `default-features = false` (WASM).
- **Containers:** an embedded subprocess has exactly one none start event, and flows must not cross scopes; event subprocesses are rejected; call activity `calledElement` with binding, version, versionTag and tenant, `camunda:in`/`out` (`all`, `source`/`target`, `sourceExpression`, `local`, `businessKey`), and `variableMappingClass`/`caseRef` rejected.
- **Multi-instance:**
  - `loopCardinality` together with a collection → warning, and cardinality wins; neither → error;
  - `elementVariable` without a collection → error;
  - the `loopDataInputRef`/`inputDataItem@name` aliases;
  - `camunda:collection` is a variable name when it contains no `{`;
  - outputs on a multi-instance activity → error;
  - `agata:outputCollection`/`outputElement`;
  - async flags on the body.
- **I/O matrix rows:** intermediate catch events allow input and output; boundary events and event subprocesses allow neither; a multi-instance activity allows input, and output is an error.
- **Tests and fixtures:** the full order-fulfillment fixture with events, a subprocess with multi-instance and a call activity; a golden JSON file; the multi-process fixture.

## 9. Deferred to M4

- The persisted format ADR (ADR-0022 point 5 a–d): which source is authoritative, version skew, an encoding-stability guard with committed blobs, and validating indices on decode. Also `encode`/`decode` and the `compiled_format` value.
- The deploy layer rejects a deployment that has no definitions (it complements the `no-executable-process` warning).
- Message-start name uniqueness across deployments.

---

## 9a. Hand-over notes to M2

- The FEEL (and JUEL → FEEL) parser needs **its own nesting-depth limit** (parentheses, lists, contexts, function calls), or it must be iterative. A 64 KiB expression of `(` already exhausts a 2 MiB stack with a naive recursive-descent parser. `max_expr_len` bounds only the input size, not the recursion.
- `Expression.offset` is approximate when the source contained entity references or CDATA boundaries (ADR-0023).
- `\${` is a JUEL escape (ADR-0023).

## 10. Self-critique

1. **Two XML parsers are an unusual design.** The differential is benign by construction (both must accept), but it doubles the attack surface for parser bugs and makes error positions come from two sources. *If it turns out wrong* (for example fuzzing finds disagreements, or the maintenance cost hurts): switch to quick-xml only with our own small tree builder. This is ADR-0021's listed fallback, and it stays behind `xml::load`, so nothing else changes.
2. **The M1a model has no events, scopes or multi-instance yet**, so the hardest model decisions (multi-instance body identity, interned messages, boundary attachment) are still open. M3 may push for a different element shape before M1b lands. *If it turns out wrong:* nothing is persisted until M4, so reshaping `model.rs` is a contained refactor. The M5/M1b planner owns it, and the M3 planner reviews `model.rs` first.
3. **The pre-scan defaults are guesses** (64 namespace bindings in scope, 256 attributes per element, 64 KiB values). A real model may exceed one of them (long documentation text, generated models), and users would get a "limit" error for a valid file. *If it turns out wrong:* all limits are configurable. Raise the specific default, record it in ADR-0021, and add the offending shape as a fixture. The step 2 measurement gives the memory headroom for a raise.

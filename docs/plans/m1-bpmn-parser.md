# M1 – `agata-model`: BPMN parser and validation for the MVP subset

- **Milestone:** M1 (docs/03-architecture.md §12)
- **Branch:** `feat/m1-bpmn-parser`
- **Status:** Draft (planner), to be challenged by devils-advocate
- **ADRs:** [0021](../adr/0021-roxmltree-hardened-xml-parsing.md) XML parser and hardening, [0022](../adr/0022-compiled-process-model-and-format.md) compiled model and format, [0023](../adr/0023-expression-dialect-tagging.md) expression dialects, [0024](../adr/0024-unsupported-elements-and-extensions.md) unsupported elements, extensions and diagnostics, [0025](../adr/0025-java-delegate-topic-derivation.md) Java delegate topics

---

## 1. Goal & scope

Turn an untrusted BPMN 2.0 XML document (as written by Camunda Modeler 5.x, Operaton or bpmn-js) into zero or more validated, self-contained, serializable `CompiledProcess` values. Return clear diagnostics (stable code, element ID, line and column) for everything that is wrong or ignored. The crate stays pure: no I/O, no FEEL evaluation, no DB.

### Requirements covered

| ID | Prio | What M1 delivers |
|---|---|---|
| DEP-3 | M | Validation with stable codes, element ID, line/column; unsupported elements rejected; all errors collected |
| DEP-5 | M | `camunda:`, `operaton:` and `agata:` treated as equivalent for every attribute and extension element |
| ENG-2 (M part) | M | Start events: none, message, timer (parsed + validated) |
| ENG-3 (M part) | M | End events: none, terminate, error |
| ENG-4 (M part) | M | Exclusive and parallel gateways. Inclusive and event-based are parsed but rejected (ADR-0024) |
| ENG-5 (M part) | M | Service (external), user, receive, business rule (DMN ref or external), manual and none tasks |
| ENG-6 (M part) | M | Intermediate catch events: timer, message |
| ENG-7 (M part) | M | Boundary events: timer, message, error; interrupting and non-interrupting |
| ENG-8 (M part) | M | Embedded subprocess; call activity with `camunda:in`/`camunda:out` and business key |
| ENG-9 | M | Parallel and sequential multi-instance: cardinality, collection, element variable, completion condition, output collection/element |
| ENG-10 | M | `asyncBefore`, `asyncAfter`, `async` (alias), `exclusive`, also on the multi-instance body; `failedJobRetryTimeCycle` |
| ENG-13 | M | `camunda:inputOutput` with text, `list` and `map` values |
| ENG-12 / ENG-21 | M / S | Expressions kept as source tagged `Literal`/`Feel`/`Juel` (ADR-0023). No evaluation or translation |
| UT-1, UT-3 | M | User task assignee, candidate users and groups, due and follow-up dates, priority, `formKey` / `formRef` (+ binding, version) |
| ENG-20 (ISO part) | M | Syntax check of literal timer values (ISO 8601 date, duration, repeating interval; cron field count) |
| ADR-0010 | – | Java delegates → external tasks or rejection (ADR-0025) |
| NFR-7 | M | Hardened parsing: no DTD/entities, size/depth/node/element limits, never panics |
| NFR-14 | S | Not implemented here, but the API (all diagnostics, `TopicOrigin`, expression table with dialects) is designed so that `agata migrate check` is a thin wrapper |

Process-level attributes that the existing schema stores are also parsed: `isExecutable`, `name`, `camunda:versionTag`, `camunda:historyTimeToLive` (→ days).

### Explicitly out of scope

- FEEL/JUEL parsing, evaluation and translation (M2). M1 does not check expression syntax.
- Engine execution, persistence, deployment API, definition cache (M3/M4).
- S/C elements: signal, escalation, compensation, conditional, link and cancel event definitions; message end/throw events; intermediate **throw** events of any kind; send and script tasks; event subprocesses; transactions; ad-hoc subprocesses; complex gateways; standard loops; listeners (ENG-14, warning only); connectors (ADO-8); `camunda:formData` generated forms (warning only); inclusive-gateway reachability analysis (needed only when inclusive gateways are enabled).
- DMN parsing (a separate later step; `businessRuleTask` stores only the decision reference).
- Diagram interchange: `bpmndi` is ignored. The UI renders the original XML with bpmn-js, which the engine keeps in the `resource` table.
- Writing or round-tripping BPMN XML.
- `agata migrate check` CLI itself (NFR-14, S).

---

## 2. Design

### 2.1 Dependencies (`crates/agata-model/Cargo.toml`)

| Crate | Version | Why | Notes |
|---|---|---|---|
| `roxmltree` | `0.21` (default features: `std`, `positions`) | XML DOM with namespaces and byte ranges | ADR-0021; MIT OR Apache-2.0; deps: `memchr` only |
| `serde` | workspace | derives on all model types | already present |
| `thiserror` | workspace | `ParseError`, `CodecError` | |
| `postcard` | `1` with `default-features = false, features = ["alloc"]` | compiled format | ADR-0022; WASM/no_std friendly |
| `chrono` | workspace | syntax check of ISO 8601 date-time literals only | pure; no clock calls |
| dev: `proptest` | `1` | "never panics" property tests on mutated input | dev-only |
| dev: `serde_json` | workspace | readable snapshots of compiled models in tests | dev-only |

Add `#![forbid(unsafe_code)]` to `lib.rs`. No new workspace members. **No DB changes, no migrations** (`compiled bytea` and `compiled_format smallint` already exist in `20261221000001_init.sql`).

### 2.2 Module layout

```
crates/agata-model/src/
  lib.rs            re-exports; `ns`; `ElementKind` (kept as is); `parse_bpmn`
  options.rs        ParseOptions, Limits, JavaDelegatePolicy
  diagnostics.rs    Diagnostic, Severity, Code, Collector (capped)
  xml.rs            hardened load (size, UTF-8/BOM, DTD, nodes, depth), LineIndex
  ext.rs            vendor-namespace-equivalent attribute/element access, conflict check, bool parsing
  expr.rs           Expression, Dialect, ExprId; classify_value / classify_expression / split_list
  timer.rs          literal timer syntax (ISO date-time, duration, repeating interval, cron field count)
  model.rs          public compiled types (CompiledProcess, Element, Behavior, …)
  compile/
    mod.rs          orchestration: definitions → processes; ID registry
    scope.rs        pass 1: walk a process/subprocess container, classify children, register IDs
    events.rs       start/end/intermediate catch/boundary + event definitions
    tasks.rs        service/user/receive/business rule/manual/none tasks
    containers.rs   subprocess, call activity, multi-instance
    extensions.rs   inputOutput, in/out, properties, listeners/field/formData warnings, retry cycle, async
    flows.rs        pass 2: sequence flows, conditions, defaults, incoming/outgoing wiring
  validate.rs       pass 3: graph rules over the compiled model (start/end rules, scopes, reachability)
  codec.rs          encode/decode with postcard + COMPILED_FORMAT
tests/
  fixtures/ …       realistic and hostile BPMN files (see §2.10)
  common/mod.rs     `process(body)` / `definitions(body)` wrappers that build minimal valid documents
  xml_hardening.rs, structure.rs, events.rs, tasks.rs, containers.rs, extensions.rs,
  validation.rs, fixtures.rs, codec.rs, robustness.rs
```

Each compile function takes a `&mut Ctx` (`xml` document, `LineIndex`, `Collector`, the arena being built, the expression table, options). It is called once per element, so compilation is linear in the document size. Recursion only happens for nested subprocesses, and the depth check (§2.4) bounds it.

### 2.3 Public API

```rust
// lib.rs
pub fn parse_bpmn(xml: &[u8], opts: &ParseOptions) -> Result<ParsedBpmn, ParseError>;

#[derive(Debug, Clone)]
pub struct ParsedBpmn {
    /// One entry per executable <process>, in document order.
    pub processes: Vec<CompiledProcess>,
    /// Warnings only (all errors make the call fail).
    pub warnings: Vec<Diagnostic>,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("BPMN model is invalid: {} error(s)", self.error_count())]
pub struct ParseError {
    /// All collected diagnostics (errors and warnings), document order.
    pub diagnostics: Vec<Diagnostic>,
}

// options.rs
#[derive(Debug, Clone)]
pub struct ParseOptions {
    pub limits: Limits,
    pub java_delegates: JavaDelegatePolicy,   // default AsExternalTask (ADR-0010/0025)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JavaDelegatePolicy { #[default] AsExternalTask, Reject }

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: usize,          // 10 * 1024 * 1024
    pub max_nodes: u32,            // 250_000 (roxmltree nodes_limit)
    pub max_depth: u32,            // 64 element nesting levels
    pub max_flow_elements: u32,    // 10_000 flow nodes + sequence flows per document
    pub max_id_len: usize,         // 255
    pub max_diagnostics: usize,    // 200, then one final `too-many-diagnostics`
}

// diagnostics.rs
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,               // Error | Warning
    pub code: Code,                       // stable, see table below
    pub message: String,                  // English, single line, no raw input longer than 120 chars
    pub element_id: Option<String>,
    pub line: Option<u32>,                // 1-based
    pub column: Option<u32>,              // 1-based, in characters
}
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Code { XmlMalformed, XmlDtdForbidden, XmlEncoding, LimitSize, LimitNodes, LimitDepth,
    LimitFlowElements, IdTooLong, TooManyDiagnostics, NotBpmnDefinitions, NoExecutableProcess,
    MissingIsExecutable, MissingId, DuplicateId, UnresolvedReference, UnsupportedElement,
    UnsupportedEventDefinition, UnsupportedExpressionLanguage, ConflictingExtension,
    UnknownExtension, IgnoredExtension, InvalidAttribute, MissingAttribute, InvalidTimer,
    FlowCrossesScope, NoStartEvent, MultipleNoneStartEvents, InvalidSubprocessStart,
    StartEventHasIncoming, EndEventHasOutgoing, GatewayWithoutOutgoing, InvalidDefaultFlow,
    ConditionIgnored, BoundaryInvalidAttachment, BoundaryHasIncoming, ErrorBoundaryNonInterrupting,
    MultipleEventDefinitions, ErrorWithoutCode, MessageWithoutName, DuplicateMessageStart,
    ServiceTaskWithoutImplementation, JavaDelegateAsExternalTask, JavaDelegateRejected,
    ConflictingFormDefinition, InvalidMultiInstance, InvalidIoMapping, DataAssociationIgnored,
    Unreachable }
impl Code { pub fn as_str(self) -> &'static str; }  // "duplicate-id", …
impl std::fmt::Display for Diagnostic { … }        // "error[duplicate-id] line 12:5 (Task_1): …"
```

`Code` is part of the public API (ADR-0024). The final list may shrink or grow during TDD, but codes must not be renamed once M1 merges.

### 2.4 Hardened XML front end (`xml.rs`, ADR-0021)

```rust
pub(crate) struct LoadedXml<'a> { pub doc: roxmltree::Document<'a>, pub lines: LineIndex }
pub(crate) fn load<'a>(input: &'a [u8], limits: &Limits) -> Result<LoadedXml<'a>, Diagnostic>;

pub(crate) struct LineIndex { starts: Vec<usize> }   // byte offsets of line starts
impl LineIndex {
    pub fn new(text: &str) -> Self;
    pub fn line(&self, byte: usize) -> u32;                       // O(log n)
    pub fn line_col(&self, text: &str, byte: usize) -> (u32, u32); // col in chars, used for diagnostics only
}
```

Order: `len > max_bytes` → `limit-size` (before decoding); strip UTF-8 BOM; `str::from_utf8` → `xml-encoding`; roxmltree `ParsingOptions { allow_dtd: false, nodes_limit: max_nodes, ..Default::default() }`. `Error::DtdDetected` → `xml-dtd-forbidden`, `Error::NodesLimitReached` → `limit-nodes`, every other error → `xml-malformed` with roxmltree's `TextPos`. Then an **iterative** depth walk (explicit stack) → `limit-depth`. Every XML-level failure is a single fatal diagnostic. Column computation costs O(line length) and only happens for emitted diagnostics, which are capped, so positions stay near-linear overall.

### 2.5 Extension access (`ext.rs`, DEP-5, ADR-0024)

```rust
pub(crate) fn ext_attr<'a>(n: roxmltree::Node<'a, '_>, local: &str, c: &mut Collector) -> Option<&'a str>;
pub(crate) fn ext_children<'a, 'i>(ext_elements: Node<'a,'i>, local: &str) -> impl Iterator<Item = Node<'a,'i>>;
pub(crate) fn bpmn_children<'a,'i>(n: Node<'a,'i>) -> impl Iterator<Item = Node<'a,'i>>;  // ns == BPMN
pub(crate) fn parse_bool(value: &str) -> Option<bool>;  // Camunda synonyms: true/enabled/on/active/yes, false/disabled/off/inactive/no (case-insensitive)
pub(crate) fn check_unknown_ext_attrs(n: Node, known: &[&str], c: &mut Collector); // warning unknown-extension
```

`ext_attr` looks up `local` in the namespaces `ns::AGATA`, `ns::CAMUNDA` and `ns::OPERATON`. If it finds the name in more than one of them, it reports `conflicting-extension`. Each compile function passes the list of extension attributes it understands, so unknown vendor attributes produce a warning. BPMN elements are matched by namespace URI (`ns::BPMN`), never by prefix.

### 2.6 Expressions (`expr.rs`, ADR-0023)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExprId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dialect { Literal, Feel, Juel }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expression {
    pub dialect: Dialect,
    pub source: String,             // without the leading '=' for Feel; trimmed
    pub owner: Option<ElementIdx>,  // None for process-level expressions
    pub line: u32,
}

pub(crate) enum FieldKind { Value, Expression }
pub(crate) fn classify(text: &str, kind: FieldKind, language: Option<&str>) -> Result<Option<(Dialect, String)>, Code>;
pub(crate) fn split_list(text: &str) -> Vec<&str>;   // split on ',' outside ${…} / #{…}, trim, drop empty
```

### 2.7 Compiled model (`model.rs`, ADR-0022)

All types derive `Debug, Clone, PartialEq, Serialize, Deserialize`. Abridged:

```rust
pub const COMPILED_FORMAT: i16 = 1;

pub struct ElementIdx(pub u32);   pub struct FlowIdx(pub u32);

pub struct CompiledProcess {
    pub key: String,                         // <process id>
    pub name: Option<String>,
    pub version_tag: Option<String>,
    pub history_ttl_days: Option<u32>,       // camunda:historyTimeToLive: "180" or "P180D"
    pub elements: Vec<Element>,
    pub flows: Vec<SequenceFlow>,
    pub expressions: Vec<Expression>,
    pub root: Vec<ElementIdx>,               // direct children of the process scope
    pub by_id: BTreeMap<String, ElementIdx>, // flow nodes only; flows via `flow_by_id`
    pub flow_by_id: BTreeMap<String, FlowIdx>,
    pub line: u32,
}
impl CompiledProcess {
    pub fn element(&self, id: &str) -> Option<&Element>;
    pub fn get(&self, idx: ElementIdx) -> &Element;
    pub fn flow(&self, idx: FlowIdx) -> &SequenceFlow;
    pub fn expr(&self, id: ExprId) -> &Expression;
    pub fn children(&self, scope: Option<ElementIdx>) -> &[ElementIdx];
    pub fn none_start_event(&self, scope: Option<ElementIdx>) -> Option<ElementIdx>;
    pub fn start_events(&self) -> impl Iterator<Item = ElementIdx> + '_;   // process scope
}

pub struct Element {
    pub id: String,
    pub name: Option<String>,
    pub parent: Option<ElementIdx>,          // None = process scope
    pub behavior: Behavior,
    pub incoming: Vec<FlowIdx>,
    pub outgoing: Vec<FlowIdx>,
    pub default_flow: Option<FlowIdx>,       // exclusive/inclusive gateways and activities
    pub boundary_events: Vec<ElementIdx>,
    pub asynchrony: Async,                   // { before, after, exclusive }  (exclusive defaults to true)
    pub retry_time_cycle: Option<ExprId>,
    pub io: IoMapping,                       // inputs/outputs: Vec<IoParam>
    pub multi_instance: Option<MultiInstance>,
    pub properties: Vec<(String, String)>,   // camunda:properties
    pub line: u32,
}
impl Element { pub fn kind(&self) -> ElementKind; }   // derived from `behavior`

pub enum Behavior {
    StartEvent(StartTrigger),                 // None | Message(MessageDef) | Timer(TimerDef)
    EndEvent(EndResult),                      // None | Terminate | Error(ErrorDef)
    IntermediateCatchEvent(CatchTrigger),     // Message(MessageDef) | Timer(TimerDef)
    BoundaryEvent { attached_to: ElementIdx, cancel_activity: bool, trigger: BoundaryTrigger },
                                              // Timer | Message | Error { error: Option<ErrorDef>, code_variable, message_variable }
    Gateway(GatewayKind),                     // Exclusive | Parallel | Inclusive | EventBased
    ServiceTask(ExternalTaskDef),             // { topic: ExprId, origin: TopicOrigin, priority: Option<ExprId> }
    UserTask(UserTaskDef),
    ReceiveTask(MessageDef),
    BusinessRuleTask(BusinessRule),           // Decision(DecisionRefDef) | External(ExternalTaskDef)
    ManualTask,
    Task,
    SubProcess,                               // children found via `children(Some(idx))`
    CallActivity(CallActivityDef),
}

pub struct MessageDef { pub id: String, pub name: ExprId }
pub struct ErrorDef { pub id: String, pub code: Option<String>, pub name: Option<String>, pub message: Option<ExprId> }
pub struct TimerDef { pub kind: TimerKind /* Date | Duration | Cycle */, pub value: ExprId }
pub enum TopicOrigin { External, JavaClass, DelegateExpression, Expression }
pub struct UserTaskDef {
    pub assignee: Option<ExprId>, pub candidate_users: Vec<ExprId>, pub candidate_groups: Vec<ExprId>,
    pub due_date: Option<ExprId>, pub follow_up_date: Option<ExprId>, pub priority: Option<ExprId>,
    pub form: Option<FormDef>,
}
pub enum FormDef { Key(ExprId), Ref { form_id: ExprId, binding: Binding } }
pub enum Binding { Latest, Deployment, Version(ExprId), VersionTag(ExprId) }
pub struct DecisionRefDef { pub decision: ExprId, pub binding: Binding, pub tenant_id: Option<ExprId>,
    pub result_variable: Option<String>, pub map_result: MapDecisionResult /* default ResultList */ }
pub struct CallActivityDef { pub called_element: ExprId, pub binding: Binding, pub tenant_id: Option<ExprId>,
    pub business_key: Option<ExprId>, pub inputs: Vec<CallMapping>, pub outputs: Vec<CallMapping> }
pub enum CallMapping { All { local: bool }, Variable { source: String, target: String, local: bool },
    Expression { source: ExprId, target: String, local: bool } }
pub struct IoParam { pub name: String, pub value: MappingValue }
pub enum MappingValue { Null, Expr(ExprId), List(Vec<MappingValue>), Map(Vec<(String, MappingValue)>) }
pub struct MultiInstance {
    pub sequential: bool,
    pub cardinality: Option<ExprId>,
    pub collection: Option<CollectionSource>,     // Variable(String) for a plain name, Expr(ExprId) otherwise
    pub element_variable: Option<String>,
    pub completion_condition: Option<ExprId>,
    pub output_collection: Option<String>,        // agata:outputCollection (ENG-9 output aggregation)
    pub output_element: Option<ExprId>,           // agata:outputElement
    pub asynchrony: Async,                        // async flags on <multiInstanceLoopCharacteristics>
}
pub struct SequenceFlow { pub id: String, pub name: Option<String>, pub source: ElementIdx,
    pub target: ElementIdx, pub condition: Option<ExprId>, pub line: u32 }
```

`codec.rs`:

```rust
pub fn encode(p: &CompiledProcess) -> Result<Vec<u8>, CodecError>;
pub fn decode(bytes: &[u8], format: i16) -> Result<CompiledProcess, CodecError>; // FormatMismatch if format != COMPILED_FORMAT
```

### 2.8 Element classification (ADR-0024)

| Class | BPMN local names / cases |
|---|---|
| Executable | `startEvent` (none/message/timer), `endEvent` (none/terminate/error), `intermediateCatchEvent` (message/timer), `boundaryEvent` (timer/message/error), `exclusiveGateway`, `parallelGateway`, `serviceTask`, `userTask`, `receiveTask`, `businessRuleTask`, `manualTask`, `task`, `subProcess` (not `triggeredByEvent`), `callActivity`, `sequenceFlow`, `multiInstanceLoopCharacteristics`, root `message`, `error` |
| Parsed but rejected (`unsupported-element`, hint "planned: ENG-4 (S)") | `inclusiveGateway`, `eventBasedGateway` |
| Ignored silently | `bpmndi:*` subtree, `documentation`, `textAnnotation`, `association`, `group`, `category`, `laneSet`, `lane`, `collaboration`, `participant`, `messageFlow`, `dataObject`, `dataObjectReference`, `dataStoreReference`, `dataStore`, root `itemDefinition`, `signal`/`escalation` **root definitions** (only their *use* is an error), `extensionElements` children in foreign namespaces, `modeler:*` attributes |
| Warning | `dataInputAssociation`/`dataOutputAssociation` (`data-association-ignored`); `camunda:executionListener`, `camunda:taskListener`, `camunda:field`, `camunda:formData`, `camunda:candidateStarterUsers`/`Groups`, `camunda:resultVariable` on a delegate-backed task (`ignored-extension`); unknown vendor attributes/elements (`unknown-extension`); conditions that are ignored (`condition-ignored`); `missing-is-executable`; `unreachable` |
| Error | everything else in the BPMN namespace inside a process: `scriptTask`, `sendTask`, `intermediateThrowEvent`, `complexGateway`, `transaction`, `adHocSubProcess`, event subprocesses, `standardLoopCharacteristics`, `humanPerformer`/`potentialOwner`, `ioSpecification`; event definitions `signal`, `escalation`, `compensate`, `conditional`, `link`, `cancel`, message end events; `camunda:connector`, `camunda:script`, `camunda:variableMappingClass`/`variableMappingDelegateExpression`, `camunda:caseRef`; condition languages other than FEEL/JUEL |

### 2.9 Semantic rules (validation)

Applied in `compile/*` (local rules) and `validate.rs` (graph rules). Behavior follows Camunda 7 where the spec and Camunda differ (ADR-0004). Each rule has a test (§3). Rules marked *(bpmn-expert)* should be confirmed by the bpmn-expert before the step is implemented.

1. Root must be `{BPMN}definitions` → else `not-bpmn-definitions`.
2. `isExecutable="false"` processes are skipped. Missing `isExecutable` is treated as executable with a warning `missing-is-executable` *(bpmn-expert: Camunda 7 `BpmnParse` logs and deploys)*. No executable process → `no-executable-process`.
3. Every flow node and sequence flow needs an `id` (`missing-id`). IDs are unique per document (`duplicate-id`, pointing at the second occurrence and naming the first line). IDs longer than `max_id_len` → `id-too-long`.
4. `sourceRef`/`targetRef`/`attachedToRef`/`default`/`messageRef`/`errorRef` must resolve (`unresolved-reference`). Flows must connect two children of the same container (`flow-crosses-scope`).
5. Process scope: at least one start event (`no-start-event`); at most one none start event (`multiple-none-start-events`); message start events must have distinct literal message names (`duplicate-message-start`), and the name must be a `Literal` (`invalid-attribute`).
6. Embedded subprocess: exactly one start event, and it must be a none start event (`invalid-subprocess-start`).
7. Start events have no incoming flows; end events have no outgoing flows; boundary events have no incoming flows.
8. Gateways need at least one outgoing flow (`gateway-without-outgoing`).
9. `default` must name an outgoing flow of the same element (`invalid-default-flow`). A condition on the default flow is ignored with `condition-ignored` *(bpmn-expert: spec says MUST NOT; Camunda ignores it)*. Conditions on flows leaving a parallel gateway or an event are ignored with `condition-ignored`.
10. Event elements have at most one event definition (`multiple-event-definitions`). Timer definitions have exactly one of `timeDate`/`timeDuration`/`timeCycle`. Literal values pass `timer.rs` (`invalid-timer`).
11. Message event definitions need a `messageRef` to a `message` with a non-empty `name` (`message-without-name`). Message names may be expressions except on start events.
12. Error end events need an `errorRef` whose `error` has a non-empty `errorCode` (`error-without-code`). Error boundary events may omit `errorRef` (catch all). They must be interrupting (`error-boundary-non-interrupting`). `camunda:errorCodeVariable` and `camunda:errorMessageVariable` are kept.
13. Boundary events attach to an activity (task, subprocess, call activity) in the same container (`boundary-invalid-attachment`). `cancelActivity` defaults to `true`.
14. Service tasks: exactly one of `camunda:type="external"`+`camunda:topic`, `class`, `delegateExpression`, `expression` (`service-task-without-implementation`, `invalid-attribute`). Delegates follow ADR-0025. Business rule tasks: `decisionRef` **or** external/delegate implementation.
15. User task: `formKey` and `formRef` are mutually exclusive (`conflicting-form-definition`). `formRefBinding="version"` requires `formRefVersion` (`missing-attribute`). The same goes for `calledElementBinding`/`decisionRefBinding`.
16. Multi-instance: exactly one of `loopCardinality` and `camunda:collection`; `elementVariable` requires a collection; `outputElement` requires `outputCollection` and vice versa (`invalid-multi-instance`).
17. I/O mappings are not allowed on start events, and input mappings are not allowed on boundary events (`invalid-io-mapping`) *(bpmn-expert: confirm Camunda's exact matrix)*. Parameter names must be non-empty. A `camunda:script` value is an error.
18. Async flags and booleans use the Camunda synonyms; any other value → `invalid-attribute`.
19. `camunda:historyTimeToLive` is a non-negative integer or `P<n>D`; anything else → `invalid-attribute`.
20. Elements that cannot be reached from a start event (directly or through boundary events) get a warning `unreachable`.

### 2.10 Fixtures (`crates/agata-model/tests/fixtures/`)

All fixtures are written for Agata (not copied from Camunda) and imitate Camunda Modeler 5.x output faithfully: the XML declaration, `bpmn:` prefix, `exporter="Camunda Modeler"`, `modeler:executionPlatform="Camunda Platform"`/`executionPlatformVersion="7.21.0"`, full `bpmndi:BPMNDiagram` section with shapes, edges and `bioc:`/`color:` attributes, `<bpmn:incoming>`/`<bpmn:outgoing>` children, and `xsi:type="bpmn:tFormalExpression"` conditions.

| File | Content | Expected |
|---|---|---|
| `camunda7/order-fulfillment.bpmn` | Collaboration with a pool and two lanes, text annotation; message start (`OrderReceived`); user task with `formRef` + assignee expression + candidate groups + due date; external service task with `camunda:inputOutput` (text, list, map) and `failedJobRetryTimeCycle`; exclusive gateway with JUEL conditions (one in CDATA with `<`), and a default flow; parallel fork/join; non-interrupting timer boundary (`PT24H`) on the user task; error boundary on the service task; embedded subprocess with sequential MI over `${items}`; call activity with `camunda:in variables="all"`, `camunda:out`, business key; business rule task with `decisionRef`; terminate end and error end; `camunda:properties`; `asyncBefore`; `historyTimeToLive="180"` | OK, 1 process, 0 warnings |
| `camunda7/java-delegates.bpmn` | `class`, `delegateExpression="${chargeCard}"`, `expression="${svc.run(x)}"`, `camunda:field`, `executionListener`, `taskListener` | OK with warnings; topics per ADR-0025 |
| `camunda7/multiple-processes.bpmn` | collaboration with two executable pools and one `isExecutable="false"` pool | 2 processes |
| `operaton/invoice.bpmn` | `operaton:` namespace equivalents of the above (subset) | OK; same model as the camunda version of the same content |
| `agata/native-feel.bpmn` | `agata:` namespace; `=`-prefixed FEEL in assignee, conditions without `${}`, MI with `agata:outputCollection` | OK; dialects `Feel` |
| `bpmn-js/plain-default-namespace.bpmn` | default namespace (no prefix) and a `bpmn2:` variant (as Signavio/Eclipse write) | OK |
| `camunda8/zeebe-service-task.bpmn` | Zeebe model (`zeebe:taskDefinition`) | error `service-task-without-implementation` |
| `unsupported/kitchen-sink.bpmn` | script task, send task, signal boundary, intermediate throw, event subprocess, inclusive gateway | one error per element, all reported in one call |
| `hostile/xxe.bpmn` | `<!DOCTYPE … SYSTEM "file:///etc/passwd">` | `xml-dtd-forbidden` |
| `hostile/billion-laughs.bpmn` | classic `lol9` entity bomb | `xml-dtd-forbidden`, in < 100 ms |
| `hostile/internal-dtd-empty.bpmn` | `<!DOCTYPE definitions []>` | `xml-dtd-forbidden` |

Generated in tests (not files): deep nesting (depth 10,000), node flood (more than `max_nodes` empty elements), oversized input (`max_bytes + 1`), long ID, 10,000-flow-element model, very long single line (5 MB, for positions).

---

## 3. Test plan (TDD order)

Tests are integration tests in `crates/agata-model/tests/` unless they are marked *(unit)*, in which case they go in the module's `#[cfg(test)]`. The helpers `process(body: &str) -> String` and `definitions(body: &str) -> String` wrap the XML in a minimal `definitions`/`process` with the BPMN and Camunda namespaces. `assert_code(result, Code::X, element_id)` checks severity, code and element ID. Requirement IDs go in each test's doc comment.

### Step 1 – diagnostics and options

1. `code_strings_are_stable_kebab_case` *(unit)*: `Code::DuplicateId.as_str() == "duplicate-id"`, and serde gives the same string. Pins the public codes (ADR-0024).
2. `diagnostic_display_includes_code_line_and_element` *(unit)*: `error[duplicate-id] line 12:5 (Task_1): …`.
3. `collector_caps_diagnostics_and_appends_too_many` *(unit)*: after `max_diagnostics` it adds one `too-many-diagnostics` and drops the rest.
4. `limits_default_values` *(unit)*: pins the defaults from §2.3.

### Step 2 – hardened XML front end (NFR-7, ADR-0021)

5. `line_index_maps_offsets_to_lines` *(unit)*: first line, after `\n`, after `\r\n`, end of input.
6. `line_col_counts_characters_not_bytes` *(unit)*: multi-byte UTF-8 before the offset.
7. `rejects_input_larger_than_max_bytes_before_decoding`: `limit-size`, with invalid UTF-8 in the payload to prove decoding was not attempted.
8. `rejects_non_utf8_input`: UTF-16LE bytes → `xml-encoding`.
9. `accepts_utf8_bom`.
10. `rejects_external_entity_doctype` (fixture `hostile/xxe.bpmn`) → `xml-dtd-forbidden`.
11. `rejects_billion_laughs_quickly` (fixture): `xml-dtd-forbidden`, and elapsed time is under 100 ms (generous for CI).
12. `rejects_empty_internal_dtd`.
13. `rejects_node_flood_over_limit`: `limit-nodes`.
14. `rejects_nesting_deeper_than_max_depth`: depth 10,000 → `limit-depth`, no stack overflow.
15. `malformed_xml_reports_line_and_column`: unclosed tag on line 3 → `xml-malformed`, line 3.
16. `positions_on_5mb_single_line_are_fast`: a valid model on one line with many errors; diagnostics are capped and the test finishes within a coarse bound (< 2 s in debug).

### Step 3 – definitions, processes and IDs (DEP-3)

17. `rejects_non_bpmn_root` → `not-bpmn-definitions` (for example a DMN file).
18. `parses_minimal_process` (start → end): one `CompiledProcess` with key, name and two elements wired by one flow.
19. `accepts_any_prefix_and_default_namespace` (fixture `bpmn-js/plain-default-namespace.bpmn`, plus an inline `bpmn2:` variant).
20. `skips_non_executable_processes`.
21. `missing_is_executable_is_executable_with_warning` *(bpmn-expert)*.
22. `no_executable_process_is_an_error`.
23. `multiple_executable_processes_yield_multiple_definitions` (fixture `camunda7/multiple-processes.bpmn`).
24. `duplicate_id_reports_second_occurrence`.
25. `missing_id_on_flow_node_is_error`.
26. `id_longer_than_limit_is_error`.
27. `process_version_tag_and_history_ttl` (`"180"` and `"P30D"` → days; `"abc"` → `invalid-attribute`).
28. `flow_element_limit_is_enforced` → `limit-flow-elements`.

### Step 4 – expressions (ENG-12, ENG-21, ADR-0023), unit tests

29. `value_field_plain_text_is_literal`.
30. `value_field_with_dollar_brace_is_juel`, including composite `Order ${id}` and `#{x}`.
31. `value_field_with_equals_prefix_is_feel_without_prefix` (`"= a + 1"` → `Feel`, `"a + 1"`).
32. `empty_value_field_is_absent`.
33. `expression_field_without_marker_is_feel`.
34. `expression_field_language_attribute_wins` (`language="feel"`, FEEL namespace URI, `juel`).
35. `expression_field_unknown_language_is_rejected` (`javascript`, `groovy` → `unsupported-expression-language`).
36. `split_list_respects_expression_braces` (`"a, ${f(b, c)}, d"` → 3 items).

### Step 5 – vendor extensions (DEP-5, ADR-0024)

37. `camunda_operaton_and_agata_attributes_are_equivalent`: the same user task with each namespace gives the same `UserTaskDef`.
38. `same_attribute_in_two_vendor_namespaces_is_conflict` → `conflicting-extension`.
39. `unknown_vendor_attribute_warns` (`camunda:fooBar`) → `unknown-extension`.
40. `foreign_namespace_attributes_are_ignored` (`zeebe:`, `modeler:`) → no diagnostic.
41. `bool_attributes_accept_camunda_synonyms` *(unit)*: `true/on/yes/enabled/active`, case-insensitive; `maybe` → `invalid-attribute` at the call site.

### Step 6 – flow nodes, scopes and sequence flows (ENG-1 groundwork, ENG-4)

42. `none_task_manual_task_and_gateways_are_compiled` (kinds and `ElementKind` mapping).
43. `sequence_flow_wires_incoming_and_outgoing`.
44. `sequence_flow_with_unresolved_target_is_error` → `unresolved-reference`.
45. `diagram_lanes_annotations_and_collaboration_are_ignored`: no diagnostics.
46. `unsupported_elements_are_rejected_with_hint`: script task, send task, intermediate throw, complex gateway, transaction, ad-hoc subprocess, standard loop. Each produces `unsupported-element` with element ID and line, all in one call.
47. `inclusive_and_event_based_gateways_are_parsed_but_rejected` (hint mentions ENG-4).
48. `data_associations_warn`.

### Step 7 – conditions and default flows (ENG-4)

49. `condition_on_flow_is_stored_with_dialect` (JUEL in a `tFormalExpression`).
50. `condition_in_cdata_and_escaped_text_is_read` (`<![CDATA[${a < b}]]>` and `&lt;`).
51. `default_flow_is_resolved_for_exclusive_gateway_and_activity`.
52. `default_flow_must_be_outgoing_of_same_element` → `invalid-default-flow`.
53. `condition_on_default_flow_is_ignored_with_warning` *(bpmn-expert)*.
54. `condition_after_parallel_gateway_is_ignored_with_warning`.

### Step 8 – events (ENG-2, ENG-3, ENG-6, ENG-7)

55. `message_start_event_resolves_message_name`.
56. `message_start_name_must_be_literal`.
57. `duplicate_message_start_names_are_error`.
58. `timer_start_event_kinds` (date, duration, cycle).
59. `timer_with_zero_or_two_definitions_is_error`.
60. `terminate_end_event`.
61. `error_end_event_resolves_error_code`.
62. `error_end_without_code_is_error` (no `errorRef`, and `errorRef` to an `error` without `errorCode`).
63. `intermediate_message_and_timer_catch` (message name as JUEL expression allowed).
64. `message_ref_to_unnamed_message_is_error` → `message-without-name`.
65. `unsupported_event_definitions_are_rejected` (signal, escalation, compensate, conditional, link, cancel, message end).
66. `multiple_event_definitions_are_error`.
67. `boundary_events_timer_message_error_interrupting_and_not`: `cancel_activity`, `attached_to`, and the activity's `boundary_events` list.
68. `error_boundary_without_error_ref_catches_all`, keeping `errorCodeVariable` / `errorMessageVariable`.
69. `non_interrupting_error_boundary_is_error`.
70. `boundary_attached_to_gateway_or_other_scope_is_error` → `boundary-invalid-attachment`.

### Step 9 – timer literal syntax (ENG-20 ISO part), unit tests in `timer.rs`

71. `valid_iso_durations` (`PT5M`, `P1DT2H`, `P2W`, `PT0.5S`) and `invalid_durations` (`5 minutes`, `P`, `PT`, `P1H`).
72. `valid_dates` (`2026-12-24T10:00:00Z`, `+01:00` offset, local without offset) and `invalid_dates`.
73. `valid_cycles` (`R3/PT10M`, `R/PT1H`, `R5/2027-01-01T00:00:00Z/P1D`, cron `0 0 9 * * ?` with 6 or 7 fields) and `invalid_cycles` (`R-1/PT1M`, `R3/xyz`, cron with 4 fields).
74. `expression_timer_values_are_not_syntax_checked` (`${dueDate}`, `=due`) *(integration)*.

### Step 10 – tasks (ENG-5, UT-1, UT-3, ADR-0010/0025)

75. `external_service_task_with_topic` (+ `camunda:taskPriority` stored as an expression).
76. `external_type_without_topic_is_error` → `missing-attribute`.
77. `java_class_becomes_external_task_with_class_topic_and_warning`.
78. `simple_delegate_expression_topic_is_bean_name`; `complex_delegate_expression_topic_is_raw_text`; `expression_topic_is_raw_text`.
79. `java_delegates_rejected_under_reject_policy` → `java-delegate-rejected`.
80. `service_task_without_implementation_is_error` (fixture `camunda8/zeebe-service-task.bpmn`).
81. `connector_is_rejected` (`camunda:connector`).
82. `user_task_assignment_fields` (assignee literal, candidate users list with an expression item, candidate groups, due date, follow-up date, priority).
83. `user_task_form_key_and_form_ref_with_binding`.
84. `form_key_and_form_ref_together_is_error`.
85. `form_ref_binding_version_requires_version`.
86. `potential_owner_is_rejected_with_hint`.
87. `form_data_and_task_listener_warn`.
88. `receive_task_resolves_message`.
89. `business_rule_task_decision_ref_with_binding_and_map_result` (default `ResultList`).
90. `business_rule_task_external_type_is_external_task`.

### Step 11 – embedded subprocess and call activity (ENG-8)

91. `embedded_subprocess_children_have_parent_scope`.
92. `subprocess_needs_exactly_one_none_start` (zero, two, message start → `invalid-subprocess-start`).
93. `flow_across_subprocess_boundary_is_error` → `flow-crosses-scope`.
94. `nested_subprocesses_to_depth_limit_compile`.
95. `event_subprocess_is_rejected`.
96. `call_activity_called_element_and_binding` (latest, deployment, version + version expression, versionTag).
97. `call_activity_in_out_mappings` (`variables="all"`, `source`/`target`, `sourceExpression`, `local`, `businessKey`).
98. `call_activity_variable_mapping_class_is_rejected`; `case_ref_is_rejected`.

### Step 12 – multi-instance, async and retries (ENG-9, ENG-10)

99. `parallel_and_sequential_multi_instance_with_collection_variable` (plain name → `CollectionSource::Variable`, `${list}` → `Expr`).
100. `multi_instance_cardinality_and_completion_condition`.
101. `multi_instance_needs_exactly_one_of_cardinality_or_collection`.
102. `element_variable_without_collection_is_error`.
103. `output_collection_and_output_element_go_together`.
104. `multi_instance_body_async_flags_are_separate_from_activity_flags`.
105. `async_before_after_and_legacy_async_alias`; `exclusive_defaults_to_true`.
106. `failed_job_retry_time_cycle_is_stored`.

### Step 13 – I/O mappings and properties (ENG-13)

107. `input_output_text_list_map_and_empty_values` (empty → `Null`, nested list in a map).
108. `io_mapping_on_start_event_is_error` *(bpmn-expert)*; `input_mapping_on_boundary_event_is_error`.
109. `io_script_value_is_rejected`.
110. `properties_are_kept_in_order`.

### Step 14 – graph validation (DEP-3)

111. `process_without_start_event_is_error`.
112. `two_none_start_events_are_error`.
113. `start_with_incoming_and_end_with_outgoing_are_errors`.
114. `boundary_with_incoming_is_error`.
115. `gateway_without_outgoing_is_error`.
116. `unreachable_element_warns` (reachable through boundary events is not flagged).
117. `all_errors_are_reported_in_one_call` (fixture `unsupported/kitchen-sink.bpmn`: N distinct codes, document order, each with a line).

### Step 15 – realistic fixtures (DEP-3, DEP-5, D1)

118. `camunda_modeler_order_fulfillment_compiles_without_warnings`: asserts key facts (element count, dialects, boundary wiring, MI, call mappings, history TTL), and compares a `serde_json` rendering of the compiled model with a committed golden file `order-fulfillment.compiled.json` (re-generated with `UPDATE_GOLDEN=1`).
119. `java_delegate_fixture_compiles_with_expected_warnings`.
120. `operaton_fixture_equals_camunda_equivalent`.
121. `agata_native_fixture_uses_feel`.

### Step 16 – codec (ADR-0022)

122. `encode_decode_round_trip_for_every_fixture`.
123. `decode_with_other_format_version_is_format_mismatch`.
124. `decode_garbage_is_error_not_panic`.

### Step 17 – robustness (NFR-7)

125. `proptest_never_panics_on_mutated_fixtures`: byte flips, truncation and duplicated slices of the valid fixtures; `parse_bpmn` returns `Ok` or `Err`, never panics. 256 cases by default; more via `PROPTEST_CASES` in a nightly CI job.
126. `proptest_never_panics_on_random_element_soup`: random sequences of known BPMN tags and attributes inside a valid wrapper.

---

## 4. Steps

Each step is one commit and ends with `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` all green. Each commit references M1 and the requirement IDs.

| # | Step | Tests | Notes |
|---|---|---|---|
| 1 | Add deps (`roxmltree`, `thiserror`, `postcard`, `chrono`, dev `proptest`, `serde_json`), `#![forbid(unsafe_code)]`, `options.rs`, `diagnostics.rs` | 1–4 | `parse_bpmn` stub returns `Err(no-executable-process)` |
| 2 | `xml.rs`: hardened load, `LineIndex`, hostile fixtures | 5–16 | Security-relevant; flag for security-scanner |
| 3 | `compile/mod.rs` + `scope.rs` skeleton: definitions, processes, ID registry, process attributes, flow element limit | 17–28 | Minimal `model.rs` (process, element, start/end none, flows) |
| 4 | `expr.rs` | 29–36 | Pure functions; no model changes |
| 5 | `ext.rs` | 37–41 | 37 needs a user task: add a minimal `UserTaskDef { assignee }` here, extended in step 10 |
| 6 | Flow nodes, gateways, classification table, flow wiring | 42–48 | Classification table in one place (`scope.rs`) |
| 7 | Conditions and default flows | 49–54 | |
| 8 | Events + root `message`/`error` | 55–70 | |
| 9 | `timer.rs` | 71–74 | Can be cut to "store raw" if it grows; then 71–73 move to M5 |
| 10 | Tasks | 75–90 | |
| 11 | Subprocess and call activity | 91–98 | Recursion guarded by the step 2 depth check |
| 12 | Multi-instance, async, retries | 99–106 | |
| 13 | I/O mappings, properties | 107–110 | |
| 14 | `validate.rs` graph rules | 111–117 | |
| 15 | Realistic fixtures + golden file | 118–121 | Ask the bpmn-expert to review the fixtures before committing them |
| 16 | `codec.rs` | 122–124 | |
| 17 | Robustness property tests; rustdoc on every public item; crate README section listing the codes | 125–126 | `cargo doc -p agata-model --no-deps` without warnings |

The bpmn-expert should confirm the rules marked *(bpmn-expert)* (rules 2, 9 and 17 in §2.9) **before step 3** (rule 2), **step 7** (rule 9) and **step 13** (rule 17). If Camunda behaves differently, change the test before you implement it.

### Architecture doc changes (to be applied by the docs-writer with this milestone)

- §3.5: replace "(a versioned binary format, see `bincode`/`postcard`)" with "(postcard, versioned by `compiled_format`; on a mismatch the engine recompiles from the stored resource, ADR-0022)". Also replace "compiled FEEL ASTs" with "an expression table, stored as tagged source in M1 (ADR-0023) and compiled to FEEL in M2".
- §3.5: add that FEEL in literal-capable fields uses a leading `=` (ADR-0023).
- §3.6: link ADR-0025 for the topic derivation of `delegateExpression`/`expression`.
- §5 tech stack in `02-requirements.md`: "roxmltree (BPMN parsing)" instead of "quick-xml/roxmltree".

No conflict with the invariants: the crate stays pure, there are no DB changes, and the dependency direction is unchanged (`agata-model` does **not** depend on `agata-feel`).

---

## 5. Decisions → ADRs

| ADR | Decision |
|---|---|
| [0021](../adr/0021-roxmltree-hardened-xml-parsing.md) | roxmltree 0.21 with DTDs off, size/node/depth/flow-element/ID limits, own `LineIndex` |
| [0022](../adr/0022-compiled-process-model-and-format.md) | Arena model with typed indices and an expression table; postcard codec in M1; `COMPILED_FORMAT` and recompile on mismatch |
| [0023](../adr/0023-expression-dialect-tagging.md) | Expressions stored as `Literal`/`Feel`/`Juel` source; `=` prefix marks FEEL in value fields; `language` attribute in conditions |
| [0024](../adr/0024-unsupported-elements-and-extensions.md) | Executable/ignored/unsupported classification; namespace-conflict error; warnings for listeners and the like; stable diagnostic codes; collect all errors |
| [0025](../adr/0025-java-delegate-topic-derivation.md) | Topic derivation for `class`, `delegateExpression` and `expression` (refines ADR-0010) |

No accepted ADR is reversed. ADR-0025 refines ADR-0010 without superseding it.

---

## 6. Risks & open questions

**Risks**

1. **Camunda semantics drift.** Several rules (missing `isExecutable`, conditions on default flows, the I/O mapping matrix, boolean synonyms) follow our reading of Camunda 7's `BpmnParse`. If we are wrong, migrated models get rejected or behave differently. *Mitigation:* the bpmn-expert checks the marked rules before the steps that implement them, and the realistic fixtures are reviewed.
2. **Model churn in M2–M5.** M2 adds compiled expressions, and M3/M5 may want precomputed data (for example the scope's join counts). *Mitigation:* the expression table keeps M2 out of the element types. `COMPILED_FORMAT` plus recompile-on-mismatch makes format changes cheap.
3. **Over-strict rejection blocks migration.** Rejecting intermediate throw events, send/script tasks and signals will make some real Camunda models fail. This is intended by DEP-3, but it may surprise early adopters. *Mitigation:* the errors include a "planned: ENG-x (S)" hint, and `migrate check` lists them all at once.
4. **Silent behavior loss through warnings.** Listeners and `formData` are only warnings. *Mitigation:* a clear message; a future strict mode can turn them into errors; the migration guide (NFR-12) covers it.
5. **Performance of the DOM approach** on large models. *Mitigation:* the limits; one test with 10,000 flow elements; a benchmark later if NFR-1 needs it (deploy is not the hot path).
6. **roxmltree behavior changes** in a minor release (for example to DTD defaults). *Mitigation:* the hostile fixtures test it, and `Cargo.lock` pins the version.

**Open questions (for the owner or the bpmn-expert)**

- Q1: Should **none intermediate throw events** (common as milestone markers in Camunda models) be accepted in M1 as a pass-through? This is cheap, but not in the M list. *Default in this plan: rejected.*
- Q2: Default limits (10 MiB, 250k nodes, depth 64, 10k flow elements): acceptable for the largest real models the owner knows?
- Q3: Should the error `errorCode` and the external-task topic accept expressions? Camunda 7 has partial support. *Default: literal only, with `invalid-attribute` if `${` appears in `errorCode`.*
- Q4: Does `ParseOptions` need a `strict` flag in M1 (warnings → errors)? *Default: no; it comes with ENG-21 in M2.*

---

## 7. Self-critique

1. **The expression-dialect heuristic (ADR-0023) is the most fragile decision.** Classifying by `${`/`=` markers may misclassify edge cases: literals containing `${` meant literally, Camunda values starting with `=`, and FEEL conditions that happen to contain `${` inside a string. *If it turns out wrong:* the classification lives in one pure function (`expr::classify`) with its own unit tests. A changed rule only affects new deployments (definitions are immutable) and bumps `COMPILED_FORMAT`. As a fallback, an explicit `agata:expressionLanguage` attribute on `definitions` or `process` could override detection per model.
2. **The model types are designed before any engine code uses them.** `Behavior`, `MultiInstance` and the scope representation (parent pointers plus `children()`) may not fit M3's execution loop, for example if the engine needs precomputed join information or per-scope start indexes. *If it turns out wrong:* the types are internal to the workspace (no external users before 1.0). Changing them in M3 is a refactor plus a format bump. To reduce the risk now, step 15's golden file makes every change visible in review, and the M3 planner should review `model.rs` before starting.
3. **The plan is large for one milestone (17 steps, about 126 tests)** and mixes security hardening, Camunda compatibility and the domain model. One slip (for example in timer syntax or the I/O mapping matrix) can stall the branch. *If it turns out wrong:* steps 9 (timer syntax), 13 (I/O details beyond text values) and 17 (proptest) can be cut or moved to a follow-up PR without breaking the others. Steps 1–8, 10–12, 14 and 16 are the minimum that M3 needs. The security-relevant step 2 comes early, so the security-scanner can review it independently.

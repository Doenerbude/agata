# ADR-0024: Deployment policy for unsupported elements and vendor extensions, with stable diagnostic codes

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21 (revised after challenge round 1)
- **Amended by:** ADR-0049
- **Source:** Plan `docs/plans/m1-bpmn-parser.md` (M1a); requirements DEP-3, DEP-5, ENG-14, NFR-14; ADR-0004; Camunda 7 `BpmnParse` (checked by the bpmn-expert)

## Context

DEP-3 requires that unsupported elements are rejected with clear errors. Real Camunda Modeler files contain diagram data, lanes, pools and annotations, and Camunda extensions that Agata does not execute (listeners, field injection, `formData`). Silently dropping behavior is dangerous. Rejecting every model that has a listener blocks migration. `migrate check` needs a complete report.

## Decision

1. **Process selection follows Camunda 7.** Only `isExecutable="true"` (case-insensitive) processes are compiled. A missing attribute means the process is **skipped** with the warning `missing-is-executable`. `false` means skipped without a warning. Any other value → `invalid-attribute`. Skipped processes produce no other diagnostics, but `duplicate-id` is checked across the whole document. A file without executable processes returns `Ok` with zero processes and the warning `no-executable-process`. The deploy layer (M4) rejects a deployment that yields no definition at all.
2. **Every BPMN element falls into exactly one class** (one static table):
   - *Executable*: the subset compiled so far.
   - *Ignored*: skipped silently. This covers `bpmndi`, `documentation`, `textAnnotation`, `association`, `group`, `category`, lanes, collaboration, participants, message flows, data objects and stores, and foreign-namespace extension elements.
   - *Unsupported*: an **error** `unsupported-element` or `unsupported-event-definition`, with the element ID, position and a hint naming the milestone or requirement that adds it ("planned: M5", "planned: ENG-4 (S)"). Inclusive and event-based gateways are parsed but rejected until the engine runs them.
3. **Vendor namespaces** `camunda:`, `operaton:` and `agata:` are equivalent (DEP-5). The same local name in two of them on one element → `conflicting-extension`.
4. **Known extensions that Agata does not execute produce warnings** (`ignored-extension`): `executionListener`, `taskListener` (ENG-14, S), `field`, `formData`, `candidateStarterUsers`/`Groups`, `camunda:errorEventDefinition` on external tasks, `resultVariable` on delegate-backed tasks, process-level `jobPriority`/`taskPriority`, and activity `jobPriority`. Unknown vendor attributes or elements → `unknown-extension`. Foreign-namespace attributes (`zeebe:`, `modeler:`) are ignored. Extensions that carry behavior with no mapping produce **errors**: `camunda:connector`, `camunda:script` (in I/O and conditions), `variableMappingClass`/`DelegateExpression`, `caseRef`. *(Note of 2026-12-23, #96: `taskPriority` of a process is executed and gives no warning, ADR-0062.)* *(Note of 2026-12-30, #121: `jobPriority` of processes and activities is executed too, ADR-0075.)* *(Note of 2026-12-29, decided by the owner on 2026-12-25, #145: `errorEventDefinition` on a task with `camunda:type="external"` is an error, `unsupported-element`, until BPMN errors exist (M5). Ignoring it sent a failure another way than the model says. Elsewhere it stays a warning, and definitions that are already stored load as before.)* *(Note of 2026-12-31, #200: this also holds for a `messageEventDefinition` with `camunda:type="external"` at a throw or end event, where Camunda 7 reads `errorEventDefinition`, `field` and `connector`.)*
5. **Booleans.** BPMN attributes (`isExecutable`, `cancelActivity`, `isSequential`, `triggeredByEvent`) accept `true`/`false`, case-insensitive. Vendor attributes also accept Camunda's synonyms (`on`/`off`, `yes`/`no`, `enabled`/`disabled`, `active`/`inactive`). Anything else → `invalid-attribute`.
6. **Diagnostics** have a severity, a **stable kebab-case code**, a message, an optional element ID, and a line and column. The column counts UTF-16 code units and both are 1-based (ADR-0021). All diagnostics are collected up to `max_diagnostics` (200), then one `too-many-diagnostics` is added. XML-level failures stop the parse at once. The codes are public API (CLI, REST problem details, UI), so renaming one is a breaking change.

## Consequences

- Camunda models with listeners deploy, and the user is told what was dropped. A future strict mode (ENG-21) can turn warnings into errors.
- A Camunda model that forgot `isExecutable` deploys nothing, which matches C7, and the warning plus the M4 "no definitions" error explain why.
- The code list must be documented, and its codes stay stable.
- Control characters and invisible characters (ZWNJ, ZWJ, variation selectors and similar) are deliberately rejected in IDs, derived topics and identifier-like literals: topics, users and groups, decision and form references, variable and property names, map keys and version tags. This is a hardening choice, even where XML allows them. It also rejects, for example, Persian user or group IDs written with ZWNJ. Expressions and free text (names, I/O and property values) are exempt. *(Extended from IDs and derived topics on 2026-12-21, NFR-15.)*
- *(Note of 2026-12-23, #93, NFR-15; confirmed by the project owner.)* The rules for foreign and vendor elements apply inside `extensionElements`. Outside it:
  - A vendor element directly in a process, flow node or sequence flow is an error (`unsupported-element`).
  - An element of another tool is ignored, unless it has the name of a BPMN element that the parser reads there; that is an error too. A foreign `extensionElements` in a flow node is a warning.
  - Inside an expression, a parameter value, a list or a map, every element that is not read is an error, also one of another tool. A BPMN expression may have `documentation` and `extensionElements`.
  - Flow nodes, flows and conditions in a place where BPMN does not have them are errors, except in skipped processes and in `extensionElements`.
- *(Note of 2026-12-23, #111; decided during the implementation, reported to the owner in the pull request of #111.)* Point 4 applies to every place outside of skipped processes: a vendor element that nobody reads there is a warning, except `properties`, which are data for other tools. So is a `<process>` outside of the namespace of BPMN. Elements and attributes of `activiti:` are not foreign ones: Camunda 7 still reads this older namespace, so they give the warning `ignored-extension`.
- Error collection is staged, so fixing one error can surface the next.
- `max_list_items` applies per attribute. The total is bounded by `max_expressions`.

## Alternatives considered

- **Reject anything unknown, including listeners**: most C7 models would fail (D1, D2).
- **Ignore unknown extensions silently**: behavior disappears without anyone noticing.
- **Treat a missing `isExecutable` as executable**: friendlier, but differs from C7 (ADR-0004), and bpmn-js writes `false` by default anyway.
- **Stop at the first error**: fixing a file would take many rounds.

# ADR-0024: Deployment policy for unsupported elements and vendor extensions, with stable diagnostic codes

- **Status:** Proposed
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m1-bpmn-parser.md`; requirements DEP-3, DEP-5, ENG-14, NFR-14; ADR-0004

## Context

DEP-3 requires that unsupported elements are rejected with clear errors. Real Camunda Modeler files also contain many things that have no execution meaning (diagram interchange, lanes, pools, annotations, `modeler:` attributes, colors) and Camunda extensions that Agata does not run yet (execution and task listeners, field injection, `camunda:formData`). Silently dropping behavior is dangerous. Rejecting every Camunda model that has a listener makes migration painful. `agata migrate check` (NFR-14) needs a complete report, not just the first error.

## Decision

1. **Every BPMN element falls into exactly one of three classes** (a static table in `agata-model`):
   - *Executable*: the M-priority subset in the plan.
   - *Ignored*: has no execution semantics, so it is skipped with no diagnostic. This covers `bpmndi:*`, `documentation`, `textAnnotation`, `association`, `group`, `category`, `laneSet`/`lane`, `collaboration`/`participant`/`messageFlow`, `dataObject`, `dataObjectReference`, `dataStoreReference`, and `extensionElements` of unknown namespaces. Data associations get a warning.
   - *Unsupported*: an **error** `unsupported-element` or `unsupported-event-definition`, with the element ID, line and a hint naming the requirement that will add it. **Inclusive and event-based gateways are parsed** (they share the gateway representation) **but rejected** until the engine milestone that runs them. Turning them on is then a one-line change to the support table, plus their semantic rules.
2. **Vendor extension namespaces** `camunda:`, `operaton:` and `agata:` are equivalent (DEP-5). If the same local name appears in two of them on one element, that is an error (`conflicting-extension`), even when the values match, because it means the tooling is confused.
3. **Known Camunda extensions that Agata does not execute yet produce warnings, not errors.** These are `executionListener`, `taskListener` (ENG-14, S), `field`, `formData`, `candidateStarterUsers`/`Groups` and `resultVariable` on delegate-backed service tasks. The model deploys, and the warning names the ignored behavior. Unknown attributes in the vendor namespaces also produce a warning. Attributes in foreign namespaces (`zeebe:`, `signavio:`) are ignored. Elements that would carry behavior but have no supported mapping (`camunda:connector`, `camunda:script` in I/O mappings, `camunda:variableMappingClass`) produce an **error**.
4. **Diagnostics** have a severity (`Error`, `Warning`), a **stable kebab-case code** (`duplicate-id`, `unresolved-reference`, …), a message, the element ID if known, and the line and column. The parser collects all diagnostics up to `Limits::max_diagnostics` (default 200) instead of stopping at the first. Only XML-level failures (malformed XML, DTD, limits) stop it at once. The codes are part of the public API: the CLI, the REST problem details and the UI rely on them.

## Consequences

- Camunda models with listeners deploy, and the user sees exactly what was dropped. A future strict mode (ENG-21) can turn selected warnings into errors.
- The code list has to be maintained and documented. Renaming a code is a breaking change.
- Users who rely on listeners for correctness (for example to set an assignee) get a warning, not a failure. The migration guide must point this out.

## Alternatives considered

- **Reject anything unknown, including listeners**: safest, but most real Camunda 7 models would fail (D1, D2).
- **Ignore unknown extensions silently**: easy, but behavior disappears without anyone noticing.
- **Do not parse inclusive and event-based gateways until they execute**: slightly less code now. But parsing them is cheap and gives a precise "planned, not yet supported" message instead of a generic one.
- **Stop at the first error**: simpler, but `migrate check` and the deploy UI would need many rounds to fix a file.

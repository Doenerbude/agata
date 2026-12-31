# agata-model

BPMN 2.0 parser, validator and compiler for Agata. Pure: no I/O, no FEEL evaluation, no database.

`parse_bpmn(xml, &ParseOptions)` turns untrusted BPMN XML (Camunda Modeler 5.x, Operaton, bpmn-js) into `CompiledProcess` values, or into a `ParseError` that lists every problem. Each `Diagnostic` has a stable `Code`, a severity, the element ID, and a 1-based line and column (the column counts UTF-16 code units). Any error fails the whole document; warnings travel with a successful result in `ParsedBpmn::warnings`. The parser never panics, and all limits are configurable in `Limits`.

```rust
let parsed = agata_model::parse_bpmn(xml.as_bytes(), &agata_model::ParseOptions::default())?;
```

## What M1a supports

Start events (none), end events (none, terminate), none intermediate throw events (pass-through), exclusive and parallel gateways, `task`, `manualTask`, `userTask`, `serviceTask` and `businessRuleTask`, sequence flows with conditions and default flows. Extensions in the `camunda:`, `operaton:` and `agata:` namespaces mean the same: async flags, `failedJobRetryTimeCycle`, `inputOutput` (text, `list`, `map`), `properties`, forms, assignment and decision references. Java delegates become external tasks with a warning (ADR-0025). Start events, intermediate catch events and boundary events at tasks can have a timer. Other events, sub-processes, call activities and multi-instance are planned for M1b.

Expressions are stored as source text tagged `Literal`, `Feel` or `Juel` (ADR-0023). In value fields a leading `=` means FEEL. `agata-engine` compiles them; JUEL is translated to FEEL (ADR-0039). White space around the text of an element is removed, as Camunda 7 does for parameters and conditions, so `${x}` on a line of its own keeps its type. In attributes it stays part of the text.

## Diagnostic codes

The strings are public API: a code may be added, never renamed. "W" marks codes that are normally warnings.

| Code | Meaning |
|---|---|
| `xml-malformed` | The XML is not well-formed. |
| `xml-dtd-forbidden` | The document has a DTD (XXE and entity expansion are not allowed). |
| `xml-encoding` | The input is not valid UTF-8. |
| `limit-size` | The input is larger than `max_bytes`. A deployment and `agata check` also use it for their own limits, such as the size of the compiled processes. |
| `limit-depth` | Elements are nested deeper than `max_depth`, or lists and maps in an I/O parameter are nested deeper than 32. |
| `limit-elements` | More elements than `max_elements`. |
| `limit-attributes` | Too many attributes on one element or in the document. |
| `limit-namespaces` | Too many namespace declarations or bindings in scope. |
| `limit-value-length` | An attribute value, text run, comment or PI is longer than the limit. |
| `limit-nodes` | More XML nodes than `max_nodes`. |
| `limit-flow-elements` | More flow nodes and flows than `max_flow_elements`. |
| `limit-expressions` | More expressions than `max_expressions` (reported once). |
| `too-many-diagnostics` | More than `max_diagnostics` diagnostics; the rest were dropped. An error if a dropped one was an error. |
| `not-bpmn-definitions` | The root element is not `bpmn:definitions`. |
| `no-executable-process` | W: the document has no executable process. An error in a deployment and in `agata check`. |
| `missing-is-executable` | W: a process has no `isExecutable` and is skipped. |
| `missing-id` | A flow node or flow has no `id`. |
| `duplicate-id` | An `id` is used more than once in the document. |
| `id-too-long` | An `id` is longer than `max_id_len`. |
| `value-too-long` | A topic, name, key or literal value is longer than the limit. |
| `unresolved-reference` | `sourceRef`, `targetRef` or `default` names no element of the same process. |
| `unsupported-element` | The element is not supported (`planned: M5` in the message if it is coming). Includes `camunda:connector` and `camunda:script`, and elements or text where BPMN does not allow them, such as a second `conditionExpression`, and `eventDefinitionRef`. W: a performer that assigns nobody, and a `<process>` outside of the namespace of BPMN, which is ignored. |
| `unsupported-event-definition` | The event definition is not supported on this event. |
| `unsupported-expression-language` | The `language` of a condition or performer is not FEEL or JUEL, or does not fit the text of the performer. |
| `conflicting-extension` | The same attribute is set in two vendor namespaces, or `failedJobRetryTimeCycle` is set twice. |
| `unknown-extension` | W: an unknown vendor attribute or extension element is ignored. |
| `ignored-extension` | W: a known extension that is not executed (listeners, `formData`, `resultVariable` on delegates) or that has no effect where it is (such as `inputOutput` in a process) is ignored. Also everything of the older namespace `activiti:`, which Camunda 7 still reads, and `fox:failedJobRetryTimeCycle`: use `camunda:`. |
| `data-association-ignored` | W: data associations are ignored; use `camunda:inputOutput`. |
| `invalid-attribute` | An attribute has an invalid value, or is not allowed here (W on processes and flow nodes if BPMN does not know it). |
| `missing-attribute` | A required attribute is missing. |
| `ambiguous-feel-prefix` | W: a `camunda:` or `operaton:` value starts with `=`: FEEL in Agata, a literal in Camunda 7. |
| `no-start-event` | The process has no start event. |
| `multiple-none-start-events` | The process has more than one none start event. |
| `start-event-has-incoming` | A start event has an incoming flow. |
| `end-event-has-outgoing` | An end event has an outgoing flow. |
| `boundary-event-has-incoming` | A boundary event has an incoming flow. |
| `boundary-event-never-fires` | W: the boundary event is attached to a `task` or `manualTask`, which never waits. |
| `cycle-fires-once` | W: a boundary event that ends its activity has a `timeCycle`. It fires only the first time. |
| `outputs-not-set` | W: the output parameters of the activity are not set if a boundary event ends it. |
| `duplicate-message-name` | E: an activity waits for the same message more than once, itself or with its boundary events. |
| `gateway-without-outgoing` | A gateway has no outgoing flow. |
| `invalid-default-flow` | `default` does not name an outgoing flow of the same element. |
| `exclusive-gateway-flows` | The conditions and default flow of an exclusive gateway are inconsistent (W when one flow has no condition and is not the default flow: it is taken if no flow before it matches, and the conditions after it are never evaluated). |
| `condition-ignored` | W: a condition on this flow is ignored. |
| `unreachable` | W: no start event reaches this element. |
| `service-task-without-implementation` | A service or business rule task has no implementation. |
| `java-delegate-as-external-task` | W: a Java delegate was mapped to an external task. |
| `java-delegate-rejected` | A Java delegate under the `Reject` policy. |
| `conflicting-form-definition` | `formKey` and `formRef` are both set. |
| `conflicting-assignment` | More than one assignee (`humanPerformer`, `camunda:assignee`). |
| `invalid-io-mapping` | The element does not allow this I/O mapping, or a parameter, list item or map entry is malformed or has other content than text or one `list` or `map` (W for text directly in a `list` or `map`). |
| `duplicate-map-key` | W: a map of an I/O parameter has two keys that are written the same. The last entry is used. |
| `feel-syntax` | A FEEL expression cannot be parsed. Like the other `feel-*` codes, reported by `agata_engine::expr::compile_expressions`, not by the parser. |
| `feel-unknown-function` | A FEEL expression calls a function that does not exist. |
| `feel-wrong-arguments` | A FEEL function gets a number of arguments it does not take. |
| `feel-unsupported` | Valid FEEL that Agata does not support yet. |
| `feel-limit` | A FEEL or JUEL expression is too long or nested too deeply, or all expressions together are too long; the rest are then not checked. |
| `juel-syntax` | A JUEL expression cannot be parsed. Like the other `juel-*` codes, reported together with the `feel-*` codes. |
| `juel-untranslatable` | W: a valid JUEL expression has no safe translation to FEEL, and evaluating it is an error. An error with `strict_expressions` (ADR-0054). |
| `juel-text-format` | W: a JUEL expression puts values into text. Dates and some numbers can look different than in Camunda 7. |

## Known limitations

- `ParsedBpmn::processes` can be empty: a document with no executable process parses with a warning only. Callers must check for that.
- Errors are collected in stages. Fixing one error can surface the next.
- Control characters and invisible characters (ZWNJ, ZWJ, variation selectors and similar) are rejected in IDs, derived topics and identifier-like literals: topics, users and groups, decision and form references, variable and property names, map keys and version tags. This is deliberate hardening (ADR-0024).
- Expressions are not checked for such characters. Whoever evaluates them must check the result.

## Tests and fixtures

Integration tests are in `tests/`, fixtures in `tests/fixtures/` (`camunda7`, `camunda8`, `bpmn-js`, `agata`, `unsupported`, `hostile`). Run `cargo test -p agata-model`.

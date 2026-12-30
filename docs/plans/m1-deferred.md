# M1: deferred scope

This was moved out of [m1-bpmn-parser.md](m1-bpmn-parser.md) to keep the M1a plan short (ADR-0027).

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
  - message throw, message end and send task: pass-through without an implementation, external with `camunda:type="external"` (Q1) *(corrected in the M5 plan: a send task without an implementation is an error in Camunda 7.24.0)*.
- **Boundary events:** attached to an activity in the same container; `cancelActivity` defaults to true; non-interrupting error → error; error without a ref catches all; `errorCodeVariable`/`errorMessageVariable`; no incoming flows.
- **Timers:**
  - exactly one of date, duration or cycle;
  - warn on `timeCycle` for an interrupting boundary or a catch event;
  - `xs:duration` (`PnW` only on its own, fractional seconds allowed);
  - cycles `R[n]/start/dur`, `R[n]/dur/end`, `R[n]/dur`;
  - Quartz cron with 6–7 fields *(corrected in the M5 plan: Camunda 7.24.0 uses the rules of Spring 5.3 with six fields, ADR-0077, proposed)*;
  - `camunda:errorMessage` on `<bpmn:error>`, a text or an expression *(added in the M5 plan, ADR-0080)*;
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


## Security follow-up from the M1a review (round 3)

- **Done** (`fix/unsafe-char-default-ignorable`): `is_unsafe_char` rejects the full Default_Ignorable_Code_Point set plus gc=Cf (Unicode 18.0.0) in IDs and derived topics.
- **S-1 and S-2 done** (`fix/unsafe-literals`): identifier-like literals (topics, decision and form references, tenant, version tags, `initiator`, `resultVariable`, assignees and candidates, I/O parameter names, map keys, property names) are checked too. Expressions, I/O parameter and property values, `failedJobRetryTimeCycle` and `name` are exempt.
- **Engine, done (#26):** `CompiledExpressions::identifier` and `identifier_list` apply the rule; M3 must use them. A value with `${`, `#{` or a leading `=` is an expression, so the parser does not check it. The source of a failed expression is never used as a literal.
- **Output, open:** `name` attributes stay unrestricted (ZWJ and variation selectors are legitimate). Escape or isolate them in logs and the UI.
- **Optional:** blank characters outside these sets still pass: U+1680 in IDs; U+00A0, U+2800 and U+3000 in derived topics.

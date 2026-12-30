# ADR-0023: Expressions are stored as source text tagged with a dialect; FEEL uses an `=` prefix in value fields

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21 (revised after challenge round 1)
- **Source:** Plan `docs/plans/m1-bpmn-parser.md` (M1a); requirements ENG-12, ENG-21, DEP-3, DEP-5, NFR-14; ADR-0011; Camunda 7 `BpmnParse` (checked by the bpmn-expert)

## Context

FEEL is the only executed language (ADR-0011). Camunda 7 models use JUEL (`${…}`, `#{…}`, composite `Order ${id}`). Many Camunda attributes accept either a literal or an expression. FEEL evaluation comes in M2, and JUEL → FEEL translation (ENG-21) has priority S. M1 has to keep expressions in a form that M2 can compile and that `migrate check` can report.

## Decision

Every expression-capable value becomes an `Expression { dialect: Literal | Feel | Juel, source, owner, offset, line, column }` in the expression table (ADR-0022). `offset` is the byte offset in the document where `source` starts, after any `=`. For values that contain XML entity escapes, this offset is approximate. M1 neither evaluates nor translates expressions.

**Value fields.** These may be literal or expression: assignee, each candidate user and group item, due and follow-up date, priority, `formKey`, `formRef`, `formRefVersion`, `camunda:topic`, `taskPriority`, `jobPriority` (#121), `decisionRef` with its version and tenant, `failedJobRetryTimeCycle`, and the `key` of a map entry, whose surrounding white space is kept (#77). M1b adds timers, `calledElement` with its version, versionTag and tenant, `in businessKey`, `sourceExpression`, message `name`, `errorMessage` and `camunda:collection`. The rules are checked in this order:

1. A leading `=` (after trimming) → `Feel`, with the source after the `=`. This is checked first, so FEEL that contains `${` inside a string literal stays FEEL. If the attribute is in the `camunda:` or `operaton:` namespace, a **warning** `ambiguous-feel-prefix` says "FEEL in Agata, literal in Camunda 7".
2. Contains `${` or `#{` → `Juel` (including composite text). `\${` is a JUEL escape, and M2's translator must honor it.
3. Otherwise → `Literal`. An empty value counts as absent.

**Expression fields.** These are `conditionExpression`; M1b adds `completionCondition` and `loopCardinality`.

1. `xsi:type`, if present, must be `tFormalExpression`. `camunda:resource` on a condition is rejected (`invalid-attribute`). An empty condition → `invalid-attribute`.
2. A `language` attribute makes it a script condition in Camunda 7. Agata accepts only `feel` (or a FEEL namespace URI) → `Feel`, and `juel` → `Juel`. Camunda 7 has script engines for both. Every other language → `unsupported-expression-language` (JavaScript is ENG-12, priority S).
3. Without `language`: the trimmed text starts with `${` or `#{` **and** ends with `}` → `Juel`. A leading `=` → `Feel` (the `=` is dropped). Anything else → `Feel`. Reading unmarked conditions as FEEL **deliberately differs from Zeebe**, which requires `=`. In Camunda 7 such a condition would fail anyway, so no working model changes meaning.

**Literal-only fields** are never classified: `errorCode`, `escalationCode`, `elementVariable`, `resultVariable`, all `*Variable` attributes, `in`/`out` `source` and `target`, `class`, `versionTag`, and every enum attribute (bindings, `mapDecisionResult`).

**Lists.** `candidateUsers`, `candidateGroups` and the text of `potentialOwner` are split on commas (at most `max_list_items` = 256 candidate users and 256 candidate groups per task, over all sources, ADR-0049). Each item is classified on its own. Where an item ends depends on how it starts (#29):

- With `=` (after whitespace), it is FEEL: commas inside parentheses, brackets, braces, strings, backquoted names and comments do not split. In `potentialOwner`, the same applies to `user(=…)` and `group(=…)`. Unclosed input takes the rest of the value into the item, which FEEL then rejects at deployment.
- Otherwise, commas inside `${…}`/`#{…}` do not split.

The splitter only counts brackets: `(`, `[` and `{` open, `)`, `]` and `}` close. A FEEL range with reversed brackets (`]1..5[`) inside a list item must therefore be written with parentheses (`(1..5)`). Otherwise the item may be cut at the wrong comma or take in the following items. Such an item is rejected at deployment: by FEEL or, for a `user(=…)` or `group(=…)` item that no longer ends in `)`, by the parser (`invalid-attribute`).

The `expressionLanguage` attribute on `<definitions>` is ignored, as in Camunda.

## Consequences

- M2 compiles `Feel` entries, translates `Juel` entries and turns `Literal` entries into constants. `migrate check` lists JUEL by element or flow, with line numbers.
- In a value field, a literal string that starts with `=` must be written as `="=…"`.
- Expression syntax errors show up in M2 at deployment, located through `offset`.

## Alternatives considered

- **Parse FEEL and JUEL in M1**: this pulls M2 into M1 and adds a model → feel dependency.
- **Choose the dialect by namespace** (`camunda:` → JUEL): this contradicts DEP-5 and does not work for BPMN elements such as `conditionExpression`.
- **An `agata:expressionLanguage` override on definitions or process**: not needed while the rules above are unambiguous for C7 models. It stays the fallback if real models break the heuristic.
- **Require `=` for FEEL conditions too** (as Zeebe does): this adds friction for native models and gains nothing, because unmarked conditions are not valid in C7.
- **Treat everything as FEEL**: this breaks D1.

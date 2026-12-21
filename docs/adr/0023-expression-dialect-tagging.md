# ADR-0023: Expressions are stored as source text tagged with a dialect; FEEL uses an `=` prefix

- **Status:** Proposed
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m1-bpmn-parser.md`; requirements ENG-12, ENG-21, DEP-3, DEP-5, NFR-14; ADR-0011

## Context

ADR-0011 makes FEEL the only expression language that executes. Camunda 7 models use JUEL (`${amount > 1000}`, `#{...}`, and composite text such as `Order ${id}`), and many Camunda attributes accept either a literal or an expression (`camunda:assignee="demo"` vs `"${initiator}"`). FEEL evaluation is milestone M2, and JUEL → FEEL translation (ENG-21) has priority S. M1 has to keep expressions in a form that M2 can compile and that `migrate check` can report, without knowing how to evaluate them.

Native Agata models need a way to write FEEL in fields that also accept literals. Camunda 8 / Zeebe solved the same problem with a leading `=`, which bpmn-js users already know.

## Decision

`agata-model` stores every expression-capable value as `Expression { dialect, source, owner, line }` in the process's expression table (ADR-0022). `Dialect` is `Literal`, `Feel` or `Juel`. M1 never evaluates or translates expressions.

Classification rules:

**Value fields** (assignee, candidate users and groups, due and follow-up dates, priority, form key and ref, called element, decision ref, topic, timer values, message names, I/O parameter text, call activity `sourceExpression`, version fields, `camunda:collection`, and similar):

1. Leading `=` (after trimming whitespace) → `Feel`. The source is the text after `=`.
2. Contains `${` or `#{` → `Juel`. This includes composite text, which M2 translates into a FEEL string concatenation.
3. Otherwise → `Literal`. An empty value counts as "absent".

**Expression fields** (`conditionExpression`, `completionCondition`, `loopCardinality`):

1. A `language` attribute decides: `feel` or a FEEL namespace URI → `Feel`; `juel` → `Juel`. Any other value (for example `javascript` or `groovy`) is rejected with `unsupported-expression-language`. Script conditions are ENG-12 JavaScript, priority S, and are planned for later.
2. Without `language`: a leading `=` → `Feel`; `${…}` / `#{…}` → `Juel`; anything else → `Feel`. A bare condition like `amount > 1000` is FEEL.

The `expressionLanguage` attribute on `<definitions>` is ignored, which is what Camunda does. Its BPMN default is XPath, and no Camunda model relies on it.

Comma-separated list fields (`candidateUsers`, `candidateGroups`) are split on commas outside `${…}`/`#{…}`, and each item is classified on its own.

## Consequences

- M2 compiles `Feel` entries directly, translates `Juel` entries (ENG-21), and turns `Literal` entries into constants. `migrate check` can list every JUEL expression with its element ID and line, without any FEEL code.
- In a value field, a literal string that starts with `=` cannot be written as a literal. This is the same limitation Zeebe has. The escape is FEEL: `="=literal"`.
- A Camunda 7 model whose literal value really starts with `=` changes meaning. This is unlikely, and M2 compile errors will surface it.
- Syntax errors in expressions are found only in M2, at deployment. M1 checks only the structure.

## Alternatives considered

- **Parse FEEL and JUEL in M1**: this pulls M2 into M1 and creates a dependency from model to feel.
- **Choose the dialect by namespace** (`camunda:` → JUEL, `agata:` → FEEL): this contradicts DEP-5, which says the namespaces are equivalent, and fails for BPMN-standard elements like `conditionExpression`.
- **Treat everything as FEEL and require migrated models to be rewritten**: this breaks D1 (Camunda models deploy unchanged).
- **A `#{}`/`${}`-style wrapper for FEEL**: this collides with JUEL syntax.

# ADR-0054: Which JUEL problems stop a deployment

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Issue #73; requirements ENG-21, DEP-5, NFR-15. Refines the paragraph "Diagnostics" of ADR-0039 and the limits of ADR-0046

## Context

ADR-0039 makes `juel-untranslatable` a warning, or an error with `strict_expressions`. It does not say what happens to expressions that are not JUEL at all, or that exceed a limit. ADR-0046 limits only FEEL sources and only errors, but translating JUEL also costs time and gives warnings.

## Decision

1. **No safe translation**, such as a method call: `juel-untranslatable`, a warning by default and an error with `ExprOptions::strict_expressions` (`agata check --strict-expressions`).
2. **A syntax error**, such as `${a +}`: `juel-untranslatable`, **always an error**. Camunda 7 parses each expression when it deploys a model and rejects it too (`JuelExpressionManager.createExpression`, 7.24.0), so no model that runs there is affected.
3. **A limit** is exceeded: `feel-limit`, always an error, as for FEEL.
4. **Values in text**, such as `order-${id}`: `juel-text-format`, always a warning. A single `${price}` gives none: Agata never turns a number into an identifier (ADR-0047), so the difference between `5` and `5.0` ends in an error.
5. `max_total_source` counts JUEL sources and the FEEL texts made from them, together with FEEL.
6. `max_diagnostics` counts warnings too. If there are more, errors are kept before warnings.

## Consequences

- A typo in a new model is found at deployment, also without strict mode.
- If the parser of Agata wrongly rejects JUEL that Camunda 7 accepts, the model cannot be deployed until the expression is changed.
- One code has two severities without strict mode. Programs have to look at `severity`, as for every code.

## Alternatives considered

- **A syntax error as a warning by default:** follows the letter of ADR-0039, but accepts a model that Camunda 7 rejects and fails only when a process gets there.
- **A code of its own for syntax errors:** clearer for programs, but the plan and the issue name two codes. It can be added later without breaking anyone.
